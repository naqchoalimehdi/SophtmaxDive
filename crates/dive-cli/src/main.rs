use anyhow::{anyhow, Result};
use clap::{Parser, Subcommand};
use dive_core::llm::LlmConfig;
use dive_core::memory::WorkingMemory;
use dive_core::skill::{Skill, SkillStep, SkillStore, StepAction, WaitCondition};
use dive_os::runner::{execute_skill, RunOptions};
use dive_os::{default_backend, observe_desktop};
use dive_trainer::{compile_trace_to_skill, record_interactive_clicks, TrainingTrace};
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "sophtmaxdive",
    version = dive_core::VERSION,
    about = "SophtmaxDive (sophtmax.com) — ultra-low-latency Rust computer-use engine & trainable Skill runtime for AI agents."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Check OS capture speed, UIA accessibility, skills store, and LLM configuration
    Doctor,
    /// Observe the current desktop (foreground window, UIA elements, optional screenshot)
    Observe {
        #[arg(long)]
        screenshot: bool,
        #[arg(long, default_value_t = 40)]
        max_elements: usize,
        #[arg(long)]
        json: bool,
    },
    /// Manage and run trained Skills at millisecond speed
    Skill {
        #[command(subcommand)]
        action: SkillCmd,
    },
    /// Teach SophtmaxDive a new Skill step-by-step
    Train {
        #[command(subcommand)]
        action: TrainCmd,
    },
    /// Inspect or modify persistent cross-app working memory
    Memory {
        #[command(subcommand)]
        action: MemoryCmd,
    },
    /// Start the native MCP server over stdio (for Antigravity, Claude Code, Codex, Cursor)
    Mcp,
    /// Print ready-to-use MCP connection config for Antigravity, Claude Code, Codex, or Hermes Agent
    Connect {
        /// Target agent: antigravity | claude | codex | hermes | all
        #[arg(default_value = "all")]
        target: String,
    },
}

#[derive(Subcommand)]
enum SkillCmd {
    /// List all saved skills
    List,
    /// Print a skill's full JSON definition
    Show { name: String },
    /// Run a skill with the 3-tier engine
    Run {
        name: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        allow_risky: bool,
        /// Override variables: --var key=value
        #[arg(long = "var")]
        vars: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Delete a saved skill
    Delete { name: String },
    /// Install built-in example skills (including 'dawn-to-word')
    InstallExamples,
}

#[derive(Subcommand)]
enum TrainCmd {
    /// Interactively record desktop clicks (with semantic UIA anchors) until Escape is pressed
    Record {
        name: String,
        #[arg(short, long, default_value = "Recorded desktop workflow")]
        description: String,
        #[arg(long, default_value_t = 120)]
        max_seconds: u64,
    },
    /// Start a step-by-step scripted/agent training session
    Start {
        name: String,
        #[arg(short, long, default_value = "")]
        description: String,
    },
    /// Compile the active training session into a reusable Skill
    Finish,
}

#[derive(Subcommand)]
enum MemoryCmd {
    List,
    Get { key: String },
    Set { key: String, value: String },
    Clear,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Log strictly to stderr so `sophtmaxdive mcp` keeps stdout 100% clean JSON-RPC.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Doctor => cmd_doctor(),
        Commands::Observe {
            screenshot,
            max_elements,
            json,
        } => cmd_observe(screenshot, max_elements, json),
        Commands::Skill { action } => cmd_skill(action).await,
        Commands::Train { action } => cmd_train(action).await,
        Commands::Memory { action } => cmd_memory(action),
        Commands::Mcp => dive_mcp::serve_stdio().await,
        Commands::Connect { target } => cmd_connect(&target),
    }
}

fn cmd_doctor() -> Result<()> {
    let backend = default_backend();
    println!("{} {} ({})", dive_core::APP_NAME, dive_core::VERSION, dive_core::VENDOR);
    println!("Data dir: {}", dive_core::data_dir().display());

    let disp = backend.display_info()?;
    let cursor = backend.cursor_pos().unwrap_or((0, 0));
    println!("Display:  {}x{} px | cursor at ({}, {})", disp.width, disp.height, cursor.0, cursor.1);

    let cap = backend.capture_jpeg(1280, 70)?;
    println!(
        "Capture:  {}x{} JPEG q70 ({} KB) | grab={} ms, encode={} ms, total={} ms",
        cap.width,
        cap.height,
        cap.jpeg_bytes.len() / 1024,
        cap.grab_ms,
        cap.encode_ms,
        cap.grab_ms + cap.encode_ms
    );

    let t_uia = Instant::now();
    let els = backend.inspect_elements(80).unwrap_or_default();
    let fg = backend.foreground_window().ok().flatten();
    println!(
        "UIA Tree: {} elements in {} ms | foreground='{}'",
        els.len(),
        t_uia.elapsed().as_millis(),
        fg.map(|w| w.title).unwrap_or_else(|| "<none>".to_string())
    );

    let store = SkillStore::open_default()?;
    let skills = store.list()?;
    println!("Skills:   {} installed in {}", skills.len(), dive_core::skills_dir().display());

    match LlmConfig::from_env(None) {
        Ok(cfg) => println!("Tier-3 LLM: configured (model='{}', base_url='{}', max_tokens={})", cfg.model, cfg.base_url, cfg.max_tokens),
        Err(_) => println!("Tier-3 LLM: not configured (Tier-1/Tier-2 skills work offline; set SOPHTMAXDIVE_API_KEY for LLM steps)"),
    }
    Ok(())
}

fn cmd_observe(screenshot: bool, max_elements: usize, json_out: bool) -> Result<()> {
    let backend = default_backend();
    let obs = observe_desktop(backend.as_ref(), screenshot, max_elements)?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&obs)?);
    } else {
        println!(
            "Observed in {} ms | display {}x{} | cursor ({},{})",
            obs.observe_ms, obs.display.width, obs.display.height, obs.cursor.0, obs.cursor.1
        );
        if let Some(fg) = &obs.foreground_window {
            println!("Foreground: '{}' ({})", fg.title, fg.process_name);
        }
        println!("Elements ({}):", obs.elements.len());
        for el in obs.elements.iter().take(25) {
            let (cx, cy) = el.center();
            println!(
                "  [{}] {:10} '{}' center=({},{}) aid='{}'",
                el.id, el.control_type, el.name, cx, cy, el.automation_id
            );
        }
    }
    Ok(())
}

async fn cmd_skill(action: SkillCmd) -> Result<()> {
    let store = SkillStore::open_default()?;
    match action {
        SkillCmd::List => {
            let skills = store.list()?;
            if skills.is_empty() {
                println!("No skills installed. Run `sophtmaxdive skill install-examples` or `sophtmaxdive train record <name>`.");
            } else {
                for s in skills {
                    println!("  {:22} ({:2} steps) - {}", s.name, s.steps.len(), s.description);
                }
            }
        }
        SkillCmd::Show { name } => {
            let skill = store.load(&name)?;
            println!("{}", serde_json::to_string_pretty(&skill)?);
        }
        SkillCmd::Delete { name } => {
            if store.delete(&name)? {
                println!("Deleted skill '{}'", name);
            } else {
                println!("Skill '{}' not found", name);
            }
        }
        SkillCmd::InstallExamples => {
            let names = dive_core::examples::install_default_skills()?;
            println!("Installed {} default skills: {}", names.len(), names.join(", "));
        }
        SkillCmd::Run {
            name,
            dry_run,
            allow_risky,
            vars,
            json: json_out,
        } => {
            let skill = store.load(&name)?;
            let mut var_map = BTreeMap::new();
            for pair in vars {
                let (k, v) = pair
                    .split_once('=')
                    .ok_or_else(|| anyhow!("invalid --var '{}', expected KEY=VALUE", pair))?;
                var_map.insert(k.to_string(), v.to_string());
            }
            let backend = default_backend();
            let report = execute_skill(
                backend.as_ref(),
                &skill,
                &RunOptions {
                    dry_run,
                    allow_risky,
                    vars: var_map,
                },
            )
            .await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Skill '{}' finished: ok={} | total={} ms",
                    report.skill_name, report.ok, report.total_elapsed_ms
                );
                for st in &report.steps {
                    println!(
                        "  [{}] {:13} {:6} ms | {} — {}",
                        if st.ok { "OK" } else { "FAIL" },
                        st.tier,
                        st.elapsed_ms,
                        st.title,
                        st.detail.as_deref().unwrap_or("")
                    );
                }
                if let Some(err) = &report.error {
                    eprintln!("Error: {}", err);
                }
            }
            if !report.ok {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

async fn cmd_train(action: TrainCmd) -> Result<()> {
    match action {
        TrainCmd::Record {
            name,
            description,
            max_seconds,
        } => {
            println!("Recording skill '{}' for up to {}s...", name, max_seconds);
            println!("Perform your clicks step-by-step. Press ESC when done.");
            let backend = default_backend();
            let trace = record_interactive_clicks(backend.as_ref(), &name, &description, max_seconds).await?;
            let (skill, path) = compile_trace_to_skill(&trace)?;
            println!(
                "Compiled skill '{}' ({} steps) -> {}",
                skill.name,
                skill.steps.len(),
                path.display()
            );
        }
        TrainCmd::Start { name, description } => {
            let trace = TrainingTrace::new(name, description);
            trace.save_active()?;
            println!("Started training session '{}'", trace.skill_name);
        }
        TrainCmd::Finish => {
            let trace = TrainingTrace::load_active()?;
            let (skill, path) = compile_trace_to_skill(&trace)?;
            TrainingTrace::clear_active();
            println!(
                "Compiled skill '{}' ({} steps) -> {}",
                skill.name,
                skill.steps.len(),
                path.display()
            );
        }
    }
    Ok(())
}

fn cmd_memory(action: MemoryCmd) -> Result<()> {
    let mut mem = WorkingMemory::load_default();
    match action {
        MemoryCmd::List => println!("{}", serde_json::to_string_pretty(&mem.values)?),
        MemoryCmd::Get { key } => println!("{}", mem.get(&key).unwrap_or("")),
        MemoryCmd::Set { key, value } => {
            mem.set(key, value);
            mem.save_default()?;
            println!("Saved.");
        }
        MemoryCmd::Clear => {
            mem.clear();
            mem.save_default()?;
            println!("Cleared.");
        }
    }
    Ok(())
}

fn cmd_connect(target: &str) -> Result<()> {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "sophtmaxdive".to_string());
    let exe_escaped = exe.replace('\\', "\\\\");

    let show_all = target.eq_ignore_ascii_case("all");
    if show_all || target.eq_ignore_ascii_case("claude") {
        println!("=== Claude Code (.mcp.json) ===");
        println!(
            "{{\n  \"mcpServers\": {{\n    \"sophtmaxdive\": {{\n      \"command\": \"{}\",\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}\n",
            exe_escaped
        );
    }
    if show_all || target.eq_ignore_ascii_case("codex") {
        println!("=== Codex CLI ===");
        println!("codex mcp add sophtmaxdive -- \"{}\" mcp\n", exe);
    }
    if show_all || target.eq_ignore_ascii_case("antigravity") {
        println!("=== Antigravity MCP Config ===");
        println!(
            "{{\n  \"mcpServers\": {{\n    \"sophtmaxdive\": {{\n      \"command\": \"{}\",\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}\n",
            exe_escaped
        );
    }
    if show_all || target.eq_ignore_ascii_case("hermes") {
        println!("=== Hermes Agent (~/.hermes/config.yaml) ===");
        println!(
            "mcp_servers:\n  sophtmaxdive:\n    command: \"{}\"\n    args:\n      - \"mcp\"\n",
            exe_escaped
        );
    }
    Ok(())
}

/// Built-in 3-Tier Skill showcasing SophtmaxDive's speed & persistent cross-app memory:
/// 1) Open Dawn in Microsoft Edge (Tier 1)
/// 2) Fetch Dawn front-page text directly into working memory `dawn_raw` (Tier 1 HTTP, ~300 ms)
/// 3) Summarize top 3 stories with a single text-only LLM call into `dawn_summary` (Tier 3, ~800 ms)
/// 4) Copy `{{dawn_summary}}` to clipboard (Tier 1, <2 ms)
/// 5) Launch Microsoft Word directly into a blank document (`winword /t`) and paste (Tier 1)
fn build_dawn_to_word_skill() -> Skill {
    let mut skill = Skill::new(
        "dawn-to-word",
        "Open Dawn Newspaper in Edge, summarize the top 3 news stories, and write them into a new Microsoft Word document.",
        vec![
            SkillStep {
                id: "s1".to_string(),
                title: "Open Dawn Newspaper in Microsoft Edge".to_string(),
                action: StepAction::LaunchApp {
                    command: "msedge".to_string(),
                    args: vec!["https://www.dawn.com".to_string()],
                },
                wait_after: None,
                save_to: None,
                optional: true,
            },
            SkillStep {
                id: "s2".to_string(),
                title: "Fetch Dawn front-page stories into working memory".to_string(),
                action: StepAction::FetchPageText {
                    url: "https://www.dawn.com".to_string(),
                    max_chars: 7000,
                },
                wait_after: None,
                save_to: Some("dawn_raw".to_string()),
                optional: false,
            },
            SkillStep {
                id: "s3".to_string(),
                title: "Summarize top 3 Dawn news stories (text-only LLM)".to_string(),
                action: StepAction::LlmTransform {
                    system: Some("You are a concise news editor. Return plain text only (no markdown symbols).".to_string()),
                    prompt: "From this Dawn Newspaper front-page text, pick the top 3 distinct news stories and write a clean numbered summary (Title + 2 sentences each):\n\n{{dawn_raw}}".to_string(),
                    model: None,
                },
                wait_after: None,
                save_to: Some("dawn_summary".to_string()),
                optional: false,
            },
            SkillStep {
                id: "s4".to_string(),
                title: "Copy summary to clipboard".to_string(),
                action: StepAction::SetClipboard {
                    text: "Dawn Newspaper - Top 3 News Summary\n\n{{dawn_summary}}\n".to_string(),
                },
                wait_after: None,
                save_to: None,
                optional: false,
            },
            SkillStep {
                id: "s5".to_string(),
                title: "Launch Microsoft Word directly with a new blank document".to_string(),
                action: StepAction::LaunchApp {
                    command: "winword".to_string(),
                    args: vec!["/q".to_string(), "/n".to_string()],
                },
                wait_after: Some(WaitCondition {
                    window_title_contains: Some("Word".to_string()),
                    element_name: None,
                    timeout_ms: 10000,
                    settle_ms: 900,
                }),
                save_to: None,
                optional: false,
            },
            SkillStep {
                id: "s6".to_string(),
                title: "Open blank document if Word start screen appeared".to_string(),
                action: StepAction::PressKey {
                    chord: "return".to_string(),
                },
                wait_after: Some(WaitCondition {
                    window_title_contains: Some("Document".to_string()),
                    element_name: None,
                    timeout_ms: 3000,
                    settle_ms: 400,
                }),
                save_to: None,
                optional: true,
            },
            SkillStep {
                id: "s7".to_string(),
                title: "Paste summary into Microsoft Word".to_string(),
                action: StepAction::PasteClipboard,
                wait_after: None,
                save_to: None,
                optional: false,
            },
        ],
    );
    skill.tags = vec!["news".to_string(), "word".to_string(), "edge".to_string()];
    skill
}
