use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

/// Persistent cross-app working memory / scratchpad.
/// Solves the core computer-use problem where switching windows drops visual context.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkingMemory {
    pub values: BTreeMap<String, String>,
}

impl WorkingMemory {
    pub fn load_default() -> Self {
        let path = crate::memory_file();
        Self::load_from(&path).unwrap_or_default()
    }

    pub fn load_from(path: &PathBuf) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save_default(&self) -> Result<()> {
        let path = crate::memory_file();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.values.insert(key.into(), value.into());
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn remove(&mut self, key: &str) -> Option<String> {
        self.values.remove(key)
    }

    pub fn clear(&mut self) {
        self.values.clear();
    }

    /// Interpolates `{{key}}` placeholders with values from working memory.
    pub fn render_template(&self, template: &str) -> String {
        let mut out = template.to_string();
        for (k, v) in &self.values {
            let needle = format!("{{{{{}}}}}", k);
            if out.contains(&needle) {
                out = out.replace(&needle, v);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_interpolation_works() {
        let mut mem = WorkingMemory::default();
        mem.set("headlines", "1. A\n2. B");
        mem.set("app", "Word");
        let rendered = mem.render_template("Write into {{app}}:\n{{headlines}}");
        assert_eq!(rendered, "Write into Word:\n1. A\n2. B");
    }
}
