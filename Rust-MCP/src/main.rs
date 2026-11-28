mod config;
mod extraction;
mod inference;
mod metadata;
mod online;
mod workflow;

// Opt-in terminal diagnostics. Never write progress to MCP protocol stdout.
pub(crate) fn progress(message: std::fmt::Arguments<'_>) {
    if std::env::var_os("RENAME_MCP_PROGRESS").is_some_and(|v| v == "1") {
        let _ = writeln!(std::io::stderr().lock(), "{message}");
    }
}

use serde_json::{Value, json};
use std::{
    io::{self, BufRead, IsTerminal, Write},
    path::PathBuf,
};

pub(crate) fn progress_color() -> bool {
    std::env::var_os("NO_COLOR").is_none() && std::io::stderr().is_terminal()
}

fn tools() -> Value {
    json!([
        {"name":"get_config","description":"Read effective session configuration. API key is redacted.","inputSchema":{"type":"object","additionalProperties":false}},
        {"name":"set_config","description":"Atomically override settings for this server session. Does not edit files.","inputSchema":{"type":"object","properties":{"settings":{"type":"object","description":"Configuration keys from get_config, with matching JSON types"}},"required":["settings"],"additionalProperties":false}},
        {"name":"reset_config","description":"Reload local configuration and discard session overrides.","inputSchema":{"type":"object","additionalProperties":false}},
        {"name":"list_books","description":"Read-only recursive inventory of supported publications; skips archive and failure directories.","inputSchema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}},
        {"name":"rename_books","description":"Run bibliographic extraction, validation, online recovery and rename. Defaults to read-only preview; set apply=true only with user approval. Processes a directory recursively.","inputSchema":{"type":"object","properties":{"path":{"type":"string"},"apply":{"type":"boolean","default":false},"overrides":{"type":"object"}},"required":["path"],"additionalProperties":false}}
    ])
}

fn call(
    root: &std::path::Path,
    settings: &mut config::Settings,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    if !args.is_object() {
        return Err("arguments must be an object".into());
    }
    let path = || {
        args.get("path")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .ok_or_else(|| "path is required".to_string())
    };
    match name {
        "get_config" => Ok(config::redacted(settings)),
        "set_config" => {
            *settings = config::merge(settings, &args["settings"])?;
            Ok(config::redacted(settings))
        }
        "reset_config" => {
            *settings = config::load(root)?;
            Ok(config::redacted(settings))
        }
        "list_books" => Ok(json!({"files":workflow::inventory(&path()?)?})),
        "rename_books" => {
            let effective = if let Some(patch) = args.get("overrides") {
                config::merge(settings, patch)?
            } else {
                settings.clone()
            };
            let apply = match args.get("apply") {
                None => false,
                Some(v) => v.as_bool().ok_or("apply must be boolean")?,
            };
            workflow::run(root, &path()?, &effective, apply)
        }
        _ => Err(format!("unknown tool: {name}")),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = if let Some(path) = std::env::var_os("RENAME_MCP_HOME") {
        PathBuf::from(path)
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }
    .canonicalize()?;
    let mut settings = config::load(&root)?;
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => {
                writeln!(
                    out,
                    "{}",
                    json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}})
                )?;
                out.flush()?;
                continue;
            }
        };
        let Some(id) = req.get("id") else {
            continue;
        };
        let method = req["method"].as_str().unwrap_or("");
        let params = &req["params"];
        let result = match method {
            "initialize" => Ok(
                json!({"protocolVersion":params["protocolVersion"].as_str().filter(|v| ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"].contains(v)).unwrap_or("2025-03-26"),"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"rename-ebooks-mcp","version":env!("CARGO_PKG_VERSION")}}),
            ),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools":tools()})),
            "tools/call" => {
                let empty = json!({});
                let result = call(
                    &root,
                    &mut settings,
                    params["name"].as_str().unwrap_or(""),
                    params.get("arguments").unwrap_or(&empty),
                );
                Ok(match result {
                    Ok(v) => {
                        json!({"content":[{"type":"text","text":serde_json::to_string_pretty(&v)?}],"isError":false})
                    }
                    Err(e) => json!({"content":[{"type":"text","text":e}],"isError":true}),
                })
            }
            _ => Err(json!({"code":-32601,"message":"Method not found"})),
        };
        let response = match result {
            Ok(v) => json!({"jsonrpc":"2.0","id":id,"result":v}),
            Err(e) => json!({"jsonrpc":"2.0","id":id,"error":e}),
        };
        writeln!(out, "{response}")?;
        out.flush()?;
    }
    Ok(())
}
