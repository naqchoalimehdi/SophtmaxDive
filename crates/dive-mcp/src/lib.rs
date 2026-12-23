use anyhow::Result;
use dive_core::memory::WorkingMemory;
use dive_core::skill::{Skill, SkillRunReport, SkillStore, StepAction};
use dive_os::runner::{execute_skill, RunOptions};
use dive_os::{default_backend, observe_desktop, OsBackend, WindowInfo};
use dive_trainer::{compile_trace_to_skill, TrainingTrace};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;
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

        let known = matches!(req.method.as_str(), "initialize" | "ping" | "tools/list" | "tools/call");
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
                    code: if known { -32000 } else { -32601 },
                    message: format!("{:#}", err),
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
            // Tool failures go back as results with `isError`, so the agent can read and react to them.
            Ok(call_tool(name, args).await.unwrap_or_else(|err| {
                let mut result = text_result(&format!("Error: {:#}", err));
                result["isError"] = json!(true);
                result
            }))
        }
        other => anyhow::bail!("Method not found: {}", other),
    }
}

/// Spells out every action, so agents don't have to guess field names.
fn action_schema() -> Value {
    json!({
        "type": "object",
        "description": concat!(
            "One of: ",
            r#"{"type":"launch_app","command":"msedge","args":["https://example.com"]}; "#,
            r#"{"type":"focus_window","title_contains":"Word"}; "#,
            r#"{"type":"close_window","title_contains":"Wizard"}; "#,
            r#"{"type":"click","target":{"name":"Save","control_type":"Button","automation_id":"...","window_title_contains":"...","x":10,"y":20},"button":"left|right|middle","double_click":false} (all target fields optional); "#,
            r#"{"type":"type_text","text":"..."}; "#,
            r#"{"type":"press_key","chord":"ctrl+v"}; "#,
            r#"{"type":"scroll","delta_y":-360,"x":10,"y":20} (negative scrolls down, 120 per notch); "#,
            r#"{"type":"read_window_text","window_title_contains":"...","max_chars":6000}; "#,
            r#"{"type":"fetch_page_text","url":"https://...","max_chars":6000} (links appear as: text [address]); "#,
            r#"{"type":"set_clipboard","text":"..."}; {"type":"get_clipboard"}; {"type":"paste_clipboard"}; "#,
            r#"{"type":"wait","ms":500}; "#,
            r#"{"type":"llm_transform","prompt":"...","system":"..."}"#
        ),
        "properties": {
            "type": {
                "type": "string",
                "enum": [
                    "launch_app", "focus_window", "close_window", "click", "type_text", "press_key",
                    "scroll", "read_window_text", "fetch_page_text", "set_clipboard", "get_clipboard",
                    "paste_clipboard", "wait", "llm_transform"
                ]
            }
        },
        "required": ["type"]
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "dive_observe",
            "description": "Observe the live desktop at sub-100ms latency: returns foreground window, cursor, OS Accessibility (UIA) elements, and optional JPEG screenshot. Click coordinates are physical display pixels; the screenshot may be downscaled, so multiply its coordinates by display.width / screenshot_size[0].",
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
            "description": "Execute a single low-latency desktop action. Text fields accept {{var}} placeholders from working memory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": action_schema(),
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
                    "action": action_schema(),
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
                id: "result".to_string(),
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
                    return_unsaved_outputs: true,
                },
            )
            .await?;
            report_result(&report)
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
                    // Accept numbers and booleans too instead of silently dropping them.
                    vars.insert(k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_string));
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
                    ..Default::default()
                },
            )
            .await?;
            report_result(&report)
        }
        "dive_save_skill" => {
            let skill: Skill = serde_json::from_value(
                args.get("skill").cloned().unwrap_or_else(|| json!({})),
            )?;
            if skill.steps.is_empty() {
                anyhow::bail!("skill '{}' has no steps", skill.name);
            }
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
                let report = execute_skill(backend.as_ref(), &temp, &RunOptions::default()).await?;
                if !report.ok {
                    anyhow::bail!(
                        "step failed and was not recorded: {}",
                        report.error.as_deref().unwrap_or("unknown error")
                    );
                }
            }

            // For a launch, record the window it opened (the compiled skill waits for it),
            // not the one that was active beforehand.
            let window = if matches!(action, StepAction::LaunchApp { .. }) {
                if execute_now {
                    wait_for_new_foreground(backend.as_ref(), fg.map(|w| w.handle)).await
                } else {
                    None
                }
            } else {
                fg
            };
            let (win_title, proc_name) = window.map(|w| (w.title, w.process_name)).unwrap_or_default();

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
            let (skill, path) = compile_trace_to_skill(&trace)?;
            let _ = trace.save_trace();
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

async fn wait_for_new_foreground(backend: &dyn OsBackend, before: Option<isize>) -> Option<WindowInfo> {
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Ok(Some(win)) = backend.foreground_window() {
            if Some(win.handle) != before {
                // Splash screens change title quickly; read it again once it has settled.
                tokio::time::sleep(Duration::from_millis(400)).await;
                return backend.foreground_window().ok().flatten();
            }
        }
    }
    None
}

fn report_result(report: &SkillRunReport) -> Result<Value> {
    let mut result = text_result(&serde_json::to_string_pretty(report)?);
    if !report.ok {
        result["isError"] = json!(true);
    }
    Ok(result)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tool_failures_are_results_not_protocol_errors() {
        let params = json!({ "name": "dive_act", "arguments": { "action": { "type": "nope" } } });
        let res = handle_request("tools/call", &params).await.unwrap();
        assert_eq!(res["isError"], json!(true));
        assert!(handle_request("no/such/method", &json!({})).await.is_err());
    }

    #[test]
    fn every_documented_action_parses() {
        let schema = action_schema();
        let doc = schema["description"].as_str().unwrap();
        let mut parsed = 0;
        for example in doc.split("{\"type\"").skip(1) {
            let text = format!("{{\"type\"{}", example);
            let mut stream = serde_json::Deserializer::from_str(&text).into_iter::<Value>();
            let value = stream.next().unwrap().unwrap();
            serde_json::from_value::<StepAction>(value).unwrap();
            parsed += 1;
        }
        assert_eq!(parsed, schema["properties"]["type"]["enum"].as_array().unwrap().len());
    }
}
