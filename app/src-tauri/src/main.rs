#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use dive_core::llm::{
    clear_saved_llm_settings, load_saved_llm_settings, save_llm_settings_encrypted, LlmConfig,
    DEFAULT_MODEL,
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
    llm_max_tokens: u32,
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

/// Gets our own window out of the way, so that the app underneath receives the input.
async fn step_aside(window: &tauri::Window, settle_ms: u64) {
    let _ = window.minimize();
    tokio::time::sleep(std::time::Duration::from_millis(settle_ms)).await;
}

fn come_back(window: &tauri::Window) {
    let _ = window.unminimize();
    let _ = window.set_focus();
}

/// Runs a skill live. The window stays minimized after a success, so the result stays visible,
/// but returns after a failure so that the user sees what went wrong.
async fn run_live(window: &tauri::Window, skill: &Skill, opts: &RunOptions) -> Result<SkillRunReport, String> {
    step_aside(window, 300).await;
    let backend = default_backend();
    let result = execute_skill(backend.as_ref(), skill, opts).await.map_err(|e| format!("{:#}", e));
    if !matches!(&result, Ok(report) if report.ok) {
        come_back(window);
    }
    result
}

// `async` keeps the screen capture and UIA scan off the UI thread.
#[tauri::command(async)]
fn get_status() -> Result<AppStatus, String> {
    let backend = default_backend();
    let disp = backend.display_info().map_err(|e| e.to_string())?;
    let cap = backend.capture_jpeg(1280, 70).map_err(|e| e.to_string())?;
    let t_uia = Instant::now();
    let els = backend.inspect_elements(60).unwrap_or_default();
    let uia_ms = t_uia.elapsed().as_millis() as u64;
    let store = SkillStore::open_default().map_err(|e| e.to_string())?;
    let skills_count = store.list().map(|v| v.len()).unwrap_or(0);

    let (llm_configured, llm_model, llm_base_url, llm_max_tokens) = match LlmConfig::from_env(None) {
        Ok(cfg) => (true, cfg.model, cfg.base_url, cfg.max_tokens),
        Err(_) => {
            // No key yet: still show what was saved or set, so the form isn't reset.
            let saved = load_saved_llm_settings().ok().flatten();
            let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
            (
                false,
                env("SOPHTMAXDIVE_MODEL")
                    .or_else(|| saved.as_ref().map(|s| s.model.clone()).filter(|m| !m.is_empty()))
                    .unwrap_or_else(|| DEFAULT_MODEL.to_string()),
                env("SOPHTMAXDIVE_BASE_URL")
                    .or_else(|| saved.as_ref().map(|s| s.base_url.clone()).filter(|u| !u.is_empty()))
                    .unwrap_or_else(|| "https://dashscope-intl.aliyuncs.com/compatible-mode/v1".to_string()),
                saved.map_or(2048, |s| s.max_tokens),
            )
        }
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
        llm_max_tokens,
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
    dive_core::examples::install_default_skills()
        .map(|summary| summary.to_string())
        .map_err(|e| e.to_string())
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
    let opts = RunOptions {
        dry_run,
        allow_risky,
        vars: vars.unwrap_or_default(),
        ..Default::default()
    };
    if dry_run {
        let backend = default_backend();
        return execute_skill(backend.as_ref(), &skill, &opts).await.map_err(|e| e.to_string());
    }
    run_live(&window, &skill, &opts).await
}

#[tauri::command]
async fn quick_do_task(window: tauri::Window, goal: String) -> Result<SkillRunReport, String> {
    let (skill, _) = generate_skill_from_prompt("quick-task", &goal, None)
        .await
        .map_err(|e| e.to_string())?;
    run_live(&window, &skill, &RunOptions::default()).await
}

#[tauri::command]
async fn record_skill_clicks(
    window: tauri::Window,
    name: String,
    description: String,
    max_seconds: Option<u64>,
    enhance_with_ai: Option<bool>,
) -> Result<Skill, String> {
    step_aside(&window, 500).await;
    let backend = default_backend();
    let recorded = record_interactive_clicks(
        backend.as_ref(),
        &name,
        &description,
        max_seconds.unwrap_or(90),
    )
    .await;
    // Before any `?`: an error must not leave the window minimized.
    come_back(&window);
    let trace = recorded.map_err(|e| e.to_string())?;

    // Save the plain recording first, so it survives if the AI step fails.
    let (skill, _) = compile_trace_to_skill(&trace).map_err(|e| e.to_string())?;
    if !enhance_with_ai.unwrap_or(false) {
        return Ok(skill);
    }
    generate_skill_from_prompt(&name, &description, Some(&trace))
        .await
        .map(|(enhanced, _)| enhanced)
        .map_err(|e| format!("Saved the plain recording as '{}', but AI optimization failed: {:#}", skill.name, e))
}

#[tauri::command]
async fn generate_skill_ai(name: String, goal: String) -> Result<Skill, String> {
    let (skill, _) = generate_skill_from_prompt(&name, &goal, None)
        .await
        .map_err(|e| e.to_string())?;
    Ok(skill)
}

#[tauri::command]
async fn observe_now(
    window: tauri::Window,
    include_screenshot: bool,
    max_elements: Option<usize>,
) -> Result<Observation, String> {
    // Otherwise the "active window" would always be SophtmaxDive itself.
    step_aside(&window, 400).await;
    let backend = default_backend();
    let result = observe_desktop(backend.as_ref(), include_screenshot, max_elements.unwrap_or(50));
    come_back(&window);
    result.map_err(|e| e.to_string())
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
    // `set_llm_env` applied all of these to this process.
    for name in [
        "SOPHTMAXDIVE_API_KEY",
        "SOPHTMAXDIVE_BASE_URL",
        "SOPHTMAXDIVE_MODEL",
        "SOPHTMAXDIVE_MAX_TOKENS",
    ] {
        std::env::remove_var(name);
    }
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
