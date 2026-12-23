use crate::OsBackend;
use anyhow::{anyhow, bail, Context, Result};
use dive_core::llm::{complete_text, fetch_page_text, LlmConfig};
use dive_core::memory::WorkingMemory;
use dive_core::safety::{SafetyGate, SafetyVerdict};
use dive_core::skill::{
    Skill, SkillRunReport, SkillStep, StepAction, StepExecutionReport, UiTarget, WaitCondition,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Prefix of the variables the recorder substitutes for typed passwords.
pub const SECRET_PREFIX: &str = "secret_";

const ABORTED: &str = "Aborted by user (Escape key pressed)";

/// How long a click waits for its UIA element to show up before using recorded coordinates.
const ELEMENT_WAIT: Duration = Duration::from_millis(1500);

/// How long a launched app gets to come to the front by itself before an already open window
/// with a matching title is accepted instead.
const LAUNCH_GRACE: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub dry_run: bool,
    pub allow_risky: bool,
    pub vars: BTreeMap<String, String>,
    /// Also report the output of steps without `save_to`, under the step's id.
    pub return_unsaved_outputs: bool,
}

struct StepOutput {
    tier: &'static str,
    value: Option<String>,
    detail: String,
}

impl StepOutput {
    fn new(tier: &'static str, detail: String) -> Self {
        Self { tier, value: None, detail }
    }

    fn with_value(mut self, value: String) -> Self {
        self.value = Some(value);
        self
    }
}

/// Executes a compiled SophtmaxDive Skill using the 3-Tier Engine:
/// - Tier 1: Native OS launch / window focus / UIA semantic element match / HTTP fetch / clipboard
/// - Tier 2: Normalized coordinate fallback (resolution-independent)
/// - Tier 3: Targeted text-only LLM cognitive transform (e.g. summarization)
///
/// A dry run performs no input, network, or LLM calls and does not touch working memory.
pub async fn execute_skill(
    backend: &dyn OsBackend,
    skill: &Skill,
    opts: &RunOptions,
) -> Result<SkillRunReport> {
    let run_start = Instant::now();
    let gate = SafetyGate {
        allow_risky: opts.allow_risky,
        allowed_apps: skill.allowed_apps.clone(),
    };

    // Defaults and run variables apply to this run only; just `save_to` outputs are persisted.
    let mut memory = WorkingMemory::load_default();
    for (k, v) in skill.defaults.iter().chain(&opts.vars) {
        memory.set(k.clone(), v.clone());
    }

    let mut report = SkillRunReport {
        skill_name: skill.name.clone(),
        ok: true,
        total_elapsed_ms: 0,
        steps: Vec::with_capacity(skill.steps.len()),
        outputs: BTreeMap::new(),
        error: None,
    };

    // Check every step before running any, so a blocked step never leaves a half-done workflow.
    for step in &skill.steps {
        if let Some(reason) = blocked_reason(gate.evaluate(&step.action.rendered(&memory))) {
            block(&mut report, step, reason, Instant::now());
            report.total_elapsed_ms = run_start.elapsed().as_millis() as u64;
            return Ok(report);
        }
    }

    for step in &skill.steps {
        if !opts.dry_run && backend.is_escape_down() {
            report.ok = false;
            report.error = Some(ABORTED.to_string());
            break;
        }

        let t0 = Instant::now();
        let action = step.action.rendered(&memory);
        // Again, because outputs of earlier steps may have changed what this one does.
        if let Some(reason) = blocked_reason(gate.evaluate(&action)) {
            block(&mut report, step, reason, t0);
            break;
        }

        let result = if opts.dry_run {
            describe_step(&action)
        } else {
            // Watching Escape alongside the step makes long waits and LLM calls abortable too.
            tokio::select! {
                res = run_step(backend, &gate, step, &action) => res,
                _ = wait_for_escape(backend) => {
                    push_step(&mut report, step, "aborted", t0, false, ABORTED.to_string());
                    report.ok = false;
                    report.error = Some(ABORTED.to_string());
                    break;
                }
            }
        };

        match result {
            Ok(out) => {
                match (&step.save_to, out.value) {
                    (Some(key), Some(val)) => {
                        memory.set(key.clone(), val.clone());
                        persist_output(key, &val);
                        report.outputs.insert(key.clone(), val);
                    }
                    (None, Some(val)) if opts.return_unsaved_outputs => {
                        report.outputs.insert(step.id.clone(), val);
                    }
                    _ => {}
                }
                push_step(&mut report, step, out.tier, t0, true, out.detail);
            }
            Err(err) => {
                push_step(&mut report, step, "error", t0, false, format!("{:#}", err));
                if !step.optional {
                    report.ok = false;
                    report.error = Some(format!("Step '{}' failed: {:#}", step.title, err));
                    break;
                }
            }
        }
    }

    report.total_elapsed_ms = run_start.elapsed().as_millis() as u64;
    Ok(report)
}

fn push_step(
    report: &mut SkillRunReport,
    step: &SkillStep,
    tier: &str,
    started: Instant,
    ok: bool,
    detail: String,
) {
    report.steps.push(StepExecutionReport {
        step_id: step.id.clone(),
        title: step.title.clone(),
        tier: tier.to_string(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        ok,
        detail: Some(detail),
    });
}

fn block(report: &mut SkillRunReport, step: &SkillStep, reason: String, started: Instant) {
    push_step(report, step, "safety-gate", started, false, format!("Blocked by safety gate: {}", reason));
    report.ok = false;
    report.error = Some(reason);
}

fn blocked_reason(verdict: SafetyVerdict) -> Option<String> {
    match verdict {
        SafetyVerdict::Allow => None,
        SafetyVerdict::Confirm { reason } => {
            Some(format!("{}. Re-run with allow_risky to permit it", reason))
        }
        SafetyVerdict::Deny { reason } => Some(reason),
    }
}

/// Re-reads the file first, so values other processes saved during this run are kept.
fn persist_output(key: &str, value: &str) {
    let mut stored = WorkingMemory::load_default();
    stored.set(key, value);
    if let Err(err) = stored.save_default() {
        tracing::warn!("could not save '{}' to working memory: {:#}", key, err);
    }
}

async fn wait_for_escape(backend: &dyn OsBackend) {
    while !backend.is_escape_down() {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn describe_step(action: &StepAction) -> Result<StepOutput> {
    let (tier, detail) = match action {
        StepAction::LaunchApp { command, args } => ("tier1-native", format!("would launch {} {:?}", command, args)),
        StepAction::FocusWindow { title_contains } => ("tier1-native", format!("would focus '{}'", title_contains)),
        StepAction::CloseWindow { title_contains } => ("tier1-native", format!("would close '{}'", title_contains)),
        StepAction::Click { target, .. } => (
            "tier1-uia",
            match (target.name.as_ref().or(target.automation_id.as_ref()), fallback_point(target, 1, 1)) {
                (Some(name), _) => format!("would click '{}'", name),
                (None, Some(_)) => "would click recorded coordinates".to_string(),
                (None, None) => bail!("click has no name, automation_id, or coordinates"),
            },
        ),
        StepAction::TypeText { text } => ("tier1-native", format!("would type {} chars", text.chars().count())),
        StepAction::PressKey { chord } => ("tier1-native", format!("would press '{}'", chord)),
        StepAction::Scroll { delta_y, .. } => ("tier1-native", format!("would scroll dy={}", delta_y)),
        StepAction::ReadWindowText { window_title_contains, .. } => (
            "tier1-uia",
            format!("would read text from {}", window_title_contains.as_deref().unwrap_or("the active window")),
        ),
        StepAction::FetchPageText { url, .. } => ("tier1-http", format!("would fetch {}", url)),
        StepAction::SetClipboard { text } => ("tier1-native", format!("would set clipboard ({} chars)", text.chars().count())),
        StepAction::PasteClipboard => ("tier1-native", "would paste clipboard (ctrl+v)".to_string()),
        StepAction::GetClipboard => ("tier1-native", "would read clipboard".to_string()),
        StepAction::Wait { ms } => ("tier1-wait", format!("would wait {} ms", ms)),
        StepAction::LlmTransform { prompt, .. } => ("tier3-llm", format!("would send {} chars to the LLM", prompt.chars().count())),
    };
    Ok(StepOutput::new(tier, detail))
}

async fn run_step(
    backend: &dyn OsBackend,
    gate: &SafetyGate,
    step: &SkillStep,
    action: &StepAction,
) -> Result<StepOutput> {
    let window_before = match action {
        StepAction::LaunchApp { .. } => foreground_handle(backend),
        _ => None,
    };
    let out = perform(backend, gate, action).await?;
    if let Some(cond) = &step.wait_after {
        let launched_over = matches!(action, StepAction::LaunchApp { .. }).then_some(window_before);
        wait_for_condition(backend, cond, launched_over).await?;
    }
    Ok(out)
}

async fn perform(backend: &dyn OsBackend, gate: &SafetyGate, action: &StepAction) -> Result<StepOutput> {
    match action {
        StepAction::LaunchApp { command, args } => {
            backend.launch_app(command, args)?;
            Ok(StepOutput::new("tier1-native", format!("launch {} {:?}", command, args)))
        }
        StepAction::FocusWindow { title_contains } => {
            let win = backend.focus_window(title_contains)?;
            Ok(StepOutput::new("tier1-native", format!("focused '{}'", win.title)))
        }
        StepAction::CloseWindow { title_contains } => {
            let win = backend.close_window(title_contains)?;
            Ok(StepOutput::new("tier1-native", format!("closed '{}'", win.title)))
        }
        StepAction::Click { target, button, double_click } => {
            click_target(backend, gate, target, button, *double_click).await
        }
        StepAction::TypeText { text } => {
            if text.contains(&format!("{{{{{}", SECRET_PREFIX)) {
                bail!("this recording left out a typed password; pass it as a variable (e.g. --var {}1=...)", SECRET_PREFIX);
            }
            ensure_foreground_allowed(backend, gate)?;
            backend.type_text(text)?;
            Ok(StepOutput::new("tier1-native", format!("typed {} chars", text.chars().count())))
        }
        StepAction::PressKey { chord } => {
            ensure_foreground_allowed(backend, gate)?;
            backend.press_chord(chord)?;
            Ok(StepOutput::new("tier1-native", format!("pressed '{}'", chord)))
        }
        StepAction::Scroll { x, y, delta_y } => {
            ensure_foreground_allowed(backend, gate)?;
            let disp = backend.display_info()?;
            let sx = x.unwrap_or(disp.width / 2);
            let sy = y.unwrap_or(disp.height / 2);
            backend.scroll(sx, sy, *delta_y)?;
            Ok(StepOutput::new("tier1-native", format!("scroll dy={} at ({},{})", delta_y, sx, sy)))
        }
        StepAction::ReadWindowText { window_title_contains, max_chars } => {
            if let Some(title) = window_title_contains {
                backend.focus_window(title)?;
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            ensure_foreground_allowed(backend, gate)?;
            let text = backend.read_window_text(*max_chars)?;
            let detail = format!("read {} chars via UIA", text.chars().count());
            Ok(StepOutput::new("tier1-uia", detail).with_value(text))
        }
        StepAction::FetchPageText { url, max_chars } => {
            let text = fetch_page_text(url, *max_chars).await?;
            let detail = format!("fetched {} chars from {}", text.chars().count(), url);
            Ok(StepOutput::new("tier1-http", detail).with_value(text))
        }
        StepAction::SetClipboard { text } => {
            backend.set_clipboard(text)?;
            let detail = format!("clipboard set ({} chars)", text.chars().count());
            Ok(StepOutput::new("tier1-native", detail).with_value(text.clone()))
        }
        StepAction::PasteClipboard => {
            ensure_foreground_allowed(backend, gate)?;
            backend.press_chord("ctrl+v")?;
            Ok(StepOutput::new("tier1-native", "pasted clipboard (ctrl+v)".to_string()))
        }
        StepAction::GetClipboard => {
            let text = backend.get_clipboard()?;
            let detail = format!("read {} chars from clipboard", text.chars().count());
            Ok(StepOutput::new("tier1-native", detail).with_value(text))
        }
        StepAction::Wait { ms } => {
            tokio::time::sleep(Duration::from_millis(*ms)).await;
            Ok(StepOutput::new("tier1-wait", format!("waited {} ms", ms)))
        }
        StepAction::LlmTransform { prompt, system, model } => {
            let cfg = LlmConfig::from_env(model.as_deref())?;
            let reply = complete_text(&cfg, system.as_deref(), prompt).await?;
            let detail = format!("LLM '{}' produced {} chars", cfg.model, reply.chars().count());
            Ok(StepOutput::new("tier3-llm", detail).with_value(reply))
        }
    }
}

async fn click_target(
    backend: &dyn OsBackend,
    gate: &SafetyGate,
    target: &UiTarget,
    button: &str,
    double_click: bool,
) -> Result<StepOutput> {
    if let Some(title) = &target.window_title_contains {
        // Titles often start with a document name that changes; the app name at the end is stable.
        if backend.focus_window(title).is_err() {
            if let Some(app) = title_app_name(title) {
                let _ = backend.focus_window(app);
            }
        }
    }
    ensure_foreground_allowed(backend, gate)?;

    // Tier 1: semantic UIA element, allowing the UI a moment to finish loading
    if target.name.is_some() || target.automation_id.is_some() {
        let deadline = Instant::now() + ELEMENT_WAIT;
        loop {
            if let Ok(Some(el)) = backend.find_element(target) {
                if let Some(reason) = blocked_reason(gate.evaluate_click_name(&el.name)) {
                    bail!("Blocked by safety gate: {}", reason);
                }
                let (cx, cy) = el.center();
                backend.click(cx, cy, button, double_click)?;
                return Ok(StepOutput::new(
                    "tier1-uia",
                    format!("clicked UIA '{}' ({}) at ({},{})", el.name, el.control_type, cx, cy),
                ));
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
    }

    // Tier 2: normalized or absolute coordinate fallback
    let disp = backend.display_info()?;
    let (x, y) = fallback_point(target, disp.width, disp.height).ok_or_else(|| {
        anyhow!(
            "Could not find UIA element {:?} and no fallback coordinates were recorded",
            target.name.as_ref().or(target.automation_id.as_ref())
        )
    })?;
    backend.click(x, y, button, double_click)?;
    Ok(StepOutput::new("tier2-coords", format!("clicked fallback coords ({},{})", x, y)))
}

fn fallback_point(target: &UiTarget, width: i32, height: i32) -> Option<(i32, i32)> {
    if let (Some(rx), Some(ry)) = (target.rel_x, target.rel_y) {
        return Some(((rx * width as f32).round() as i32, (ry * height as f32).round() as i32));
    }
    target.x.zip(target.y)
}

/// "Report.docx - Word" -> "Word"
pub fn title_app_name(title: &str) -> Option<&str> {
    title.rsplit_once(" - ").map(|(_, app)| app.trim()).filter(|app| !app.is_empty())
}

fn foreground_handle(backend: &dyn OsBackend) -> Option<isize> {
    backend.foreground_window().ok().flatten().map(|w| w.handle)
}

fn ensure_foreground_allowed(backend: &dyn OsBackend, gate: &SafetyGate) -> Result<()> {
    if gate.allowed_apps.is_empty() {
        return Ok(());
    }
    let win = backend
        .foreground_window()?
        .context("no active window to check against this skill's allowed_apps")?;
    if !gate.is_app_allowed(&win.process_name) {
        bail!("active app '{}' ({}) is not in this skill's allowed_apps", win.process_name, win.title);
    }
    Ok(())
}

/// Waits until `cond` holds, and fails on timeout: carrying on would type or paste into
/// whatever window happens to be in front.
///
/// `launched_over` is set after launching an app, to the window that was active before it.
async fn wait_for_condition(
    backend: &dyn OsBackend,
    cond: &WaitCondition,
    launched_over: Option<Option<isize>>,
) -> Result<()> {
    let start = Instant::now();
    let timeout = Duration::from_millis(cond.timeout_ms);
    let grace = LAUNCH_GRACE.min(timeout / 2);
    loop {
        if condition_met(backend, cond, launched_over.filter(|_| start.elapsed() < grace)) {
            break;
        }
        if start.elapsed() >= timeout {
            let what = [&cond.window_title_contains, &cond.element_name]
                .into_iter()
                .flatten()
                .map(|s| format!("'{}'", s))
                .collect::<Vec<_>>()
                .join(" / ");
            bail!("{} did not appear within {} ms", what, cond.timeout_ms);
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    if cond.settle_ms > 0 {
        tokio::time::sleep(Duration::from_millis(cond.settle_ms)).await;
    }
    Ok(())
}

fn condition_met(
    backend: &dyn OsBackend,
    cond: &WaitCondition,
    launched_over: Option<Option<isize>>,
) -> bool {
    if let Some(title) = &cond.window_title_contains {
        let needle = title.to_lowercase();
        let matching = backend
            .foreground_window()
            .ok()
            .flatten()
            .filter(|w| w.title.to_lowercase().contains(&needle));
        let ready = match (matching, launched_over) {
            // Just launched: the window that was already active is probably an older instance.
            (Some(win), Some(before)) => Some(win.handle) != before,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => backend.focus_window(title).is_ok(),
        };
        if !ready {
            return false;
        }
    }
    if let Some(name) = &cond.element_name {
        let target = UiTarget { name: Some(name.clone()), ..Default::default() };
        return backend.find_element(&target).ok().flatten().is_some();
    }
    true
}

#[cfg(test)]
mod tests;
