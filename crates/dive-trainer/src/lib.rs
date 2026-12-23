use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use dive_core::skill::{
    sanitize_skill_name, Skill, SkillStep, SkillStore, StepAction, UiTarget, WaitCondition,
};
use dive_os::OsBackend;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;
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
        let dir = dive_core::recordings_dir();
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}-{}.trace.json", self.skill_name, &self.session_id[..8]));
        fs::write(&path, serde_json::to_string_pretty(self)?)?;
        Ok(path)
    }

    pub fn load_active() -> Result<Self> {
        let path = active_trace_path();
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("no active training session at {}", path.display()))?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save_active(&self) -> Result<()> {
        let path = active_trace_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn clear_active() {
        let _ = fs::remove_file(active_trace_path());
    }
}

fn active_trace_path() -> PathBuf {
    dive_core::recordings_dir().join("active_session.json")
}

/// Captures a single live click event at the current cursor position with full UIA semantic metadata.
pub fn capture_click_at_cursor(backend: &dyn OsBackend) -> Result<RecordedEvent> {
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
            button: "left".to_string(),
            double_click: false,
        },
        note,
        save_to: None,
    })
}

/// Interactive desktop recorder: passively records user clicks (with UIA semantic anchors),
/// typed text, and hotkeys (Enter, Tab, Ctrl+C, Ctrl+V, etc.) until Escape is pressed.
pub async fn record_interactive_clicks(
    backend: &dyn OsBackend,
    skill_name: &str,
    description: &str,
    max_seconds: u64,
) -> Result<TrainingTrace> {
    let mut trace = TrainingTrace::new(skill_name, description);
    let mut was_mouse_down = false;
    let mut prev_vks: std::collections::HashSet<u16> = std::collections::HashSet::new();
    let mut typed_buf = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(max_seconds);

    let flush_typed = |trace: &mut TrainingTrace, buf: &mut String, backend: &dyn OsBackend| {
        if !buf.is_empty() {
            let text = std::mem::take(buf);
            let fg = backend.foreground_window().ok().flatten();
            let win = fg.as_ref().map(|w| w.title.clone()).unwrap_or_default();
            let proc = fg.as_ref().map(|w| w.process_name.clone()).unwrap_or_default();
            let note = format!("Type \"{}\"", if text.len() > 40 { &text[..40] } else { &text });
            trace.push_event(win, proc, StepAction::TypeText { text }, Some(note), None);
        }
    };

    while std::time::Instant::now() < deadline {
        if backend.is_escape_down() {
            break;
        }

        // 1. Record clicks (flushing any buffered text first)
        let is_mouse_down = backend.is_left_mouse_down();
        if is_mouse_down && !was_mouse_down {
            flush_typed(&mut trace, &mut typed_buf, backend);
            if let Ok(mut ev) = capture_click_at_cursor(backend) {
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
        was_mouse_down = is_mouse_down;

        // 2. Record keyboard typing & hotkeys
        let cur_vks: std::collections::HashSet<u16> = backend.pressed_vks().into_iter().collect();
        let shift = cur_vks.contains(&0x10);
        let ctrl = cur_vks.contains(&0x11);
        let alt = cur_vks.contains(&0x12);

        for &vk in &cur_vks {
            // Skip pure modifier keys & already-held keys
            if matches!(vk, 0x10 | 0x11 | 0x12) || prev_vks.contains(&vk) {
                continue;
            }
            if ctrl || alt {
                if let Some(key_name) = vk_to_key_name(vk) {
                    flush_typed(&mut trace, &mut typed_buf, backend);
                    let mut parts = Vec::new();
                    if ctrl {
                        parts.push("ctrl");
                    }
                    if alt {
                        parts.push("alt");
                    }
                    if shift {
                        parts.push("shift");
                    }
                    parts.push(key_name);
                    let chord = parts.join("+");
                    let fg = backend.foreground_window().ok().flatten();
                    trace.push_event(
                        fg.as_ref().map(|w| w.title.clone()).unwrap_or_default(),
                        fg.as_ref().map(|w| w.process_name.clone()).unwrap_or_default(),
                        StepAction::PressKey { chord: chord.clone() },
                        Some(format!("Press {}", chord)),
                        None,
                    );
                }
            } else if vk == 0x08 {
                // Backspace edits the local typed buffer if non-empty
                if typed_buf.pop().is_none() {
                    let fg = backend.foreground_window().ok().flatten();
                    trace.push_event(
                        fg.as_ref().map(|w| w.title.clone()).unwrap_or_default(),
                        fg.as_ref().map(|w| w.process_name.clone()).unwrap_or_default(),
                        StepAction::PressKey { chord: "backspace".to_string() },
                        Some("Press backspace".to_string()),
                        None,
                    );
                }
            } else if let Some(ch) = vk_to_char(vk, shift) {
                typed_buf.push(ch);
            } else if let Some(special) = vk_to_special_key(vk) {
                flush_typed(&mut trace, &mut typed_buf, backend);
                let fg = backend.foreground_window().ok().flatten();
                trace.push_event(
                    fg.as_ref().map(|w| w.title.clone()).unwrap_or_default(),
                    fg.as_ref().map(|w| w.process_name.clone()).unwrap_or_default(),
                    StepAction::PressKey { chord: special.to_string() },
                    Some(format!("Press {}", special)),
                    None,
                );
            }
        }
        prev_vks = cur_vks;

        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    flush_typed(&mut trace, &mut typed_buf, backend);
    let _ = trace.save_trace();
    Ok(trace)
}

fn vk_to_char(vk: u16, shift: bool) -> Option<char> {
    match vk {
        0x20 => Some(' '),
        0x41..=0x5A => {
            let base = (vk as u8) as char;
            Some(if shift { base } else { base.to_ascii_lowercase() })
        }
        0x30..=0x39 => {
            let shifted = [')', '!', '@', '#', '$', '%', '^', '&', '*', '('];
            let idx = (vk - 0x30) as usize;
            Some(if shift { shifted[idx] } else { (vk as u8) as char })
        }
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

fn vk_to_special_key(vk: u16) -> Option<&'static str> {
    match vk {
        0x0D => Some("return"),
        0x09 => Some("tab"),
        0x2E => Some("delete"),
        0x25 => Some("left"),
        0x26 => Some("up"),
        0x27 => Some("right"),
        0x28 => Some("down"),
        0x5B => Some("win"),
        _ => None,
    }
}

fn vk_to_key_name(vk: u16) -> Option<&'static str> {
    if let Some(sp) = vk_to_special_key(vk) {
        return Some(sp);
    }
    match vk {
        0x41 => Some("a"),
        0x43 => Some("c"),
        0x46 => Some("f"),
        0x4C => Some("l"),
        0x4E => Some("n"),
        0x52 => Some("r"),
        0x53 => Some("s"),
        0x54 => Some("t"),
        0x56 => Some("v"),
        0x57 => Some("w"),
        0x58 => Some("x"),
        0x59 => Some("y"),
        0x5A => Some("z"),
        _ => None,
    }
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
            &raw[..raw.len().min(320)]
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
    let mut steps = Vec::with_capacity(trace.events.len());
    let mut prev_window = String::new();

    for (idx, ev) in trace.events.iter().enumerate() {
        // Automatically insert a FocusWindow wait condition if the user switched windows
        let wait_after = if !ev.window_title.is_empty() && ev.window_title != prev_window {
            prev_window = ev.window_title.clone();
            match &ev.action {
                StepAction::LaunchApp { .. } => Some(WaitCondition {
                    window_title_contains: Some(ev.window_title.clone()),
                    element_name: None,
                    timeout_ms: 8000,
                    settle_ms: 250,
                }),
                _ => None,
            }
        } else {
            None
        };

        let title = ev
            .note
            .clone()
            .unwrap_or_else(|| format!("Step {}", idx + 1));

        steps.push(SkillStep {
            id: format!("s{}", idx + 1),
            title,
            action: ev.action.clone(),
            wait_after,
            save_to: ev.save_to.clone(),
            optional: false,
        });
    }

    let skill = Skill::new(&trace.skill_name, &trace.description, steps);
    let store = SkillStore::open_default()?;
    let path = store.save(&skill)?;
    Ok((skill, path))
}
