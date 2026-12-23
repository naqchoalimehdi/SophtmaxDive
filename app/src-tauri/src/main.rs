#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use dive_core::llm::{
    clear_saved_llm_settings, save_llm_settings_encrypted, LlmConfig,
};
use dive_core::memory::WorkingMemory;
use dive_core::skill::{Skill, SkillRunReport, SkillStore};
use dive_os::runner::{execute_skill, RunOptions};
use dive_os::{default_backend, observe_desktop, Observation};
use dive_trainer::{compile_trace_to_skill, generate_skill_from_prompt, record_interactive_clicks};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Debug, Serialize)]
struct AppStatus {
    app_name: String,
    version: String,
    vendor: String,
    display: String,
    capture_ms: u64,
    uia_elements: usize,
    uia_ms: u64,
    skills_count: usize,
    llm_configured: bool,
    llm_model: String,
    llm_base_url: String,
    cli_path: String,
}

#[derive(Debug, Serialize)]
struct AgentConfigs {
    cli_path: String,
    antigravity: String,
    claude_code: String,
    codex: String,
    hermes: String,
}

fn resolve_cli_path() -> String {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling: PathBuf = dir.join("sophtmaxdive.exe");
            if sibling.exists() {
                return sibling.display().to_string();
            }
        }
    }
    "sophtmaxdive".to_string()
}

#[tauri::command]
fn get_status() -> Result<AppStatus, String> {
    let backend = default_backend();
    let disp = backend.display_info().map_err(|e| e.to_string())?;
    let cap = backend.capture_jpeg(1280, 70).map_err(|e| e.to_string())?;
    let t_uia = Instant::now();
    let els = backend.inspect_elements(60).unwrap_or_default();
    let uia_ms = t_uia.elapsed().as_millis() as u64;
    let store = SkillStore::open_default().map_err(|e| e.to_string())?;
    let skills_count = store.list().map(|v| v.len()).unwrap_or(0);

    let (llm_configured, llm_model, llm_base_url) = match LlmConfig::from_env(None) {
        Ok(cfg) => (true, cfg.model, cfg.base_url),
        Err(_) => (
            false,
            std::env::var("SOPHTMAXDIVE_MODEL").unwrap_or_else(|_| "deepseek-v4.1-flash".to_string()),
            std::env::var("SOPHTMAXDIVE_BASE_URL")
                .unwrap_or_else(|_| "https://dashscope-intl.aliyuncs.com/compatible-mode/v1".to_string()),
        ),
    };

    Ok(AppStatus {
        app_name: dive_core::APP_NAME.to_string(),
        version: dive_core::VERSION.to_string(),
        vendor: dive_core::VENDOR.to_string(),
        display: format!("{}x{} px", disp.width, disp.height),
        capture_ms: cap.grab_ms + cap.encode_ms,
        uia_elements: els.len(),
        uia_ms,
        skills_count,
        llm_configured,
        llm_model,
        llm_base_url,
        cli_path: resolve_cli_path(),
    })
}

#[tauri::command]
fn list_skills() -> Result<Vec<Skill>, String> {
    let store = SkillStore::open_default().map_err(|e| e.to_string())?;
    store.list().map_err(|e| e.to_string())
}

#[tauri::command]
fn save_skill(skill: Skill) -> Result<String, String> {
    let store = SkillStore::open_default().map_err(|e| e.to_string())?;
    let path = store.save(&skill).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

#[tauri::command]
fn delete_skill(name: String) -> Result<bool, String> {
    let store = SkillStore::open_default().map_err(|e| e.to_string())?;
    store.delete(&name).map_err(|e| e.to_string())
}

#[tauri::command]
fn install_example_skills() -> Result<String, String> {
    let names = dive_core::examples::install_default_skills().map_err(|e| e.to_string())?;
    Ok(format!("Installed {} skills: {}", names.len(), names.join(", ")))
}

#[tauri::command]
async fn run_skill(
    window: tauri::Window,
    name: String,
    dry_run: bool,
    allow_risky: bool,
    vars: Option<BTreeMap<String, String>>,
) -> Result<SkillRunReport, String> {
    let store = SkillStore::open_default().map_err(|e| e.to_string())?;
    let skill = store.load(&name).map_err(|e| e.to_string())?;
    if !dry_run {
        // Minimize SophtmaxDive so Windows gives full foreground focus to target apps (Edge, Word, Notepad).
        let _ = window.minimize();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    let backend = default_backend();
    let report = execute_skill(
        backend.as_ref(),
        &skill,
        &RunOptions {
            dry_run,
            allow_risky,
            vars: vars.unwrap_or_default(),
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(report)
}

#[tauri::command]
async fn quick_do_task(window: tauri::Window, goal: String) -> Result<SkillRunReport, String> {
    let (skill, _) = generate_skill_from_prompt("quick-task", &goal, None)
        .await
        .map_err(|e| e.to_string())?;
    let _ = window.minimize();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let backend = default_backend();
    execute_skill(
        backend.as_ref(),
        &skill,
        &RunOptions {
            dry_run: false,
            allow_risky: false,
            vars: BTreeMap::new(),
        },
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn record_skill_clicks(
    window: tauri::Window,
    name: String,
    description: String,
    max_seconds: Option<u64>,
    enhance_with_ai: Option<bool>,
) -> Result<Skill, String> {
    let _ = window.minimize();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let backend = default_backend();
    let trace = record_interactive_clicks(
        backend.as_ref(),
        &name,
        &description,
        max_seconds.unwrap_or(90),
    )
    .await
    .map_err(|e| e.to_string())?;
    let (skill, _) = if enhance_with_ai.unwrap_or(false) {
        generate_skill_from_prompt(&name, &description, Some(&trace))
            .await
            .map_err(|e| e.to_string())?
    } else {
        compile_trace_to_skill(&trace).map_err(|e| e.to_string())?
    };
    let _ = window.unminimize();
    let _ = window.set_focus();
    Ok(skill)
}

#[tauri::command]
async fn generate_skill_ai(name: String, goal: String) -> Result<Skill, String> {
    let (skill, _) = generate_skill_from_prompt(&name, &goal, None)
        .await
        .map_err(|e| e.to_string())?;
    Ok(skill)
}

#[tauri::command]
fn observe_now(include_screenshot: bool, max_elements: Option<usize>) -> Result<Observation, String> {
    let backend = default_backend();
    observe_desktop(backend.as_ref(), include_screenshot, max_elements.unwrap_or(50))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn memory_list() -> BTreeMap<String, String> {
    WorkingMemory::load_default().values
}

#[tauri::command]
fn memory_set(key: String, value: String) -> Result<(), String> {
    let mut mem = WorkingMemory::load_default();
    mem.set(key, value);
    mem.save_default().map_err(|e| e.to_string())
}

#[tauri::command]
fn memory_clear() -> Result<(), String> {
    let mut mem = WorkingMemory::load_default();
    mem.clear();
    mem.save_default().map_err(|e| e.to_string())
}

#[tauri::command]
fn set_llm_env(
    api_key: String,
    base_url: String,
    model: String,
    max_tokens: Option<u32>,
    remember: Option<bool>,
) -> Result<String, String> {
    let mt = max_tokens.unwrap_or(2048);
    if !api_key.trim().is_empty() {
        std::env::set_var("SOPHTMAXDIVE_API_KEY", api_key.trim());
    }
    if !base_url.trim().is_empty() {
        std::env::set_var("SOPHTMAXDIVE_BASE_URL", base_url.trim());
    }
    if !model.trim().is_empty() {
        std::env::set_var("SOPHTMAXDIVE_MODEL", model.trim());
    }
    std::env::set_var("SOPHTMAXDIVE_MAX_TOKENS", mt.to_string());

    if remember.unwrap_or(true) {
        save_llm_settings_encrypted(&api_key, &base_url, &model, mt).map_err(|e| e.to_string())?;
        Ok("Saved securely (Windows DPAPI encrypted) and active now.".to_string())
    } else {
        Ok("Applied for this session only (in-memory).".to_string())
    }
}

#[tauri::command]
fn forget_llm_settings() -> Result<String, String> {
    std::env::remove_var("SOPHTMAXDIVE_API_KEY");
    clear_saved_llm_settings().map_err(|e| e.to_string())?;
    Ok("Cleared saved LLM key and settings.".to_string())
}

#[tauri::command]
fn get_agent_configs() -> AgentConfigs {
    let cli = resolve_cli_path();
    let esc = cli.replace('\\', "\\\\");
    let mcp_json = format!(
        "{{\n  \"mcpServers\": {{\n    \"sophtmaxdive\": {{\n      \"command\": \"{}\",\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}",
        esc
    );
    let codex = format!("codex mcp add sophtmaxdive -- \"{}\" mcp", cli);
    let hermes = format!(
        "mcp_servers:\n  sophtmaxdive:\n    command: \"{}\"\n    args:\n      - \"mcp\"",
        esc
    );
    AgentConfigs {
        cli_path: cli,
        antigravity: mcp_json.clone(),
        claude_code: mcp_json,
        codex,
        hermes,
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            get_status,
            list_skills,
            save_skill,
            delete_skill,
            install_example_skills,
            run_skill,
            quick_do_task,
            record_skill_clicks,
            generate_skill_ai,
            observe_now,
            memory_list,
            memory_set,
            memory_clear,
            set_llm_env,
            forget_llm_settings,
            get_agent_configs,
        ])
        .run(tauri::generate_context!())
        .expect("error while running SophtmaxDive desktop app");
}
