use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use dive_core::skill::{
    sanitize_skill_name, Skill, SkillStep, SkillStore, StepAction, UiTarget, WaitCondition,
};
use dive_core::util::{truncate_chars, write_atomic};
use dive_os::runner::{title_app_name, SECRET_PREFIX};
use dive_os::OsBackend;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedEvent {
    pub seq: usize,
    pub timestamp: DateTime<Utc>,
    pub window_title: String,
    pub process_name: String,
    pub action: StepAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_to: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrainingTrace {
    pub session_id: String,
    pub skill_name: String,
    pub description: String,
    pub started_at: DateTime<Utc>,
    pub events: Vec<RecordedEvent>,
}

impl TrainingTrace {
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            session_id: Uuid::new_v4().to_string(),
            skill_name: sanitize_skill_name(&name.into()),
            description: description.into(),
            started_at: Utc::now(),
            events: Vec::new(),
        }
    }

    pub fn push_event(
        &mut self,
        window_title: String,
        process_name: String,
        action: StepAction,
        note: Option<String>,
        save_to: Option<String>,
    ) {
        let seq = self.events.len() + 1;
        self.events.push(RecordedEvent {
            seq,
            timestamp: Utc::now(),
            window_title,
            process_name,
            action,
            note,
            save_to,
        });
    }

    pub fn save_trace(&self) -> Result<PathBuf> {
        let id = truncate_chars(&self.session_id, 8);
        let path = dive_core::recordings_dir().join(format!("{}-{}.trace.json", self.skill_name, id));
        write_atomic(&path, &serde_json::to_string_pretty(self)?)?;
        Ok(path)
    }

    pub fn load_active() -> Result<Self> {
        let path = active_trace_path();
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("no active training session at {}", path.display()))?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save_active(&self) -> Result<()> {
        write_atomic(&active_trace_path(), &serde_json::to_string_pretty(self)?)
    }

    pub fn clear_active() {
        let _ = fs::remove_file(active_trace_path());
    }
}

fn active_trace_path() -> PathBuf {
    dive_core::recordings_dir().join("active_session.json")
}

/// Captures a single live click event at the current cursor position with full UIA semantic metadata.
pub fn capture_click_at_cursor(backend: &dyn OsBackend, button: &str) -> Result<RecordedEvent> {
    let disp = backend.display_info()?;
    let (x, y) = backend.cursor_pos()?;
    let fg = backend.foreground_window().ok().flatten();
    let window_title = fg.as_ref().map(|w| w.title.clone()).unwrap_or_default();
    let process_name = fg.as_ref().map(|w| w.process_name.clone()).unwrap_or_default();
    let el = backend.element_at_point(x, y).ok().flatten();

    let target = UiTarget {
        name: el.as_ref().map(|e| e.name.clone()).filter(|s| !s.is_empty()),
        control_type: el.as_ref().map(|e| e.control_type.clone()),
        automation_id: el
            .as_ref()
            .map(|e| e.automation_id.clone())
            .filter(|s| !s.is_empty()),
        window_title_contains: if window_title.is_empty() {
            None
        } else {
            Some(window_title.clone())
        },
        x: Some(x),
        y: Some(y),
        rel_x: Some((x as f32) / (disp.width.max(1) as f32)),
        rel_y: Some((y as f32) / (disp.height.max(1) as f32)),
    };

    let note = target
        .name
        .as_ref()
        .map(|n| format!("Click '{}' ({})", n, target.control_type.as_deref().unwrap_or("Control")))
        .or_else(|| Some(format!("Click at ({}, {})", x, y)));

    Ok(RecordedEvent {
        seq: 0,
        timestamp: Utc::now(),
        window_title,
        process_name,
        action: StepAction::Click {
            target,
            button: button.to_string(),
            double_click: false,
        },
        note,
        save_to: None,
    })
}

/// Two clicks this close together in time and space are recorded as one double-click.
const DOUBLE_CLICK_TIME: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_SLOP: i32 = 4;

/// Interactive desktop recorder: passively records user clicks (with UIA semantic anchors),
/// typed text, and hotkeys (Enter, Tab, Ctrl+C, Ctrl+V, etc.) until Escape is pressed.
///
/// Text typed into password fields is never stored; a `{{secret_N}}` placeholder is recorded instead.
pub async fn record_interactive_clicks(
    backend: &dyn OsBackend,
    skill_name: &str,
    description: &str,
    max_seconds: u64,
) -> Result<TrainingTrace> {
    let mut trace = TrainingTrace::new(skill_name, description);
    let mut keys = KeyRecorder::default();
    let mut left_was_down = false;
    let mut right_was_down = false;
    let mut last_left_click: Option<(Instant, i32, i32)> = None;
    let deadline = Instant::now() + Duration::from_secs(max_seconds);

    while Instant::now() < deadline && !backend.is_escape_down() {
        // 1. Clicks (flushing any buffered text first)
        let left = backend.is_left_mouse_down();
        let right = backend.is_right_mouse_down();
        for (button, pressed) in [("left", left && !left_was_down), ("right", right && !right_was_down)] {
            if !pressed {
                continue;
            }
            push_key_events(&mut trace, backend, keys.flush());
            let now = Instant::now();
            let (x, y) = backend.cursor_pos().unwrap_or((0, 0));
            let is_second_click = button == "left"
                && last_left_click.is_some_and(|(t, px, py)| {
                    now.duration_since(t) <= DOUBLE_CLICK_TIME
                        && (x - px).abs() <= DOUBLE_CLICK_SLOP
                        && (y - py).abs() <= DOUBLE_CLICK_SLOP
                });
            if is_second_click && make_last_click_double(&mut trace) {
                last_left_click = None;
                continue;
            }
            last_left_click = (button == "left").then_some((now, x, y));
            if let Ok(mut ev) = capture_click_at_cursor(backend, button) {
                ev.seq = trace.events.len() + 1;
                eprintln!(
                    "  [recorded #{}] {} | window='{}'",
                    ev.seq,
                    ev.note.as_deref().unwrap_or("click"),
                    ev.window_title
                );
                trace.events.push(ev);
            }
        }
        left_was_down = left;
        right_was_down = right;

        // 2. Typing & hotkeys
        let actions = keys.update(&backend.pressed_vks(), backend.is_caps_lock_on(), || {
            backend.is_password_focused()
        });
        push_key_events(&mut trace, backend, actions);

        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    push_key_events(&mut trace, backend, keys.flush());
    if !trace.events.is_empty() {
        trace.save_trace()?;
    }
    Ok(trace)
}

fn push_key_events(
    trace: &mut TrainingTrace,
    backend: &dyn OsBackend,
    actions: impl IntoIterator<Item = StepAction>,
) {
    for action in actions {
        let fg = backend.foreground_window().ok().flatten();
        let note = match &action {
            StepAction::TypeText { text } => format!("Type \"{}\"", truncate_chars(text, 40)),
            StepAction::PressKey { chord } => format!("Press {}", chord),
            _ => continue,
        };
        trace.push_event(
            fg.as_ref().map(|w| w.title.clone()).unwrap_or_default(),
            fg.map(|w| w.process_name).unwrap_or_default(),
            action,
            Some(note),
            None,
        );
    }
}

fn make_last_click_double(trace: &mut TrainingTrace) -> bool {
    let Some(ev) = trace.events.last_mut() else {
        return false;
    };
    match &mut ev.action {
        StepAction::Click { button, double_click, .. } if button == "left" && !*double_click => {
            *double_click = true;
            ev.note = ev.note.take().map(|n| n.replacen("Click", "Double-click", 1));
            true
        }
        _ => false,
    }
}

const VK_BACKSPACE: u16 = 0x08;
const VK_WIN: u16 = 0x5B;

/// Turns successive "keys currently held" samples into typed text and hotkey actions.
#[derive(Default)]
struct KeyRecorder {
    held: Vec<u16>,
    typed: String,
    /// Set while the user types into a password field; nothing they type is kept.
    in_secret: bool,
    secrets: usize,
    /// Another key was pressed while Win was held, so its release is not a lone Win press.
    win_used: bool,
}

impl KeyRecorder {
    fn flush(&mut self) -> Option<StepAction> {
        if std::mem::take(&mut self.in_secret) {
            self.secrets += 1;
            let text = format!("{{{{{}{}}}}}", SECRET_PREFIX, self.secrets);
            return Some(StepAction::TypeText { text });
        }
        let text = std::mem::take(&mut self.typed);
        (!text.is_empty()).then_some(StepAction::TypeText { text })
    }

    fn press(&mut self, out: &mut Vec<StepAction>, mods: &[(&str, bool)], key: &str) {
        out.extend(self.flush());
        let mut parts: Vec<&str> = mods.iter().filter(|(_, on)| *on).map(|(name, _)| *name).collect();
        parts.push(key);
        out.push(StepAction::PressKey { chord: parts.join("+") });
    }

    fn update(&mut self, now: &[u16], caps_lock: bool, is_password: impl Fn() -> bool) -> Vec<StepAction> {
        let mut out = Vec::new();
        let (shift, ctrl, alt) = (now.contains(&0x10), now.contains(&0x11), now.contains(&0x12));
        let win = now.contains(&VK_WIN);
        let mods = [("ctrl", ctrl), ("alt", alt), ("shift", shift), ("win", win)];

        for &vk in now {
            if matches!(vk, 0x10..=0x12 | VK_WIN) || self.held.contains(&vk) {
                continue;
            }
            if ctrl || alt || win {
                self.win_used |= win;
                if let Some(key) = vk_to_key_name(vk) {
                    self.press(&mut out, &mods, &key);
                }
            } else if vk == VK_BACKSPACE {
                // Edits the pending text when there is some; otherwise it is a real key press.
                if !self.in_secret && self.typed.pop().is_none() {
                    self.press(&mut out, &mods, "backspace");
                }
            } else if let Some(ch) = vk_to_char(vk, shift, caps_lock) {
                if self.typed.is_empty() && !self.in_secret {
                    self.in_secret = is_password();
                }
                if !self.in_secret {
                    self.typed.push(ch);
                }
            } else if let Some(key) = vk_to_key_name(vk) {
                self.press(&mut out, &mods, &key);
            }
        }

        if self.held.contains(&VK_WIN) && !win && !std::mem::take(&mut self.win_used) {
            self.press(&mut out, &[], "win");
        }
        self.held = now.to_vec();
        out
    }
}

/// US keyboard layout.
fn vk_to_char(vk: u16, shift: bool, caps_lock: bool) -> Option<char> {
    match vk {
        0x20 => Some(' '),
        0x41..=0x5A => {
            let base = (vk as u8) as char;
            Some(if shift != caps_lock { base } else { base.to_ascii_lowercase() })
        }
        0x30..=0x39 => {
            let shifted = [')', '!', '@', '#', '$', '%', '^', '&', '*', '('];
            let idx = (vk - 0x30) as usize;
            Some(if shift { shifted[idx] } else { (vk as u8) as char })
        }
        0x60..=0x69 => Some((b'0' + (vk - 0x60) as u8) as char),
        0x6A => Some('*'),
        0x6B => Some('+'),
        0x6D => Some('-'),
        0x6E => Some('.'),
        0x6F => Some('/'),
        0xC0 => Some(if shift { '~' } else { '`' }),
        0xBA => Some(if shift { ':' } else { ';' }),
        0xBB => Some(if shift { '+' } else { '=' }),
        0xBC => Some(if shift { '<' } else { ',' }),
        0xBD => Some(if shift { '_' } else { '-' }),
        0xBE => Some(if shift { '>' } else { '.' }),
        0xBF => Some(if shift { '?' } else { '/' }),
        0xDB => Some(if shift { '{' } else { '[' }),
        0xDC => Some(if shift { '|' } else { '\\' }),
        0xDD => Some(if shift { '}' } else { ']' }),
        0xDE => Some(if shift { '"' } else { '\'' }),
        _ => None,
    }
}

/// Name of a key as understood by `press_key`.
fn vk_to_key_name(vk: u16) -> Option<String> {
    let name = match vk {
        VK_BACKSPACE => "backspace",
        0x09 => "tab",
        0x0D => "return",
        0x20 => "space",
        0x21 => "pageup",
        0x22 => "pagedown",
        0x23 => "end",
        0x24 => "home",
        0x25 => "left",
        0x26 => "up",
        0x27 => "right",
        0x28 => "down",
        0x2D => "insert",
        0x2E => "delete",
        0xBB | 0x6B => "plus",
        0xBD | 0x6D => "minus",
        0x70..=0x7B => return Some(format!("f{}", vk - 0x70 + 1)),
        _ => return vk_to_char(vk, false, false).map(String::from),
    };
    Some(name.to_string())
}

/// AI Skill Builder: compiles a plain-English goal (optionally combined with a recorded trace)
/// into a clean, reusable SophtmaxDive Skill and saves it to the SkillStore.
pub async fn generate_skill_from_prompt(
    name: &str,
    goal: &str,
    trace: Option<&TrainingTrace>,
) -> Result<(Skill, PathBuf)> {
    let mut cfg = dive_core::llm::LlmConfig::from_env(None)?;
    // Give reasoning models plenty of headroom to emit complete Skill JSON without truncation.
    cfg.max_tokens = cfg.max_tokens.max(4096);
    let system = r#"You are the SophtmaxDive Skill Compiler (sophtmax.com).
Output ONLY valid raw JSON (no markdown fences, no commentary) matching this exact Skill schema:
{
  "schema_version": 1,
  "name": "kebab-case-name",
  "description": "Short description",
  "created_at": "2026-12-23T00:00:00Z",
  "tags": ["tag1"],
  "allowed_apps": [],
  "defaults": {},
  "steps": [
    {
      "id": "s1",
      "title": "Human-readable step title",
      "action": { ... },
      "wait_after": { "window_title_contains": "Word", "timeout_ms": 8000, "settle_ms": 500 },
      "save_to": "optional_memory_var",
      "optional": false
    }
  ]
}
Supported action objects (exact "type" values):
- {"type":"launch_app","command":"msedge","args":["https://example.com"]}
- {"type":"focus_window","title_contains":"Word"}
- {"type":"close_window","title_contains":"Activation Wizard"}
- {"type":"click","target":{"name":"Save","control_type":"Button","automation_id":null,"window_title_contains":null,"x":null,"y":null,"rel_x":null,"rel_y":null},"button":"left","double_click":false}
- {"type":"type_text","text":"Hello {{var}}"}
- {"type":"press_key","chord":"ctrl+v"}
- {"type":"scroll","x":null,"y":null,"delta_y":-300}
- {"type":"read_window_text","window_title_contains":null,"max_chars":6000}
- {"type":"fetch_page_text","url":"https://www.dawn.com","max_chars":7000}
- {"type":"set_clipboard","text":"{{summary}}"}
- {"type":"paste_clipboard"}
- {"type":"get_clipboard"}
- {"type":"wait","ms":1000}
- {"type":"llm_transform","system":"Plain text only.","prompt":"Summarize:\n{{raw}}","model":null}

Best practices:
- Prefer Tier-1 fast steps: launch_app (msedge/winword/notepad), fetch_page_text for public web pages, set_clipboard + paste_clipboard for long text, and {{var}} working memory between steps.
- For Word, launch "winword" with args ["/q","/n"], wait_after window_title_contains "Word", ALWAYS include an optional close_window step {"type":"close_window","title_contains":"Activation Wizard"} (optional: true) to dismiss Microsoft Office Activation Wizard if it appears, optional press_key "return" to open blank doc, then paste_clipboard.
- If a wait_after condition is not met in time the step fails, so only wait for windows that must appear, and set "optional": true on steps that may not apply.
- fetch_page_text output shows links as: text [https://address]. When links are wanted, tell llm_transform to copy those addresses exactly and never invent one.
- Never put passwords or keys in a Skill; use a {{secret_name}} variable.
- Notepad reopens the user's earlier tabs, so after launching "notepad" ALWAYS add a non-optional {"type":"press_key","chord":"ctrl+n"} step with wait_after {"window_title_contains":"Untitled - Notepad","timeout_ms":4000,"settle_ms":400} before typing or pasting.
- Keep steps minimal, fast, and deterministic."#;

    let mut user_prompt = format!(
        "Create a SophtmaxDive Skill named '{}'.\nGoal: {}\n",
        sanitize_skill_name(name),
        goal
    );
    if let Some(tr) = trace {
        if let Ok(trace_json) = serde_json::to_string_pretty(&tr.events) {
            user_prompt.push_str("\nUser's recorded desktop steps (refine and combine with the goal):\n");
            user_prompt.push_str(&trace_json);
        }
    }

    let raw = dive_core::llm::complete_text(&cfg, Some(system), &user_prompt).await?;
    let json_str = extract_json_object(&raw);
    let mut skill: Skill = serde_json::from_str(json_str).map_err(|e| {
        anyhow::anyhow!(
            "AI returned invalid Skill JSON ({}): {}",
            e,
            truncate_chars(&raw, 320)
        )
    })?;
    for (idx, st) in skill.steps.iter_mut().enumerate() {
        if st.id.trim().is_empty() {
            st.id = format!("s{}", idx + 1);
        }
        if st.title.trim().is_empty() {
            st.title = format!("Step {}", idx + 1);
        }
    }
    if skill.steps.is_empty() {
        anyhow::bail!("AI returned a Skill with no steps; try describing the goal in more detail");
    }
    skill.name = sanitize_skill_name(if name.trim().is_empty() { &skill.name } else { name });
    skill.schema_version = 1;
    let store = SkillStore::open_default()?;
    let path = store.save(&skill)?;
    Ok((skill, path))
}

fn extract_json_object(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if end >= start {
            return &trimmed[start..=end];
        }
    }
    trimmed
}

/// Compiles a recorded `TrainingTrace` into a reusable, high-speed `Skill`
/// and saves it to the `SkillStore`.
pub fn compile_trace_to_skill(trace: &TrainingTrace) -> Result<(Skill, PathBuf)> {
    if trace.events.is_empty() {
        anyhow::bail!("nothing was recorded, so no skill was saved");
    }
    let skill = trace_to_skill(trace);
    let path = SkillStore::open_default()?.save(&skill)?;
    Ok((skill, path))
}

fn trace_to_skill(trace: &TrainingTrace) -> Skill {
    let steps = trace
        .events
        .iter()
        .enumerate()
        .map(|(idx, ev)| SkillStep {
            id: format!("s{}", idx + 1),
            title: ev.note.clone().unwrap_or_else(|| format!("Step {}", idx + 1)),
            action: ev.action.clone(),
            // After launching an app, wait for the window it opened. Match on the app name:
            // the document part of the title differs from run to run.
            wait_after: match &ev.action {
                StepAction::LaunchApp { .. } if !ev.window_title.is_empty() => Some(WaitCondition {
                    window_title_contains: Some(
                        title_app_name(&ev.window_title).unwrap_or(&ev.window_title).to_string(),
                    ),
                    element_name: None,
                    timeout_ms: 8000,
                    settle_ms: 250,
                }),
                _ => None,
            },
            save_to: ev.save_to.clone(),
            optional: false,
        })
        .collect();
    Skill::new(&trace.skill_name, &trace.description, steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT: u16 = 0x10;
    const CTRL: u16 = 0x11;

    /// Feeds key samples, then flushes; text is shown as `"text"`, hotkeys by name.
    fn record(samples: &[&[u16]], caps: bool, password: bool) -> Vec<String> {
        let mut rec = KeyRecorder::default();
        let mut out = Vec::new();
        for s in samples {
            out.extend(rec.update(s, caps, || password));
        }
        out.extend(rec.flush());
        out.into_iter()
            .map(|a| match a {
                StepAction::TypeText { text } => format!("\"{}\"", text),
                StepAction::PressKey { chord } => chord,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    fn vk(c: char) -> u16 {
        c as u16
    }

    #[test]
    fn typing_respects_shift_caps_and_backspace() {
        let samples: &[&[u16]] =
            &[&[SHIFT, vk('H')], &[vk('H'), vk('I')], &[], &[vk('X')], &[], &[VK_BACKSPACE], &[], &[0x0D]];
        assert_eq!(record(samples, false, false), ["\"Hi\"", "return"]);
        assert_eq!(record(&[&[vk('A')], &[SHIFT, vk('B')]], true, false), ["\"Ab\""]);
    }

    #[test]
    fn hotkeys_are_kept_with_all_modifiers() {
        // Ctrl+B, Ctrl+P and similar used to be dropped, and Shift+Tab became Tab.
        assert_eq!(record(&[&[CTRL, vk('B')], &[], &[CTRL, vk('P')]], false, false), ["ctrl+b", "ctrl+p"]);
        assert_eq!(record(&[&[SHIFT, 0x09]], false, false), ["shift+tab"]);
        assert_eq!(record(&[&[CTRL, 0xBB], &[], &[0x74]], false, false), ["ctrl+plus", "f5"]);
    }

    #[test]
    fn win_combinations_and_lone_win() {
        assert_eq!(record(&[&[VK_WIN], &[VK_WIN, vk('R')], &[VK_WIN], &[]], false, false), ["win+r"]);
        assert_eq!(record(&[&[VK_WIN], &[]], false, false), ["win"]);
    }

    #[test]
    fn passwords_are_never_recorded() {
        let samples: &[&[u16]] = &[&[vk('P')], &[], &[vk('W')], &[], &[0x0D]];
        assert_eq!(record(samples, false, true), ["\"{{secret_1}}\"", "return"]);
    }

    #[test]
    fn launch_waits_for_the_app_not_the_document() {
        let mut trace = TrainingTrace::new("t", "");
        let launch = StepAction::LaunchApp { command: "winword".into(), args: vec![] };
        trace.push_event("Report.docx - Word".into(), "WINWORD.EXE".into(), launch, None, None);
        let skill = trace_to_skill(&trace);
        let wait = skill.steps[0].wait_after.as_ref().unwrap();
        assert_eq!(wait.window_title_contains.as_deref(), Some("Word"));
    }

    #[test]
    fn empty_recordings_are_not_saved() {
        assert!(compile_trace_to_skill(&TrainingTrace::new("t", "")).is_err());
    }
}
