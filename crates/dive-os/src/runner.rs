use crate::OsBackend;
use anyhow::{anyhow, Result};
use dive_core::llm::{complete_text, fetch_page_text, LlmConfig};
use dive_core::memory::WorkingMemory;
use dive_core::safety::{SafetyGate, SafetyVerdict};
use dive_core::skill::{Skill, SkillRunReport, StepAction, StepExecutionReport, WaitCondition};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub dry_run: bool,
    pub allow_risky: bool,
    pub vars: BTreeMap<String, String>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            allow_risky: false,
            vars: BTreeMap::new(),
        }
    }
}

/// Executes a compiled SophtmaxDive Skill using the 3-Tier Engine:
/// - Tier 1: Native OS launch / window focus / UIA semantic element match / HTTP fetch / clipboard
/// - Tier 2: Normalized coordinate fallback (resolution-independent)
/// - Tier 3: Targeted text-only LLM cognitive transform (e.g. summarization)
pub async fn execute_skill(
    backend: &dyn OsBackend,
    skill: &Skill,
    opts: &RunOptions,
) -> Result<SkillRunReport> {
    let run_start = Instant::now();
    let gate = SafetyGate {
        dry_run: opts.dry_run,
        allow_risky: opts.allow_risky,
    };

    let mut memory = WorkingMemory::load_default();
    for (k, v) in &skill.defaults {
        memory.set(k.clone(), v.clone());
    }
    for (k, v) in &opts.vars {
        memory.set(k.clone(), v.clone());
    }

    let mut step_reports = Vec::with_capacity(skill.steps.len());
    let mut outputs = BTreeMap::new();
    let mut run_ok = true;
    let mut run_error = None;

    for step in &skill.steps {
        if backend.is_escape_down() {
            run_ok = false;
            run_error = Some("Aborted by user (Escape key pressed)".to_string());
            break;
        }

        let t0 = Instant::now();
        match gate.evaluate(&step.action) {
            SafetyVerdict::Allow => {}
            SafetyVerdict::Confirm { reason } | SafetyVerdict::Deny { reason } => {
                step_reports.push(StepExecutionReport {
                    step_id: step.id.clone(),
                    title: step.title.clone(),
                    tier: "safety-gate".to_string(),
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    ok: false,
                    detail: Some(format!("Blocked by safety gate: {}", reason)),
                });
                run_ok = false;
                run_error = Some(reason);
                break;
            }
        }

        let exec_res = run_single_step(backend, &step.action, &mut memory, opts.dry_run).await;
        match exec_res {
            Ok((tier, output_opt, detail)) => {
                if let (Some(key), Some(val)) = (&step.save_to, output_opt) {
                    memory.set(key.clone(), val.clone());
                    outputs.insert(key.clone(), val);
                    let _ = memory.save_default();
                }

                if let Some(wait_cond) = &step.wait_after {
                    if !opts.dry_run {
                        wait_for_condition(backend, wait_cond).await;
                    }
                }

                step_reports.push(StepExecutionReport {
                    step_id: step.id.clone(),
                    title: step.title.clone(),
                    tier,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    ok: true,
                    detail,
                });
            }
            Err(err) => {
                step_reports.push(StepExecutionReport {
                    step_id: step.id.clone(),
                    title: step.title.clone(),
                    tier: "error".to_string(),
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    ok: false,
                    detail: Some(err.to_string()),
                });
                if !step.optional {
                    run_ok = false;
                    run_error = Some(format!("Step '{}' failed: {}", step.title, err));
                    break;
                }
            }
        }
    }

    Ok(SkillRunReport {
        skill_name: skill.name.clone(),
        ok: run_ok,
        total_elapsed_ms: run_start.elapsed().as_millis() as u64,
        steps: step_reports,
        outputs,
        error: run_error,
    })
}

async fn run_single_step(
    backend: &dyn OsBackend,
    action: &StepAction,
    memory: &mut WorkingMemory,
    dry_run: bool,
) -> Result<(String, Option<String>, Option<String>)> {
    match action {
        StepAction::LaunchApp { command, args } => {
            let rendered_cmd = memory.render_template(command);
            let rendered_args: Vec<String> = args.iter().map(|a| memory.render_template(a)).collect();
            if !dry_run {
                backend.launch_app(&rendered_cmd, &rendered_args)?;
            }
            Ok((
                "tier1-native".to_string(),
                None,
                Some(format!("launch {} {:?}", rendered_cmd, rendered_args)),
            ))
        }
        StepAction::FocusWindow { title_contains } => {
            let needle = memory.render_template(title_contains);
            if dry_run {
                return Ok(("tier1-native".to_string(), None, Some(format!("would focus '{}'", needle))));
            }
            let win = backend.focus_window(&needle)?;
            Ok(("tier1-native".to_string(), None, Some(format!("focused '{}'", win.title))))
        }
        StepAction::CloseWindow { title_contains } => {
            let needle = memory.render_template(title_contains);
            if dry_run {
                return Ok(("tier1-native".to_string(), None, Some(format!("would close '{}'", needle))));
            }
            let win = backend.close_window(&needle)?;
            Ok(("tier1-native".to_string(), None, Some(format!("closed '{}'", win.title))))
        }
        StepAction::Click {
            target,
            button,
            double_click,
        } => {
            if let Some(win_hint) = &target.window_title_contains {
                if !dry_run {
                    let _ = backend.focus_window(win_hint);
                }
            }
            // Tier 1: Semantic UIA element resolution
            if let Ok(Some(el)) = backend.find_element(target) {
                let (cx, cy) = el.center();
                if !dry_run {
                    backend.click(cx, cy, button, *double_click)?;
                }
                return Ok((
                    "tier1-uia".to_string(),
                    None,
                    Some(format!("clicked UIA '{}' ({}) at ({},{})", el.name, el.control_type, cx, cy)),
                ));
            }
            // Tier 2: Normalized or absolute coordinate fallback
            let disp = backend.display_info()?;
            let (x, y) = if let (Some(rx), Some(ry)) = (target.rel_x, target.rel_y) {
                ((rx * disp.width as f32).round() as i32, (ry * disp.height as f32).round() as i32)
            } else if let (Some(ax), Some(ay)) = (target.x, target.y) {
                (ax, ay)
            } else {
                return Err(anyhow!(
                    "Could not find UIA element {:?} and no fallback coordinates were recorded",
                    target.name
                ));
            };
            if !dry_run {
                backend.click(x, y, button, *double_click)?;
            }
            Ok((
                "tier2-coords".to_string(),
                None,
                Some(format!("clicked fallback coords ({},{})", x, y)),
            ))
        }
        StepAction::TypeText { text } => {
            let rendered = memory.render_template(text);
            if !dry_run {
                backend.type_text(&rendered)?;
            }
            Ok((
                "tier1-native".to_string(),
                None,
                Some(format!("typed {} chars", rendered.len())),
            ))
        }
        StepAction::PressKey { chord } => {
            if !dry_run {
                backend.press_chord(chord)?;
            }
            Ok(("tier1-native".to_string(), None, Some(format!("pressed '{}'", chord))))
        }
        StepAction::Scroll { x, y, delta_y } => {
            let disp = backend.display_info()?;
            let sx = x.unwrap_or(disp.width / 2);
            let sy = y.unwrap_or(disp.height / 2);
            if !dry_run {
                backend.scroll(sx, sy, *delta_y)?;
            }
            Ok(("tier1-native".to_string(), None, Some(format!("scroll dy={} at ({},{})", delta_y, sx, sy))))
        }
        StepAction::ReadWindowText {
            window_title_contains,
            max_chars,
        } => {
            if let Some(title) = window_title_contains {
                if !dry_run {
                    let _ = backend.focus_window(title);
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }
            let text = backend.read_window_text(*max_chars)?;
            Ok((
                "tier1-uia".to_string(),
                Some(text.clone()),
                Some(format!("read {} chars via UIA", text.len())),
            ))
        }
        StepAction::FetchPageText { url, max_chars } => {
            let rendered_url = memory.render_template(url);
            let text = fetch_page_text(&rendered_url, *max_chars).await?;
            Ok((
                "tier1-http".to_string(),
                Some(text.clone()),
                Some(format!("fetched {} chars from {}", text.len(), rendered_url)),
            ))
        }
        StepAction::SetClipboard { text } => {
            let rendered = memory.render_template(text);
            if !dry_run {
                backend.set_clipboard(&rendered)?;
            }
            Ok((
                "tier1-native".to_string(),
                Some(rendered.clone()),
                Some(format!("clipboard set ({} chars)", rendered.len())),
            ))
        }
        StepAction::PasteClipboard => {
            if !dry_run {
                backend.press_chord("ctrl+v")?;
            }
            Ok(("tier1-native".to_string(), None, Some("pasted clipboard (ctrl+v)".to_string())))
        }
        StepAction::GetClipboard => {
            let text = backend.get_clipboard()?;
            Ok((
                "tier1-native".to_string(),
                Some(text.clone()),
                Some(format!("read {} chars from clipboard", text.len())),
            ))
        }
        StepAction::Wait { ms } => {
            if !dry_run {
                tokio::time::sleep(Duration::from_millis(*ms)).await;
            }
            Ok(("tier1-wait".to_string(), None, Some(format!("waited {} ms", ms))))
        }
        StepAction::LlmTransform {
            prompt,
            system,
            model,
        } => {
            let rendered_prompt = memory.render_template(prompt);
            let cfg = LlmConfig::from_env(model.as_deref())?;
            let reply = complete_text(&cfg, system.as_deref(), &rendered_prompt).await?;
            Ok((
                "tier3-llm".to_string(),
                Some(reply.clone()),
                Some(format!("LLM '{}' produced {} chars", cfg.model, reply.len())),
            ))
        }
    }
}

async fn wait_for_condition(backend: &dyn OsBackend, cond: &WaitCondition) {
    let deadline = Instant::now() + Duration::from_millis(cond.timeout_ms);
    while Instant::now() < deadline {
        let mut matched = true;
        if let Some(title) = &cond.window_title_contains {
            let needle = title.to_ascii_lowercase();
            let fg_ok = backend
                .foreground_window()
                .ok()
                .flatten()
                .map(|w| w.title.to_ascii_lowercase().contains(&needle))
                .unwrap_or(false);
            if !fg_ok {
                // Also check if any window matches and focus it
                if backend.focus_window(title).is_err() {
                    matched = false;
                }
            }
        }
        if matched {
            if let Some(el_name) = &cond.element_name {
                let target = dive_core::skill::UiTarget {
                    name: Some(el_name.clone()),
                    ..Default::default()
                };
                if backend.find_element(&target).ok().flatten().is_none() {
                    matched = false;
                }
            }
        }
        if matched {
            break;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    if cond.settle_ms > 0 {
        tokio::time::sleep(Duration::from_millis(cond.settle_ms)).await;
    }
}
