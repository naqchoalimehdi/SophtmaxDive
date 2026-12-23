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
    /// If true, failure in this step logs a warning and continues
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
    /// Optional allowlist of apps/executables this skill is permitted to touch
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
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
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
        fs::create_dir_all(&self.root)?;
        let path = self.path_for(&skill.name);
        let json = serde_json::to_string_pretty(skill)?;
        fs::write(&path, json).with_context(|| format!("write skill {}", path.display()))?;
        Ok(path)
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
                if let Ok(raw) = fs::read_to_string(&path) {
                    if let Ok(skill) = serde_json::from_str::<Skill>(&raw) {
                        out.push(skill);
                    }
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
