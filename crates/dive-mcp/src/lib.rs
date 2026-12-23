use anyhow::Result;
use dive_core::memory::WorkingMemory;
use dive_core::skill::{Skill, SkillStore, StepAction};
use dive_os::runner::{execute_skill, RunOptions};
use dive_os::{default_backend, observe_desktop};
use dive_trainer::{compile_trace_to_skill, TrainingTrace};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tokio::io::{self, AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
}

/// Runs the SophtmaxDive MCP server over stdio (compatible with Antigravity, Claude Code, Codex, Cursor).
pub async fn serve_stdio() -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut reader = BufReader::new(stdin).lines();

    while let Some(line) = reader.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(err) => {
                let resp = JsonRpcResponse {
                    jsonrpc: "2.0",
                    id: Value::Null,
                    result: None,
                    error: Some(JsonRpcError {
                        code: -32700,
                        message: format!("Parse error: {}", err),
                    }),
                };
                let out = serde_json::to_string(&resp)? + "\n";
                stdout.write_all(out.as_bytes()).await?;
                stdout.flush().await?;
                continue;
            }
        };

        // Notifications have no id and expect no response.
        let Some(id) = req.id else {
            continue;
        };

        let resp = match handle_request(&req.method, &req.params).await {
            Ok(result) => JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(result),
                error: None,
            },
            Err(err) => JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32000,
                    message: err.to_string(),
                }),
            },
        };

        let out = serde_json::to_string(&resp)? + "\n";
        stdout.write_all(out.as_bytes()).await?;
        stdout.flush().await?;
    }

    Ok(())
}

async fn handle_request(method: &str, params: &Value) -> Result<Value> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {
                "tools": {}
            },
            "serverInfo": {
                "name": "sophtmaxdive",
                "version": dive_core::VERSION
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            call_tool(name, args).await
        }
        other => anyhow::bail!("Method not found: {}", other),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "dive_observe",
            "description": "Observe the live desktop at sub-100ms latency: returns foreground window, cursor, OS Accessibility (UIA) elements, and optional JPEG screenshot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_screenshot": { "type": "boolean", "default": false },
                    "max_elements": { "type": "integer", "default": 60 }
                }
            }
        },
        {
            "name": "dive_act",
            "description": "Execute a single low-latency desktop action (launch_app, focus_window, click, type_text, press_key, scroll, read_window_text, fetch_page_text, set_clipboard, paste_clipboard, get_clipboard, wait, llm_transform).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "object", "description": "StepAction object with 'type' field." },
                    "save_to": { "type": "string", "description": "Optional working-memory key to save the action output." },
                    "dry_run": { "type": "boolean", "default": false }
                },
                "required": ["action"]
            }
        },
        {
            "name": "dive_list_skills",
            "description": "List all trained SophtmaxDive Skills available for instant replay.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "dive_run_skill",
            "description": "Execute a trained SophtmaxDive Skill using the 3-tier engine (Native OS/UIA -> Visual/Coords -> Targeted LLM).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "vars": { "type": "object", "additionalProperties": { "type": "string" } },
                    "dry_run": { "type": "boolean", "default": false },
                    "allow_risky": { "type": "boolean", "default": false }
                },
                "required": ["name"]
            }
        },
        {
            "name": "dive_save_skill",
            "description": "Save a structured SophtmaxDive Skill JSON definition for ultra-fast future replay.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "skill": { "type": "object" }
                },
                "required": ["skill"]
            }
        },
        {
            "name": "dive_train_start",
            "description": "Start a step-by-step guided training session to teach SophtmaxDive a new reusable Skill.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "description": { "type": "string" }
                },
                "required": ["name", "description"]
            }
        },
        {
            "name": "dive_train_record_step",
            "description": "Record a step into the active training session (and optionally execute it live).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "object" },
                    "note": { "type": "string" },
                    "save_to": { "type": "string" },
                    "execute_now": { "type": "boolean", "default": true }
                },
                "required": ["action"]
            }
        },
        {
            "name": "dive_train_finish",
            "description": "Compile the active training session into a reusable Skill and save it.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "dive_memory",
            "description": "Read or write SophtmaxDive's persistent cross-app working memory (solves forgetting when switching windows).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": { "type": "string", "enum": ["list", "get", "set", "clear"] },
                    "key": { "type": "string" },
                    "value": { "type": "string" }
                },
                "required": ["op"]
            }
        }
    ])
}

async fn call_tool(name: &str, args: Value) -> Result<Value> {
    let backend = default_backend();
    match name {
        "dive_observe" => {
            let include_screenshot = args
                .get("include_screenshot")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let max_elements = args
                .get("max_elements")
                .and_then(Value::as_u64)
                .unwrap_or(60) as usize;
            let mut obs = observe_desktop(backend.as_ref(), include_screenshot, max_elements)?;
            let img = obs.screenshot_base64.take();
            let mut content = vec![json!({
                "type": "text",
                "text": serde_json::to_string_pretty(&obs)?
            })];
            if let Some(b64) = img {
                content.push(json!({
                    "type": "image",
                    "data": b64,
                    "mimeType": "image/jpeg"
                }));
            }
            Ok(json!({ "content": content }))
        }
        "dive_act" => {
            let action: StepAction = serde_json::from_value(
                args.get("action").cloned().unwrap_or_else(|| json!({})),
            )?;
            let save_to = args.get("save_to").and_then(Value::as_str).map(str::to_string);
            let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
            let step = dive_core::skill::SkillStep {
                id: "s1".to_string(),
                title: "Direct MCP action".to_string(),
                action,
                wait_after: None,
                save_to,
                optional: false,
            };
            let skill = Skill::new("mcp-single-action", "Single MCP action", vec![step]);
            let report = execute_skill(
                backend.as_ref(),
                &skill,
                &RunOptions {
                    dry_run,
                    allow_risky: false,
                    vars: BTreeMap::new(),
                },
            )
            .await?;
            Ok(text_result(&serde_json::to_string_pretty(&report)?))
        }
        "dive_list_skills" => {
            let store = SkillStore::open_default()?;
            let skills = store.list()?;
            let summary: Vec<Value> = skills
                .iter()
                .map(|s| {
                    json!({
                        "name": s.name,
                        "description": s.description,
                        "steps": s.steps.len(),
                        "tags": s.tags
                    })
                })
                .collect();
            Ok(text_result(&serde_json::to_string_pretty(&summary)?))
        }
        "dive_run_skill" => {
            let skill_name = args
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("missing 'name'"))?;
            let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
            let allow_risky = args
                .get("allow_risky")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut vars = BTreeMap::new();
            if let Some(obj) = args.get("vars").and_then(Value::as_object) {
                for (k, v) in obj {
                    if let Some(s) = v.as_str() {
                        vars.insert(k.clone(), s.to_string());
                    }
                }
            }
            let store = SkillStore::open_default()?;
            let skill = store.load(skill_name)?;
            let report = execute_skill(
                backend.as_ref(),
                &skill,
                &RunOptions {
                    dry_run,
                    allow_risky,
                    vars,
                },
            )
            .await?;
            Ok(text_result(&serde_json::to_string_pretty(&report)?))
        }
        "dive_save_skill" => {
            let skill: Skill = serde_json::from_value(
                args.get("skill").cloned().unwrap_or_else(|| json!({})),
            )?;
            let store = SkillStore::open_default()?;
            let path = store.save(&skill)?;
            Ok(text_result(&format!(
                "Saved skill '{}' ({} steps) to {}",
                skill.name,
                skill.steps.len(),
                path.display()
            )))
        }
        "dive_train_start" => {
            let name = args
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow::anyhow!("missing 'name'"))?;
            let description = args
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let trace = TrainingTrace::new(name, description);
            trace.save_active()?;
            Ok(text_result(&format!(
                "Started training session '{}' (id={}). Call dive_train_record_step for each step, then dive_train_finish.",
                trace.skill_name, trace.session_id
            )))
        }
        "dive_train_record_step" => {
            let mut trace = TrainingTrace::load_active()?;
            let action: StepAction = serde_json::from_value(
                args.get("action").cloned().unwrap_or_else(|| json!({})),
            )?;
            let note = args.get("note").and_then(Value::as_str).map(str::to_string);
            let save_to = args.get("save_to").and_then(Value::as_str).map(str::to_string);
            let execute_now = args
                .get("execute_now")
                .and_then(Value::as_bool)
                .unwrap_or(true);

            let fg = backend.foreground_window().ok().flatten();
            let win_title = fg.as_ref().map(|w| w.title.clone()).unwrap_or_default();
            let proc_name = fg.as_ref().map(|w| w.process_name.clone()).unwrap_or_default();

            if execute_now {
                let step = dive_core::skill::SkillStep {
                    id: format!("train-{}", trace.events.len() + 1),
                    title: note.clone().unwrap_or_else(|| "Recorded step".to_string()),
                    action: action.clone(),
                    wait_after: None,
                    save_to: save_to.clone(),
                    optional: false,
                };
                let temp = Skill::new("train-step", "Train step", vec![step]);
                let _ = execute_skill(backend.as_ref(), &temp, &RunOptions::default()).await?;
            }

            trace.push_event(win_title, proc_name, action, note, save_to);
            trace.save_active()?;
            Ok(text_result(&format!(
                "Recorded step #{} in training session '{}'.",
                trace.events.len(),
                trace.skill_name
            )))
        }
        "dive_train_finish" => {
            let trace = TrainingTrace::load_active()?;
            let _ = trace.save_trace();
            let (skill, path) = compile_trace_to_skill(&trace)?;
            TrainingTrace::clear_active();
            Ok(text_result(&format!(
                "Compiled skill '{}' ({} steps) to {}",
                skill.name,
                skill.steps.len(),
                path.display()
            )))
        }
        "dive_memory" => {
            let op = args.get("op").and_then(Value::as_str).unwrap_or("list");
            let mut mem = WorkingMemory::load_default();
            match op {
                "list" => Ok(text_result(&serde_json::to_string_pretty(&mem.values)?)),
                "get" => {
                    let key = args.get("key").and_then(Value::as_str).unwrap_or("");
                    Ok(text_result(mem.get(key).unwrap_or("")))
                }
                "set" => {
                    let key = args
                        .get("key")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow::anyhow!("missing 'key'"))?;
                    let value = args
                        .get("value")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow::anyhow!("missing 'value'"))?;
                    mem.set(key, value);
                    mem.save_default()?;
                    Ok(text_result(&format!("Set memory['{}'] ({} chars)", key, value.len())))
                }
                "clear" => {
                    mem.clear();
                    mem.save_default()?;
                    Ok(text_result("Cleared working memory."))
                }
                other => anyhow::bail!("Unknown memory op: {}", other),
            }
        }
        other => anyhow::bail!("Unknown tool: {}", other),
    }
}

fn text_result(text: &str) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ]
    })
}
