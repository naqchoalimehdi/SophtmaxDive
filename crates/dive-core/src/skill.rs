use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

/// A semantic + visual UI anchor recorded during step-by-step training.
/// Execution always tries Tier-1 semantic matching (UIA/AX) first,
/// and falls back to relative/absolute coordinates only when needed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiTarget {
    /// Accessibility element name (e.g. "Blank document", "Address and search bar")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Accessibility control type (e.g. "Button", "Edit", "Hyperlink", "ListItem")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_type: Option<String>,
    /// OS AutomationId when available (most stable anchor on Windows)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation_id: Option<String>,
    /// Substring of the target window title
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_title_contains: Option<String>,
    /// Fallback absolute screen X coordinate
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    /// Fallback absolute screen Y coordinate
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    /// Fallback normalized X coordinate (0.0..=1.0) for resolution independence
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_x: Option<f32>,
    /// Fallback normalized Y coordinate (0.0..=1.0) for resolution independence
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel_y: Option<f32>,
}

/// Condition to wait for before/after a step instead of blind sleeps.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WaitCondition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_title_contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_name: Option<String>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub settle_ms: u64,
}

fn default_timeout_ms() -> u64 {
    8000
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    let opt = Option::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

fn deserialize_string_map<'de, D>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt: Option<BTreeMap<String, serde_json::Value>> = Option::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    if let Some(map) = opt {
        for (k, v) in map {
            let s = match v {
                serde_json::Value::String(s) => s,
                serde_json::Value::Null => String::new(),
                other => other.to_string(),
            };
            out.insert(k, s);
        }
    }
    Ok(out)
}

fn deserialize_string_vec<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt: Option<Vec<serde_json::Value>> = Option::deserialize(deserializer)?;
    let mut out = Vec::new();
    if let Some(list) = opt {
        for v in list {
            let s = match v {
                serde_json::Value::String(s) => s,
                serde_json::Value::Null => String::new(),
                other => other.to_string(),
            };
            out.push(s);
        }
    }
    Ok(out)
}

fn default_schema_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StepAction {
    /// Launch a desktop app or URL directly via OS (Tier 1, instant)
    LaunchApp {
        command: String,
        #[serde(default, deserialize_with = "deserialize_string_vec")]
        args: Vec<String>,
    },
    /// Focus an existing window whose title contains `title_contains` (Tier 1)
    FocusWindow { title_contains: String },
    /// Cleanly close a window/dialog whose title contains `title_contains` via OS WM_CLOSE (Tier 1)
    CloseWindow { title_contains: String },
    /// Click a semantic UIA target or fallback coordinates
    Click {
        target: UiTarget,
        #[serde(default = "default_button")]
        button: String,
        #[serde(default)]
        double_click: bool,
    },
    /// Type Unicode text (supports `{{memory_key}}` template substitution)
    TypeText { text: String },
    /// Send a keyboard chord (e.g. "ctrl+l", "ctrl+v", "return", "win", "alt+f4")
    PressKey { chord: String },
    /// Scroll at coordinates (or screen center if omitted)
    Scroll {
        #[serde(default)]
        x: Option<i32>,
        #[serde(default)]
        y: Option<i32>,
        delta_y: i32,
    },
    /// Read visible text from the active window's UIA accessibility tree into `save_to`
    ReadWindowText {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_title_contains: Option<String>,
        #[serde(default = "default_max_chars")]
        max_chars: usize,
    },
    /// Fast Tier-1 HTTP fetch + HTML text extraction for public web pages into `save_to`
    FetchPageText {
        url: String,
        #[serde(default = "default_max_chars")]
        max_chars: usize,
    },
    /// Write text (with `{{var}}` interpolation) to system clipboard
    SetClipboard { text: String },
    /// Paste clipboard (`ctrl+v`) — dramatically faster than typing long summaries
    PasteClipboard,
    /// Read system clipboard into `save_to`
    GetClipboard,
    /// Explicit wait (ms)
    Wait { ms: u64 },
    /// Tier-3 cognitive step: text-only LLM transform using `{{var}}` from working memory
    LlmTransform {
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
}

impl StepAction {
    /// Returns this action with every `{{var}}` placeholder filled in from working memory.
    pub fn rendered(&self, memory: &crate::memory::WorkingMemory) -> StepAction {
        let r = |s: &String| memory.render_template(s);
        let ro = |s: &Option<String>| s.as_ref().map(r);
        match self {
            StepAction::LaunchApp { command, args } => StepAction::LaunchApp {
                command: r(command),
                args: args.iter().map(r).collect(),
            },
            StepAction::FocusWindow { title_contains } => StepAction::FocusWindow {
                title_contains: r(title_contains),
            },
            StepAction::CloseWindow { title_contains } => StepAction::CloseWindow {
                title_contains: r(title_contains),
            },
            StepAction::Click { target, button, double_click } => StepAction::Click {
                target: UiTarget {
                    name: ro(&target.name),
                    window_title_contains: ro(&target.window_title_contains),
                    ..target.clone()
                },
                button: button.clone(),
                double_click: *double_click,
            },
            StepAction::TypeText { text } => StepAction::TypeText { text: r(text) },
            StepAction::PressKey { chord } => StepAction::PressKey { chord: r(chord) },
            StepAction::ReadWindowText { window_title_contains, max_chars } => {
                StepAction::ReadWindowText {
                    window_title_contains: ro(window_title_contains),
                    max_chars: *max_chars,
                }
            }
            StepAction::FetchPageText { url, max_chars } => StepAction::FetchPageText {
                url: r(url),
                max_chars: *max_chars,
            },
            StepAction::SetClipboard { text } => StepAction::SetClipboard { text: r(text) },
            StepAction::LlmTransform { prompt, system, model } => StepAction::LlmTransform {
                prompt: r(prompt),
                system: ro(system),
                model: model.clone(),
            },
            StepAction::Scroll { .. }
            | StepAction::PasteClipboard
            | StepAction::GetClipboard
            | StepAction::Wait { .. } => self.clone(),
        }
    }
}

fn default_button() -> String {
    "left".to_string()
}

fn default_max_chars() -> usize {
    6000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillStep {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    pub action: StepAction,
    /// Optional condition to wait for after executing this step
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_after: Option<WaitCondition>,
    /// Optional working-memory variable name to store this step's output
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_to: Option<String>,
    /// If true, a failure in this step is reported but the run continues
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub optional: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "Utc::now")]
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub tags: Vec<String>,
    /// Optional allowlist of executables (e.g. "notepad", "msedge.exe") this skill may launch,
    /// read, or send input to. Empty means no restriction.
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub allowed_apps: Vec<String>,
    /// Default input variables (can be overridden at runtime)
    #[serde(default, deserialize_with = "deserialize_string_map")]
    pub defaults: BTreeMap<String, String>,
    pub steps: Vec<SkillStep>,
}

impl Skill {
    pub fn new(name: impl Into<String>, description: impl Into<String>, steps: Vec<SkillStep>) -> Self {
        Self {
            schema_version: 1,
            name: sanitize_skill_name(&name.into()),
            description: description.into(),
            created_at: Utc::now(),
            updated_at: None,
            tags: Vec::new(),
            allowed_apps: Vec::new(),
            defaults: BTreeMap::new(),
            steps,
        }
    }
}

pub fn sanitize_skill_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        // Keep non-Latin letters too; dropping them made every such name collide on "unnamed-skill".
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            out.extend(ch.to_lowercase());
        } else if ch.is_whitespace() {
            out.push('-');
        }
    }
    if out.is_empty() {
        "unnamed-skill".to_string()
    } else {
        out
    }
}

/// Manages `.skill.json` files on disk in `~/.sophtmaxdive/skills/`.
pub struct SkillStore {
    root: PathBuf,
}

impl SkillStore {
    pub fn open_default() -> Result<Self> {
        let root = crate::skills_dir();
        fs::create_dir_all(&root).with_context(|| format!("create skills dir {}", root.display()))?;
        Ok(Self { root })
    }

    pub fn path_for(&self, name: &str) -> PathBuf {
        self.root
            .join(format!("{}.skill.json", sanitize_skill_name(name)))
    }

    pub fn save(&self, skill: &Skill) -> Result<PathBuf> {
        let path = self.path_for(&skill.name);
        crate::util::write_atomic(&path, &serde_json::to_string_pretty(skill)?)?;
        Ok(path)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.path_for(name).exists()
    }

    pub fn load(&self, name: &str) -> Result<Skill> {
        let path = self.path_for(name);
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("skill '{}' not found at {}", name, path.display()))?;
        let skill: Skill = serde_json::from_str(&raw)
            .with_context(|| format!("parse skill {}", path.display()))?;
        Ok(skill)
    }

    pub fn list(&self) -> Result<Vec<Skill>> {
        if !self.root.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("json") {
                let parsed = fs::read_to_string(&path)
                    .map_err(anyhow::Error::from)
                    .and_then(|raw| Ok(serde_json::from_str::<Skill>(&raw)?));
                match parsed {
                    Ok(skill) => out.push(skill),
                    Err(err) => tracing::warn!("skipping unreadable skill {}: {}", path.display(), err),
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    pub fn delete(&self, name: &str) -> Result<bool> {
        let path = self.path_for(name);
        if path.exists() {
            fs::remove_file(path)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepExecutionReport {
    pub step_id: String,
    pub title: String,
    pub tier: String,
    pub elapsed_ms: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillRunReport {
    pub skill_name: String,
    pub ok: bool,
    pub total_elapsed_ms: u64,
    pub steps: Vec<StepExecutionReport>,
    pub outputs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_names_are_safe_and_do_not_collide() {
        assert_eq!(sanitize_skill_name(" My Skill_1 "), "my-skill_1");
        assert_eq!(sanitize_skill_name("../../etc\\x"), "etcx");
        assert_eq!(sanitize_skill_name("خبریں"), "خبریں");
        assert_eq!(sanitize_skill_name("???"), "unnamed-skill");
    }

    #[test]
    fn built_in_skills_round_trip_through_json() {
        for skill in crate::examples::default_skills() {
            let json = serde_json::to_string(&skill).unwrap();
            let back: Skill = serde_json::from_str(&json).unwrap();
            assert_eq!(back.steps.len(), skill.steps.len());
        }
    }
}
