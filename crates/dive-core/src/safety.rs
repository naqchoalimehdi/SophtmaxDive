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
    pub dry_run: bool,
    pub allow_risky: bool,
}

impl SafetyGate {
    pub fn evaluate(&self, action: &StepAction) -> SafetyVerdict {
        if self.allow_risky {
            return SafetyVerdict::Allow;
        }
        match action {
            StepAction::Click { target, .. } => {
                if let Some(name) = &target.name {
                    let lower = name.to_ascii_lowercase();
                    for risky in ["delete", "remove permanently", "pay now", "purchase", "transfer"] {
                        if lower.contains(risky) {
                            return SafetyVerdict::Confirm {
                                reason: format!("Target '{}' matches destructive/financial keyword '{}'", name, risky),
                            };
                        }
                    }
                }
                SafetyVerdict::Allow
            }
            StepAction::PressKey { chord } => {
                let lower = chord.to_ascii_lowercase();
                if lower == "alt+f4" || lower == "ctrl+shift+delete" {
                    return SafetyVerdict::Confirm {
                        reason: format!("Hotkey '{}' can close apps or delete data", chord),
                    };
                }
                SafetyVerdict::Allow
            }
            _ => SafetyVerdict::Allow,
        }
    }
}
