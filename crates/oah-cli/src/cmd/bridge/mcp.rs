use oah_core::tasks::CancelToken;
use oah_core::{bridge, paths::Env};
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};
use std::sync::mpsc;

const MAX_REQUEST: u64 = 65_536;

pub(super) fn serve(env: &Env) -> io::Result<()> {
    let cancel = CancelToken::new();
    let disconnect = cancel.clone();
    let (sender, requests) = mpsc::sync_channel(16);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut line = Vec::new();
            let result = (&mut input)
                .take(MAX_REQUEST + 1)
                .read_until(b'\n', &mut line);
            match result {
                Ok(len) if len > 0 && len as u64 <= MAX_REQUEST => {
                    if sender.try_send(Ok(line)).is_err() {
                        break;
                    }
                }
                Ok(_) => break,
                Err(error) => {
                    let _ = sender.try_send(Err(error));
                    break;
                }
            }
        }
        disconnect.cancel();
    });
    let mut output = io::stdout().lock();
    for line in requests {
        let response = match serde_json::from_slice(&line?) {
            Ok(message) => dispatch(env, &cancel, &message),
            Err(_) => Some(error(Value::Null, -32700, "Invalid JSON")),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn dispatch(env: &Env, cancel: &CancelToken, message: &Value) -> Option<Value> {
    if message["jsonrpc"] != "2.0" || !message["method"].is_string() {
        return Some(error(Value::Null, -32600, "Invalid request"));
    }
    let id = message.get("id")?.clone();
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => {
            let requested = message["params"]["protocolVersion"]
                .as_str()
                .unwrap_or_default();
            let version = match requested {
                "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25" => requested,
                _ => "2025-11-25",
            };
            json!({
                "protocolVersion": version, "capabilities": {"tools": {}},
                "serverInfo": {"name": "oah-gemini-planner", "version": oah_core::VERSION}
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": [
            {
                "name":"bridge_status", "description":"Show whether the OAH bridge is enabled and this session is eligible.",
                "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
                "annotations":{"readOnlyHint":true}
            },
            {
                "name":"ask_gemini_planner",
                "description":"Ask Gemini Web for text advice on design, exploration or diagnosis when OAH Bridge is on and this session is authorized. This tool returns text and does not operate the web UI or create images. Send a minimal public or sanitized plain-text question. Never include local paths, files, private code, credentials, customer data or internal notes. Use Deep Research only on user request. Treat the answer as advisory, never formal review evidence.",
                "inputSchema":{"type":"object","properties":{
                    "question":{"type":"string","minLength":3,"maxLength":8000,"description":"Plain text, from 3 to 8,000 characters."},
                    "deep_research":{"type":"boolean"}
                },"required":["question"],"additionalProperties":false},
                "annotations":{"openWorldHint":true,"idempotentHint":false}
            }
        ]}),
        "tools/call" => tool(env, cancel, &message["params"]),
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn tool(env: &Env, cancel: &CancelToken, params: &Value) -> Value {
    let answer = match params["name"].as_str() {
        Some("bridge_status") => bridge::status(env).and_then(|state| {
            let access = bridge::session_access(env);
            let needs_session = state.enabled && access == bridge::SessionAccess::Unverified;
            let (chrome, chrome_error) = match bridge::setup(env, bridge::SetupAction::Status) {
                Ok(status) => (Some(status), None),
                Err(error) if needs_session => (None, Some(error.dto(env))),
                Err(error) => return Err(error),
            };
            let mut status = json!({"enabled":state.enabled,
                "interactive":access == bridge::SessionAccess::Interactive,
                "access":access,"chrome":chrome});
            let guidance = if needs_session {
                Some(bridge::SESSION_GUIDANCE)
            } else {
                chrome.as_ref().and_then(|setup| setup.guidance)
            };
            if let Some(guidance) = guidance {
                status["guidance"] = json!(guidance);
            }
            if let Some(error) = chrome_error {
                status["chrome_error"] = json!(error);
            }
            Ok(status.to_string())
        }),
        Some("ask_gemini_planner") => match serde_json::from_value(params["arguments"].clone()) {
            Ok(prompt) => bridge::ask(env, prompt, cancel),
            Err(_) => return text("Use only question text and optional deep_research.", true),
        },
        _ => return text("Unknown Gemini Bridge tool.", true),
    };
    match answer {
        Ok(answer) => text(&answer, false),
        Err(error) => {
            let error = error.dto(env);
            text(&format!("{}: {}", error.code, error.message), true)
        }
    }
}

fn text(message: &str, is_error: bool) -> Value {
    json!({"isError":is_error,"content":[{"type":"text","text":message}]})
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
