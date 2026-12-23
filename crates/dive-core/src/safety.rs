use crate::skill::StepAction;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafetyVerdict {
    Allow,
    Confirm { reason: String },
    Deny { reason: String },
}

#[derive(Debug, Clone, Default)]
pub struct SafetyGate {
    pub allow_risky: bool,
    /// When non-empty, the only apps the skill may launch or send input to.
    pub allowed_apps: Vec<String>,
}

const RISKY_CLICK_WORDS: &[&str] = &[
    "delete",
    "remove permanently",
    "pay now",
    "buy now",
    "place order",
    "purchase",
    "transfer",
    "uninstall",
];

/// Programs that run whatever they are given on their command line.
const INTERPRETERS: &[&str] = &[
    "cmd", "powershell", "pwsh", "wscript", "cscript", "mshta", "rundll32", "regsvr32", "reg",
    "bash", "wsl", "wt", "shutdown",
];

impl SafetyGate {
    pub fn evaluate(&self, action: &StepAction) -> SafetyVerdict {
        // The allowlist is a property of the skill, so `allow_risky` does not lift it.
        if let StepAction::LaunchApp { command, .. } = action {
            if !self.is_app_allowed(command) {
                return SafetyVerdict::Deny {
                    reason: format!("'{}' is not in this skill's allowed_apps", command),
                };
            }
        }
        if self.allow_risky {
            return SafetyVerdict::Allow;
        }
        match action {
            StepAction::Click { target, .. } => target
                .name
                .as_deref()
                .map(|name| self.evaluate_click_name(name))
                .unwrap_or(SafetyVerdict::Allow),
            StepAction::PressKey { chord } => {
                let keys = canonical_chord(chord);
                let is = |want: &[&str]| keys.len() == want.len() && want.iter().all(|k| keys.iter().any(|x| x == k));
                if is(&["alt", "f4"]) || is(&["ctrl", "shift", "delete"]) {
                    return SafetyVerdict::Confirm {
                        reason: format!("Hotkey '{}' can close apps or delete data", chord),
                    };
                }
                SafetyVerdict::Allow
            }
            StepAction::LaunchApp { command, args } => {
                let stem = app_stem(command);
                if !args.is_empty() && INTERPRETERS.contains(&stem.as_str()) {
                    return SafetyVerdict::Confirm {
                        reason: format!("Launching '{}' with arguments can run arbitrary commands", command),
                    };
                }
                SafetyVerdict::Allow
            }
            _ => SafetyVerdict::Allow,
        }
    }

    /// Checks a control's visible name. Also used by the runner on the element it actually
    /// resolved, which may have been matched by AutomationId alone.
    pub fn evaluate_click_name(&self, name: &str) -> SafetyVerdict {
        if self.allow_risky {
            return SafetyVerdict::Allow;
        }
        let lower = name.to_lowercase();
        match RISKY_CLICK_WORDS.iter().find(|w| lower.contains(*w)) {
            Some(word) => SafetyVerdict::Confirm {
                reason: format!("Target '{}' matches destructive/financial keyword '{}'", name, word),
            },
            None => SafetyVerdict::Allow,
        }
    }

    pub fn is_app_allowed(&self, app: &str) -> bool {
        if self.allowed_apps.is_empty() {
            return true;
        }
        let stem = app_stem(app);
        self.allowed_apps.iter().any(|a| app_stem(a) == stem)
    }
}

/// `C:\Windows\notepad.exe` -> `notepad`
fn app_stem(app: &str) -> String {
    let base = app.trim().trim_matches('"').rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_string()
}

/// Resolves key aliases so "Menu + F4" is recognised as alt+f4.
fn canonical_chord(chord: &str) -> Vec<String> {
    chord
        .split('+')
        .map(|k| k.trim().to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .map(|k| match k.as_str() {
            "control" => "ctrl".to_string(),
            "menu" => "alt".to_string(),
            "del" => "delete".to_string(),
            _ => k,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skill::UiTarget;

    fn press(chord: &str) -> StepAction {
        StepAction::PressKey { chord: chord.to_string() }
    }

    fn launch(command: &str, args: &[&str]) -> StepAction {
        StepAction::LaunchApp {
            command: command.to_string(),
            args: args.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn blocked(gate: &SafetyGate, action: &StepAction) -> bool {
        gate.evaluate(action) != SafetyVerdict::Allow
    }

    #[test]
    fn risky_chords_are_caught_in_any_spelling() {
        let gate = SafetyGate::default();
        for chord in ["alt+f4", "Alt + F4", "menu+f4", "control+shift+del", "shift+ctrl+delete"] {
            assert!(blocked(&gate, &press(chord)), "{chord}");
        }
        assert!(!blocked(&gate, &press("ctrl+v")));
    }

    #[test]
    fn risky_clicks_and_interpreters_need_opt_in() {
        let click = StepAction::Click {
            target: UiTarget { name: Some("Delete file".into()), ..Default::default() },
            button: "left".into(),
            double_click: false,
        };
        let shell = launch("C:\\Windows\\System32\\cmd.exe", &["/C", "del x"]);
        let gate = SafetyGate::default();
        assert!(blocked(&gate, &click));
        assert!(blocked(&gate, &shell));
        assert!(!blocked(&gate, &launch("notepad", &["a.txt"])));

        let risky = SafetyGate { allow_risky: true, ..Default::default() };
        assert!(!blocked(&risky, &click));
        assert!(!blocked(&risky, &shell));
    }

    #[test]
    fn allowlist_holds_even_with_allow_risky() {
        let gate = SafetyGate { allow_risky: true, allowed_apps: vec!["Notepad.exe".into()] };
        assert!(!blocked(&gate, &launch("notepad", &[])));
        assert!(blocked(&gate, &launch("msedge", &[])));
    }
}
