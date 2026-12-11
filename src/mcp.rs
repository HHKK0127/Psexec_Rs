//! MCP サーバ（JSON-RPC 2.0 over stdio）。
//!
//! 設計方針: 自分の CLI を子プロセスとして呼ぶ。ライブラリは直接叩かない。
//! stdout には JSON-RPC 以外を一切書かない（診断は stderr）。

use std::io::{BufRead, Write};

use serde_json::{json, Value};

/// `psexec_rs mcp [--allow-host <glob>...]`。
pub fn main(args: &[String]) -> i32 {
    let allow = parse_allow_hosts(args);
    eprintln!("[mcp] ready");

    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(resp) = handle(&line, &allow) {
            let _ = writeln!(out, "{}", resp);
            let _ = out.flush();
        }
    }
    0
}

/// `--allow-host <glob>` を集める。未指定なら None（全許可）。
fn parse_allow_hosts(args: &[String]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--allow-host" {
            if let Some(v) = it.next() {
                out.push(v.clone());
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn handle(line: &str, _allow: &Option<Vec<String>>) -> Option<Value> {
    let v: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(_) => {
            return Some(json!({
                "jsonrpc": "2.0", "id": null,
                "error": {"code": -32700, "message": "Parse error"}
            }))
        }
    };
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
    match method {
        "initialize" => {
            let pv = v
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .cloned()
                .unwrap_or_else(|| json!("2024-11-05"));
            Some(ok(
                id,
                json!({
                    "protocolVersion": pv,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "psexec_rs", "version": env!("CARGO_PKG_VERSION")}
                }),
            ))
        }
        // 通知（id 無し）なので応答しない
        "notifications/initialized" => None,
        "ping" => Some(ok(id, json!({}))),
        "tools/list" => Some(ok(id, json!({"tools": tool_defs()}))),
        _ => Some(err(id, -32601, "Method not found")),
    }
}

fn ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn err(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_defs() -> Value {
    json!([
        {
            "name": "psexec_run",
            "description": "Run a command on a remote Windows host over SMB (PsExec-compatible).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": {"type": "string", "description": "Target: host, a,b, or *"},
                    "command": {"type": "string"},
                    "args": {"type": "array", "items": {"type": "string"}},
                    "system": {"type": "boolean"},
                    "interactive": {"type": ["boolean", "number"]},
                    "detached": {"type": "boolean"},
                    "timeout_sec": {"type": "number", "description": "default 300, max 3600"},
                    "working_dir": {"type": "string"},
                    "copy": {
                        "type": "object",
                        "properties": {
                            "path": {"type": "string"},
                            "force": {"type": "boolean"},
                            "if_newer": {"type": "boolean"}
                        },
                        "required": ["path"]
                    },
                    "affinity": {"type": "string"},
                    "priority": {"type": "string", "enum": ["low", "belownormal", "abovenormal", "high", "realtime"]},
                    "no_profile": {"type": "boolean"},
                    "env": {"type": "object", "additionalProperties": {"type": "string"}},
                    "connect_timeout_sec": {"type": "number"},
                    "profile": {"type": "string"},
                    "user": {"type": "string"},
                    "password": {"type": "string"}
                },
                "required": ["host", "command"]
            }
        },
        {
            "name": "psexec_list_hosts",
            "description": "List computers in the domain (like \\\\*). Does not run anything.",
            "inputSchema": {"type": "object", "properties": {}}
        }
    ])
}
