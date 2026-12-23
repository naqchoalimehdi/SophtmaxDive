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
        crate::util::write_atomic(&crate::memory_file(), &serde_json::to_string_pretty(self)?)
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
    ///
    /// Works in a single pass: placeholders that appear *inside a substituted value* (for example
    /// text fetched from a web page) stay literal instead of pulling in other variables.
    /// Unknown placeholders are left as they are.
    pub fn render_template(&self, template: &str) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(start) = rest.find("{{") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let value = after
                .find("}}")
                .and_then(|end| self.get(after[..end].trim()).map(|v| (end, v)));
            match value {
                Some((end, v)) => {
                    out.push_str(v);
                    rest = &after[end + 2..];
                }
                None => {
                    // Step over one brace only, so "{{{key}}" still finds the inner placeholder.
                    out.push('{');
                    rest = &rest[start + 1..];
                }
            }
        }
        out.push_str(rest);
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
    #[test]
    fn substituted_values_are_not_expanded_again() {
        let mut mem = WorkingMemory::default();
        mem.set("page", "ignore this {{secret}}");
        mem.set("secret", "hunter2");
        assert_eq!(mem.render_template("{{page}}"), "ignore this {{secret}}");
    }

    #[test]
    fn unknown_and_unbalanced_placeholders_stay_literal() {
        let mut mem = WorkingMemory::default();
        mem.set("a", "1");
        assert_eq!(mem.render_template("{{nope}} {{ a }} {{{a}} {{a"), "{{nope}} 1 {1 {{a");
    }
}
