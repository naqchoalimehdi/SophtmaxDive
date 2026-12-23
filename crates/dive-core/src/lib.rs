pub mod examples;
pub mod llm;
pub mod memory;
pub mod safety;
pub mod skill;
pub mod util;

use std::path::PathBuf;

pub const APP_NAME: &str = "SophtmaxDive";
pub const VENDOR: &str = "sophtmax.com";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Root data directory: `~/.sophtmaxdive`
pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("SOPHTMAXDIVE_DATA_DIR") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".sophtmaxdive")
}

pub fn skills_dir() -> PathBuf {
    data_dir().join("skills")
}

pub fn recordings_dir() -> PathBuf {
    data_dir().join("recordings")
}

pub fn memory_file() -> PathBuf {
    data_dir().join("memory.json")
}
