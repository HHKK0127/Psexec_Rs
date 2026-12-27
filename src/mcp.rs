//! MCP サーバ（JSON-RPC 2.0 over stdio）。
//!
//! 設計方針: 自分の CLI を子プロセスとして呼ぶ。ライブラリは直接叩かない。
//! stdout には JSON-RPC 以外を一切書かない（診断は stderr）。

use std::io::{BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::error::ELEVATION_MSG;

/// 1 リクエスト行（JSON-RPC メッセージ）の最大バイト数。
const MAX_REQUEST_LINE: usize = 4 * 1024 * 1024;

/// 非昇格時のメッセージ（stderr と tools/call の両方で使う）は `error::ELEVATION_MSG` と共通。
const BASE_INSTRUCTIONS: &str = "資格情報は `cred set <name>` で登録し、ツール引数の `profile` で参照します（`user` も指定）。パスワードを引数に直接書かないでください。";

/// 1 リクエストの処理に必要な文脈。
struct Ctx {
    allow: Option<Vec<String>>,
    elevated: bool,
    /// stdin が閉じられた（クライアント切断）。実行中の子を止めるために見る。
    eof: Arc<AtomicBool>,
    /// Code Mode（`execute`）の実行上限。`--mcp-*` で上書きする。
    limits: crate::jsengine::Limits,
    /// stderr の診断描画（`--color` / `--ascii` / `--width` / `--context-lines` /
    /// `--render-errors`）。
    render: crate::diag::RenderConfig,
    /// `--no-progress`（runAll の進捗バーを出さない）。
    no_progress: bool,
    /// `--encoding`（MCP の子出力復号の既定）。JS の `opts.encoding` が優先。
    default_encoding: crate::encoding::EncMode,
}

/// stdin リーダーからメインループへ渡すイベント。
enum StdinEvent {
    Line(String),
    TooLarge,
}

/// 上限付きで 1 行読む。上限を超えた行は改行まで読み捨てて `TooLarge` を返す。
fn next_stdin_event<R: BufRead>(
    reader: &mut R,
    limit: usize,
) -> std::io::Result<Option<StdinEvent>> {
    let mut buf = Vec::new();
    let mut too_large = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() && !too_large {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if too_large || buf.len().saturating_add(take) > limit {
                reader.consume(take);
                return Ok(Some(StdinEvent::TooLarge));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            break;
        }
        let take = available.len();
        if too_large || buf.len().saturating_add(take) > limit {
            too_large = true;
            buf.clear();
        } else {
            buf.extend_from_slice(available);
        }
        reader.consume(take);
    }
    if too_large {
        return Ok(Some(StdinEvent::TooLarge));
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(Some(StdinEvent::Line(
        String::from_utf8_lossy(&buf).into_owned(),
    )))
}

/// `psexec_rs mcp [--allow-host <glob>...]`。
pub fn main(args: &[String]) -> i32 {
    let log_opts = match crate::log::parse_mcp_args(args) {
        Ok(o) => o,
        Err(e) => {
            teprintln!("[mcp] {}", e);
            return 2;
        }
    };
    crate::log::init(&log_opts);

    let limits = match parse_limits(args) {
        Ok(l) => l,
        Err(e) => {
            teprintln!("[mcp] {}", e);
            return 2;
        }
    };
    let default_encoding = match parse_encoding(args) {
        Ok(e) => e,
        Err(e) => {
            teprintln!("[mcp] {}", e);
            return crate::error::EXIT_ARGS;
        }
    };
    let render_opts = match crate::diag::parse_render_options(args) {
        Ok(o) => o,
        Err(e) => {
            teprintln!("[mcp] {}", e);
            return 2;
        }
    };
    let stderr_tty = crate::diag::stderr_is_tty();
    let stderr_width =
        terminal_size::terminal_size_of(std::io::stderr()).map(|(w, _)| w.0 as usize);
    let render = crate::diag::RenderConfig::resolve(&render_opts, stderr_tty, stderr_width);
    crate::terminal::init(crate::terminal::Terminal::resolve(
        render_opts.hyperlink,
        render_opts.console_enc,
        false,
        stderr_tty,
        render.color_enabled,
    ));
    let elevated = crate::win::is_admin();
    let allow = match parse_allow_hosts(args) {
        Ok(a) => a,
        Err(e) => {
            teprintln!("[mcp] {}", e);
            return 2;
        }
    };
    if allow.is_none() {
        // stdout には絶対に出さない（JSON-RPC / --eval の JSON を汚さない）。
        teprintln!("[mcp] --allow-host が未指定です（全ホストを許可します）");
    }
    let no_progress = crate::progress::parse_no_progress(args);

    // `--eval`: stdin はスクリプト専用。JSON-RPC ループには入らない（docs/MCP.md 参照）。
    match parse_eval(args) {
        Ok(Some(spec)) => {
            let ctx = Ctx {
                allow,
                elevated,
                eof: Arc::new(AtomicBool::new(false)),
                limits,
                render,
                no_progress,
                default_encoding,
            };
            return run_eval(&spec, &ctx);
        }
        Ok(None) => {}
        Err(e) => {
            teprintln!("[mcp] {}", e);
            return crate::error::EXIT_ARGS;
        }
    }

    // stdin は読み取りスレッドだけが触る。行はキューへ、EOF はフラグへ。
    // メインループが実行中でも切断を検出できるようにするため。
    let (tx, rx) = mpsc::channel::<StdinEvent>();
    let eof = Arc::new(AtomicBool::new(false));
    {
        let eof = Arc::clone(&eof);
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            let mut reader = stdin.lock();
            while let Ok(Some(event)) = next_stdin_event(&mut reader, MAX_REQUEST_LINE) {
                if tx.send(event).is_err() {
                    break;
                }
            }
            eof.store(true, Ordering::SeqCst);
        });
    }
    let ctx = Ctx {
        allow,
        elevated,
        eof,
        limits,
        render,
        no_progress,
        default_encoding,
    };
    if !ctx.elevated {
        teprintln!("{}", ELEVATION_MSG);
    }
    teprintln!("[mcp] ready");

    let mut out = std::io::stdout();
    while let Ok(event) = rx.recv() {
        let line = match event {
            StdinEvent::Line(line) => line,
            StdinEvent::TooLarge => {
                let resp = json!({
                    "jsonrpc": "2.0", "id": null,
                    "error": {"code": -32600, "message": "Request too large"}
                });
                let _ = writeln!(out, "{}", resp);
                let _ = out.flush();
                teprintln!("[mcp] request line exceeds {} bytes", MAX_REQUEST_LINE);
                continue;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        if let Some((resp, frame)) = handle(&line, &ctx) {
            // 応答を先に書く。stderr が詰まってもクライアントを待たせない。
            // JSON-RPC の応答は常に UTF-8 で書く。`--console-encoding` の対象外にして、
            // UTF-8 前提のクライアントを壊さない（符号化経路に通さない）。
            let _ = writeln!(out, "{}", resp);
            let _ = out.flush();
            if let Some(f) = frame {
                // anstream は color=never のとき OSC 8 も落とすため、枠は自前の符号化経路で書く
                // （色は render_cli_frame が styled/plain を選び、VT は terminal::init が有効化する）。
                let text = format!("\n{}\n\n", f.trim_end_matches('\n'));
                crate::terminal::err_str(&text);
            }
        }
    }
    0
}

/// `--allow-host <glob>` / `--allow-host=<glob>` を集める。未指定なら None（全許可）。
fn parse_allow_hosts(args: &[String]) -> Result<Option<Vec<String>>, String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let value = if let Some(v) = a.strip_prefix("--allow-host=") {
            Some(v.to_string())
        } else if a == "--allow-host" {
            i += 1;
            match args.get(i) {
                Some(v) => Some(v.clone()),
                None => return Err("--allow-host requires a value".into()),
            }
        } else {
            None
        };
        if let Some(v) = value {
            if v.is_empty() {
                return Err("--allow-host requires a non-empty value".into());
            }
            out.push(v);
        }
        i += 1;
    }
    Ok(if out.is_empty() { None } else { Some(out) })
}

/// `--encoding <mode>` / `--encoding=<mode>`（`-encoding` も受理）を読む。
/// 値は `auto|utf8|cp932|sjis|raw`。後から指定されたものが優先。
fn parse_encoding(args: &[String]) -> Result<crate::encoding::EncMode, String> {
    let mut enc = crate::encoding::EncMode::Auto;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (a, None),
        };
        if name == "--encoding" || name == "-encoding" {
            let v = match inline {
                Some(v) => {
                    i += 1;
                    v
                }
                None => {
                    let v = args
                        .get(i + 1)
                        .ok_or_else(|| format!("{} requires a value", name))?
                        .clone();
                    i += 2;
                    v
                }
            };
            enc = crate::encoding::EncMode::parse(&v).ok_or_else(|| {
                format!(
                    "--encoding: unknown value '{}' (auto|utf8|cp932|sjis|raw)",
                    v
                )
            })?;
        } else {
            i += 1;
        }
    }
    Ok(enc)
}

/// `--mcp-*` を読む。型不正は起動失敗にする（`0` は「無制限」の意味で許可）。
fn parse_limits(args: &[String]) -> Result<crate::jsengine::Limits, String> {
    let mut l = crate::jsengine::Limits::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a.starts_with("--mcp-") {
            let v = args
                .get(i + 1)
                .ok_or_else(|| format!("{} requires a value", a))?;
            let n: u64 = v
                .parse()
                .map_err(|_| format!("{}: invalid number: {}", a, v))?;
            match a {
                "--mcp-js-time-limit" => l.js_time_ms = n,
                "--mcp-time-limit" => l.total_time_ms = n,
                "--mcp-mem-limit" => l.memory_bytes = n as usize,
                "--mcp-stack-size" => l.stack_bytes = n as usize,
                "--mcp-max-logs" => l.max_logs = n as usize,
                "--mcp-max-log-bytes" => l.max_log_bytes = n as usize,
                "--mcp-max-logs-total" => l.max_logs_total = n as usize,
                "--mcp-max-body" => l.max_body = n as usize,
                "--mcp-max-code" => l.max_code = n as usize,
                "--mcp-max-response" => l.max_response = n as usize,
                other => return Err(format!("unknown option: {}", other)),
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    Ok(l)
}

fn handle(line: &str, ctx: &Ctx) -> Option<(Value, Option<String>)> {
    // 一部のクライアント（例: PowerShell の Process.StandardInput）は先頭に
    // UTF-8 BOM を付ける。JSON として解析する前に剥がす。
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    let v: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(_) => {
            return Some((
                json!({
                    "jsonrpc": "2.0", "id": null,
                    "error": {"code": -32700, "message": "Parse error"}
                }),
                None,
            ))
        }
    };
    let id = v.get("id").cloned();
    let is_notification = id.is_none();
    let id = id.unwrap_or(Value::Null);
    let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("");
    if is_notification {
        // JSON-RPC 2.0 の通知（id 無し）には応答しない。
        return None;
    }
    match method {
        "initialize" => {
            let pv = v
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .cloned()
                .unwrap_or_else(|| json!("2024-11-05"));
            let instructions = if ctx.elevated {
                BASE_INSTRUCTIONS.to_string()
            } else {
                format!("【昇格が必要】{}\n{}", ELEVATION_MSG, BASE_INSTRUCTIONS)
            };
            Some((
                ok(
                    id,
                    json!({
                        "protocolVersion": pv,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "psexec_rs", "version": env!("CARGO_PKG_VERSION")},
                        "instructions": instructions
                    }),
                ),
                None,
            ))
        }
        // 通知（id 無し）なので応答しない
        "notifications/initialized" => None,
        "ping" => Some((ok(id, json!({})), None)),
        "tools/list" => Some((ok(id, json!({"tools": tool_defs()})), None)),
        "tools/call" => Some(tools_call(id, &v, ctx)),
        _ => Some((err(id, -32601, "Method not found"), None)),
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
                    "password": {"type": "string"},
                    "encoding": {"type": "string", "enum": ["auto", "utf8", "cp932", "sjis", "raw"]},
                    "dry_run": {"type": "boolean", "description": "Resolve and print the plan without connecting"},
                    "parallel": {"type": "number", "description": "Run up to N hosts concurrently (1..=16)"},
                    "service_name": {"type": "string", "description": "Service name to register (-r)"},
                    "elevated": {"type": "boolean", "description": "Run with the elevated (linked) token (-h)"},
                    "limited": {"type": "boolean", "description": "Run with a restricted low-integrity token (-l)"},
                    "background": {"type": "boolean", "description": "Run in background mode (-background)"}
                },
                "required": ["host", "command"]
            }
        },
        {
            "name": "psexec_list_hosts",
            "description": "List computers in the domain (like \\\\*). Does not run anything.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "execute",
            "description": "Run JavaScript in a sandbox (Code Mode). Only `psexec.*` and `console.log` are available; no filesystem or network access. Synchronous, no promises. The last expression is returned.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "script": {"type": "string", "description": "JavaScript source"},
                    "timeout_sec": {"type": "number", "description": "Total script wall-clock limit (overrides --mcp-time-limit), default 600, max 3600"},
                    "ansi": {"type": "boolean", "description": "Include ANSI-styled codeFrameAnsi in error responses"}
                },
                "required": ["script"]
            }
        }
    ])
}

/// 出力の上限。`--parallel` の取り込みと同じ 4MB。
const MAX_OUTPUT: usize = crate::client::CAPTURE_LIMIT;

fn tools_call(id: Value, v: &Value, ctx: &Ctx) -> (Value, Option<String>) {
    let params = v.get("params");
    let name = params
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or("");
    let args = params
        .and_then(|p| p.get("arguments"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    match name {
        "psexec_run" => (tool_run(id, &args, ctx), None),
        "psexec_list_hosts" => (tool_list_hosts(id), None),
        "execute" => tool_execute(id, &args, ctx),
        _ => (
            ok(id, tool_err_text(&format!("unknown tool: {}", name))),
            None,
        ),
    }
}

/// `psexec_list_hosts`: `\\*` の列挙だけを行い、改行区切りで返す。実行はしない。
fn tool_list_hosts(id: Value) -> Value {
    // psexec.hosts と同じく 60 秒の上限を設け、DC 不達などで MCP が固まらないようにする。
    match enumerate_with_timeout(&json!({}), None) {
        Ok(e) => ok(
            id,
            json!({"content": [{"type": "text", "text": e.hosts.join("\n")}]}),
        ),
        Err(e) => {
            let msg = e
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| e.to_string());
            ok(id, tool_err_text(&format!("列挙できませんでした: {}", msg)))
        }
    }
}

/// `execute`: サンドボックスで JavaScript を実行する（Code Mode）。
///
/// スクリプトから見えるのは `psexec.run` と `console.log` だけ。`psexec.run` は
/// 子プロセスを起動せず `run_host` を直接呼ぶ（二重プロセスを作らない）。
fn tool_execute(id: Value, args: &Value, ctx: &Ctx) -> (Value, Option<String>) {
    let script = args.get("script").and_then(|v| v.as_str()).unwrap_or("");
    let ansi = args.get("ansi").and_then(|v| v.as_bool()).unwrap_or(false);
    // 昇格チェックは入口で 1 回だけ。非昇格なら `psexec_run` と同じくここで止める。
    if !ctx.elevated {
        return (ok(id, tool_err_text(ELEVATION_MSG)), None);
    }

    // 時間上限: `execute.timeout_sec` があれば**全体予算**をそれ（1〜3600 秒）に上書きする。
    // JS 予算は `--mcp-js-time-limit`（既定 30 秒）のまま。2 本は別物。
    let mut limits = ctx.limits;
    if let Some(sec) = args.get("timeout_sec").and_then(|v| v.as_u64()) {
        limits.total_time_ms = sec.clamp(1, 3600) * 1000;
    }

    let (body, frame, is_err) = run_script(script, &limits, ctx, ansi, "script");
    if is_err {
        return (
            ok(
                id,
                json!({"content": [{"type": "text", "text": body.to_string()}], "isError": true}),
            ),
            frame,
        );
    }
    let text = serde_json::to_string_pretty(&body).unwrap_or_else(|_| body.to_string());
    (
        ok(id, json!({"content": [{"type": "text", "text": text}]})),
        frame,
    )
}

/// スクリプトを実行し、(結果本文, stderr 枠, is_error) を返す。`execute` と `--eval` で共有。
fn run_script(
    script: &str,
    limits: &crate::jsengine::Limits,
    ctx: &Ctx,
    ansi: bool,
    path: &str,
) -> (Value, Option<String>, bool) {
    let api = std::sync::Arc::new(McpApi {
        allow: ctx.allow.clone(),
        results: std::sync::Mutex::new(ResultsAccum::default()),
        swept: std::sync::Mutex::new(std::collections::HashSet::new()),
        hosts_cache: std::sync::Mutex::new(None),
        no_progress: ctx.no_progress,
        default_encoding: ctx.default_encoding,
    });
    let start = std::time::Instant::now();
    crate::log_info!("[i] exec start");
    match crate::jsengine::run(script, limits, api.clone()) {
        Ok(o) => {
            // ロックは push/clone の短い区間だけ。JS スレッドが panic してポイズンしても
            // 中身は読めるので `into_inner` で受ける（結果を落とさない）。
            let acc = std::mem::take(&mut *api.results.lock().unwrap_or_else(|e| e.into_inner()));
            let mut results = acc.items;
            // レスポンス総量の上限。`results[]` の累積が超えたら stdout/stderr を
            // 置換して JSON は壊さない（クライアントのパースを守る）。
            cap_response(&mut results, limits.max_response);
            let mut body = json!({
                "return": o.value,
                "logs": o.logs,
                "logsTruncated": o.logs_truncated,
                "logsDropped": o.logs_dropped,
                "results": results,
                "elapsedMs": start.elapsed().as_millis() as u64,
                "truncated": false,
                "resultTruncated": o.result_truncated
            });
            if acc.omitted > 0 {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert("omitted_count".to_string(), json!(acc.omitted));
                }
            }
            if let Some(p) = crate::log::file_path() {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert("logFile".to_string(), Value::String(p));
                }
            }
            crate::log_info!("[i] exec end code=ok ms={}", start.elapsed().as_millis());
            (body, None, false)
        }
        Err(e) => {
            // 失敗は構造化 JSON（`code` / `name` / `message` / `line` / `column` /
            // `stack` / `sourceLine` / `caret` / `value` / `logs` / `results` /
            // `codeFrame`（`ansi: true` のときだけ `codeFrameAnsi`））。
            // タイムアウト・OOM でも、途中までに集めた results[] を残す（raw の部分出力を含む）。
            let mut body = crate::jsengine::error_json(&e);
            let acc = std::mem::take(&mut *api.results.lock().unwrap_or_else(|e| e.into_inner()));
            let mut results = acc.items;
            cap_response(&mut results, limits.max_response);
            if let Some(obj) = body.as_object_mut() {
                obj.insert("results".to_string(), Value::Array(results));
                if acc.omitted > 0 {
                    obj.insert("omitted_count".to_string(), json!(acc.omitted));
                }
                let frame = e
                    .source_line
                    .as_deref()
                    .map(|sl| crate::diag::code_frame(sl, e.caret.as_deref(), e.line));
                obj.insert(
                    "codeFrame".to_string(),
                    frame.map(Value::String).unwrap_or(Value::Null),
                );
                if ansi {
                    let af = crate::diag::code_frame_ansi(&e);
                    obj.insert(
                        "codeFrameAnsi".to_string(),
                        af.map(Value::String).unwrap_or(Value::Null),
                    );
                }
                if let Some(p) = crate::log::file_path() {
                    obj.insert("logFile".to_string(), Value::String(p));
                }
            }
            crate::log_error!("[!] exec_err code={} line={:?}", e.code, e.line);
            crate::log_info!(
                "[i] exec end code={} ms={}",
                e.code,
                start.elapsed().as_millis()
            );
            let stderr_frame = if ctx.render.render_errors {
                Some(crate::diag::render_cli_frame(script, &e, &ctx.render, path))
            } else {
                None
            };
            (body, stderr_frame, true)
        }
    }
}

/// `--eval <file>` / `--eval=<file>` を読む。無ければ `None`。値の省略はエラー。
fn parse_eval(args: &[String]) -> Result<Option<String>, String> {
    for (i, a) in args.iter().enumerate() {
        if let Some(v) = a.strip_prefix("--eval=") {
            if v.is_empty() {
                return Err("--eval requires a value".to_string());
            }
            return Ok(Some(v.to_string()));
        }
        if a == "--eval" {
            let v = args
                .get(i + 1)
                .ok_or_else(|| "--eval requires a value".to_string())?;
            if v.is_empty() {
                return Err("--eval requires a value".to_string());
            }
            return Ok(Some(v.clone()));
        }
    }
    Ok(None)
}

/// `--eval` の実行。結果 JSON を stdout（常に UTF-8）、枠を stderr に出し、終了コードを返す。
fn run_eval(spec: &str, ctx: &Ctx) -> i32 {
    let (script, file_field) = match read_script(spec, ctx.limits.max_code) {
        Ok(v) => v,
        Err((code, msg)) => {
            print_json(&json!({"error": {"code": code, "message": msg}}));
            return crate::error::EXIT_ARGS;
        }
    };
    let frame_path = if spec == "-" { "stdin" } else { spec };
    // `--eval` の実行中に Ctrl-C を受けたら、子を止めてバーを消し、端末を復元して
    // 終了コード -11 を返す（CLI と同じ扱い）。ハンドラ未登録だと Windows の既定動作で
    // プロセスが即終了し、進捗バーが残ったまま VT モードも戻らない。
    crate::client::install_ctrl_handler();
    let (mut body, frame, is_err) = run_script(&script, &ctx.limits, ctx, false, frame_path);
    if let Some(obj) = body.as_object_mut() {
        obj.insert("file".to_string(), file_field);
    }
    print_json(&body);
    if let Some(f) = frame {
        let text = format!("\n{}\n\n", f.trim_end_matches('\n'));
        crate::terminal::err_str(&text);
    }
    if is_err {
        exit_code_for(&body)
    } else if crate::client::was_interrupted() {
        crate::error::EXIT_INTERRUPTED
    } else {
        0
    }
}

/// 結果 JSON を stdout に書く。常に UTF-8（`--console-encoding` の対象外）。
fn print_json(body: &Value) {
    let text = serde_json::to_string_pretty(body).unwrap_or_else(|_| body.to_string());
    let _ = writeln!(std::io::stdout(), "{}", text);
}

/// スクリプトを読む。`-` は stdin。`max_code` 超のファイルは**読む前に**弾く。
fn read_script(spec: &str, max_code: usize) -> Result<(String, Value), (&'static str, String)> {
    if spec == "-" {
        let buf = read_all_limited(std::io::stdin(), max_code)?;
        let s =
            String::from_utf8(buf).map_err(|_| ("error", "stdin: invalid UTF-8".to_string()))?;
        return Ok((s, Value::Null));
    }
    let md = std::fs::metadata(spec).map_err(|e| ("error", format!("{}: {}", spec, e)))?;
    if md.len() as usize > max_code {
        return Err((
            "too_large",
            format!(
                "script is too large: {} bytes (limit {})",
                md.len(),
                max_code
            ),
        ));
    }
    let s = std::fs::read_to_string(spec).map_err(|e| ("error", format!("{}: {}", spec, e)))?;
    Ok((s, Value::String(spec.to_string())))
}

/// 上限 +1 バイトまで読んで、超過を `too_large` で返す。
fn read_all_limited<R: Read>(r: R, max_code: usize) -> Result<Vec<u8>, (&'static str, String)> {
    let mut buf = Vec::new();
    r.take(max_code.saturating_add(1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| ("error", format!("stdin: {}", e)))?;
    if buf.len() > max_code {
        return Err((
            "too_large",
            format!("script is too large: exceeds {} bytes", max_code),
        ));
    }
    Ok(buf)
}

/// JS エラーの `code` を終了コードに写す（`execute` の分類に合わせる）。
fn exit_code_for(body: &Value) -> i32 {
    match body.get("code").and_then(|v| v.as_str()).unwrap_or("") {
        "timeout" => crate::error::EXIT_MCP_TIMEOUT,
        "too_large" => crate::error::EXIT_ARGS,
        _ => crate::error::EXIT_INTERNAL,
    }
}

/// レスポンス総量（`results[]` の累積）の上限。超えた結果は `stdout` / `stderr` を
/// 置換し、`stdoutTruncated` / `stderrTruncated` を立てる。JSON の構造は変えない。
///
/// `max == 0` は無制限。1 件目が単体で上限を超える場合も、その 1 件を置換して先へ進む
/// （本文の全体は `maxBody` と `maxLogs*` が別に押さえる）。
const RESPONSE_BUDGET_MARKER: &str = "[... truncated: response budget]";

/// 標準の base64（パディングあり、44 文字の英数字+/）で符号化する。
/// `raw` の出力を JSON に載せるためだけに使う（依存を増やさない）。
fn b64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn cap_response(results: &mut [Value], max: usize) {
    if max == 0 {
        return;
    }
    let mut used = 0usize;
    for r in results.iter_mut() {
        let size = serde_json::to_string(r).map(|s| s.len()).unwrap_or(0);
        if used.saturating_add(size) <= max {
            used += size;
            continue;
        }
        if let Some(obj) = r.as_object_mut() {
            // `raw` は `stdout`/`stderr` が null で、本文は `stdoutBase64`/`stderrBase64` に
            // ある。判定はこの base64 後の文字列を含むシリアライズ長で行っている。
            let raw = obj.contains_key("stdoutBase64") || obj.contains_key("stderrBase64");
            if raw {
                let b64_marker = b64_encode(RESPONSE_BUDGET_MARKER.as_bytes());
                for (key, flag) in [
                    ("stdoutBase64", "stdoutTruncated"),
                    ("stderrBase64", "stderrTruncated"),
                ] {
                    let non_empty = obj
                        .get(key)
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| !s.is_empty());
                    if non_empty {
                        obj.insert(key.to_string(), Value::String(b64_marker.clone()));
                    }
                    obj.insert(flag.to_string(), Value::Bool(true));
                }
            } else {
                let out_len = obj
                    .get("stdout")
                    .and_then(|v| v.as_str())
                    .map(str::len)
                    .unwrap_or(0);
                let err_len = obj
                    .get("stderr")
                    .and_then(|v| v.as_str())
                    .map(str::len)
                    .unwrap_or(0);
                if out_len > 0 {
                    obj.insert(
                        "stdout".to_string(),
                        Value::String(RESPONSE_BUDGET_MARKER.to_string()),
                    );
                }
                if err_len > 0 {
                    obj.insert(
                        "stderr".to_string(),
                        Value::String(RESPONSE_BUDGET_MARKER.to_string()),
                    );
                }
                obj.insert("stdoutTruncated".to_string(), Value::Bool(true));
                obj.insert("stderrTruncated".to_string(), Value::Bool(true));
            }
            let new_size = serde_json::to_string(r).map(|s| s.len()).unwrap_or(0);
            used = used.saturating_add(new_size);
        }
    }
}

/// `results[]` の累積上限（シリアライズ後の JSON バイト数）。超えた分は保存せず件数だけ数える。
const MAX_RESULTS_ACCUM_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct ResultsAccum {
    items: Vec<Value>,
    total: usize,
    omitted: usize,
    full: bool,
}

impl ResultsAccum {
    fn push(&mut self, value: Value) {
        self.push_with_limit(value, MAX_RESULTS_ACCUM_BYTES);
    }

    fn push_with_limit(&mut self, value: Value, limit: usize) {
        if self.full {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        let size = serde_json::to_string(&value).map(|s| s.len()).unwrap_or(0);
        if self.total.saturating_add(size) > limit {
            self.full = true;
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        self.total = self.total.saturating_add(size);
        self.items.push(value);
    }
}

/// `execute` の中の `psexec.*` の実体。`psexec.run` の結果を `results` に溜める。
struct McpApi {
    allow: Option<Vec<String>>,
    results: std::sync::Mutex<ResultsAccum>,
    /// 残骸の掃除を済ませたホスト（1 スクリプトで 1 ホスト 1 回にまとめる）。
    swept: std::sync::Mutex<std::collections::HashSet<String>>,
    /// ドメイン列挙の結果（生の全件。`limit` は適用後に掛ける）。
    hosts_cache: std::sync::Mutex<Option<crate::client::HostEnum>>,
    /// `--no-progress`（runAll の進捗バーを出さない）。
    no_progress: bool,
    /// MCP の `--encoding` 既定。
    default_encoding: crate::encoding::EncMode,
}

impl McpApi {
    /// このホストで掃除を行うべきか（初回だけ true）。
    fn need_sweep(&self, host: &str) -> bool {
        self.swept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(host.to_string())
    }
}

impl crate::jsengine::PsexecApi for McpApi {
    fn run(&self, opts: &Value, dl: &crate::jsengine::Deadline) -> Value {
        let host = opts.get("host").and_then(|v| v.as_str()).unwrap_or("");
        let sweep = self.need_sweep(host);
        // JS 予算の停止・再開はエンジン側の PauseGuard が行う。
        let r = run_json(opts, &self.allow, sweep, Some(dl), self.default_encoding);
        self.results
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(r.clone());
        r
    }

    fn run_all(
        &self,
        hosts: &[String],
        opts: &Value,
        dl: &crate::jsengine::Deadline,
    ) -> Vec<Value> {
        let parallel = opts
            .get("parallel")
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .clamp(1, 16) as usize;
        // 掃除の有無は逐次で決める（1 ホスト 1 回）。
        let jobs: Vec<(String, bool)> = hosts
            .iter()
            .map(|h| (h.clone(), self.need_sweep(h)))
            .collect();
        // JS 予算の停止・再開はエンジン側の PauseGuard が行う。
        let progress = crate::progress::RunProgress::start(jobs.len(), self.no_progress);
        let results = if parallel > 1 && jobs.len() > 1 {
            run_jobs_parallel(
                &self.allow,
                &jobs,
                opts,
                parallel,
                dl,
                &progress,
                self.default_encoding,
            )
        } else {
            jobs.iter()
                .map(|(h, sweep)| {
                    let r = run_json(
                        &with_host(opts, h),
                        &self.allow,
                        *sweep,
                        Some(dl),
                        self.default_encoding,
                    );
                    progress.host_done(h, r.get("ok").and_then(|v| v.as_bool()).unwrap_or(false));
                    r
                })
                .collect()
        };
        progress.finish();
        {
            let mut v = self.results.lock().unwrap_or_else(|e| e.into_inner());
            for r in &results {
                v.push(r.clone());
            }
        }
        results
    }

    fn hosts(&self, opts: &Value, dl: &crate::jsengine::Deadline) -> Result<Value, Value> {
        // JS 予算の停止・再開はエンジン側の PauseGuard が行う。
        hosts_json(opts, &self.hosts_cache, Some(dl))
    }
}

/// `opts` の `host` を差し替えたコピーを作る。
fn with_host(opts: &Value, host: &str) -> Value {
    let mut o = opts.clone();
    if let Some(obj) = o.as_object_mut() {
        obj.insert("host".to_string(), Value::String(host.to_string()));
    }
    o
}

/// `psexec.hosts` の実体。列挙は許可リストで絞らない（絞り込みは `runAll` の責務）。
/// 成功時は `{hosts, total, truncated, partial, enumError}`、失敗時は throw する値。
fn hosts_json(
    opts: &Value,
    cache: &std::sync::Mutex<Option<crate::client::HostEnum>>,
    dl: Option<&crate::jsengine::Deadline>,
) -> Result<Value, Value> {
    // 列挙は JSON のみで出力の文字コード変換を行わないため、`encoding` は受け付けない
    // （黙って無視せず TypeError で弾く）。
    if opts.get("encoding").is_some() {
        return Err(json!({
            "name": "TypeError",
            "code": "type",
            "message": "psexec.hosts does not accept encoding"
        }));
    }
    let limit = parse_limit(opts)?;
    // 生の全件をキャッシュする（`limit` はキャッシュ後に適用する）。
    let cached = cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let found = match cached {
        Some(v) => v,
        None => {
            let e = enumerate_with_timeout(opts, dl)?;
            let norm = crate::client::HostEnum {
                hosts: normalize_hosts_js(&e.hosts),
                partial: e.partial,
            };
            *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(norm.clone());
            norm
        }
    };
    Ok(hosts_result(&found, limit))
}

/// 列挙をスレッドに逃がし、`timeoutSec`（既定 60）で打ち切る。
/// 打ち切ったスレッドはデタッチする（ハンドルはリークするが、結果は捨てるので害はない）。
fn enumerate_with_timeout(
    opts: &Value,
    dl: Option<&crate::jsengine::Deadline>,
) -> Result<crate::client::HostEnum, Value> {
    // スクリプト全体の締切が近ければ、列挙の待ち時間もそこまでに縮める。
    let remaining = dl.and_then(|d| d.remaining_ms());
    if remaining == Some(0) {
        return Err(json!({
            "code": "timeout", "reason": "deadline",
            "message": "script deadline reached before enumeration"
        }));
    }
    let mut timeout_sec = opts
        .get("timeoutSec")
        .and_then(|v| v.as_u64())
        .unwrap_or(60);
    if let Some(rem) = remaining {
        timeout_sec = timeout_sec.min(rem.div_ceil(1000).max(1));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(crate::client::enumerate_domain_hosts());
    });
    match rx.recv_timeout(std::time::Duration::from_secs(timeout_sec.max(1))) {
        Ok(Ok(e)) => Ok(e),
        Ok(Err(e)) => Err(map_enum_error(&e)),
        Err(_) => Err(json!({
            "code": "timeout",
            "message": format!("host enumeration timed out after {}s", timeout_sec)
        })),
    }
}

/// 列挙エラーの形（`enumError` と throw の両方で使う）。
fn enum_error_json(e: &crate::client::HostEnumError) -> Value {
    match e {
        crate::client::HostEnumError::Win32 {
            context,
            code,
            message,
        } => json!({"context": context, "win32": code, "message": message}),
        crate::client::HostEnumError::NotJoined(m) => {
            json!({"context": "NetGetJoinInformation", "win32": 0, "message": m})
        }
    }
}

/// `HostEnumError` を throw する値へ。DC 不達は `win32` コードと `enumError` を保つ。
fn map_enum_error(e: &crate::client::HostEnumError) -> Value {
    match e {
        crate::client::HostEnumError::NotJoined(m) => json!({"code": "args", "message": m}),
        crate::client::HostEnumError::Win32 {
            context,
            code,
            message,
        } => json!({
            "code": "win32",
            "win32": code,
            "context": context,
            "message": format!("{}: {}", context, message),
            "enumError": enum_error_json(e),
        }),
    }
}

/// `limit` を読む。0 または省略で無制限。整数以外・負数は `TypeError`。
fn parse_limit(opts: &Value) -> Result<usize, Value> {
    match opts.get("limit") {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(n)) => match n.as_u64() {
            Some(u) => Ok(u as usize),
            None => Err(type_error()),
        },
        Some(_) => Err(type_error()),
    }
}

fn type_error() -> Value {
    json!({
        "name": "TypeError",
        "code": "type",
        "message": "limit must be a non-negative integer"
    })
}

/// 列挙結果の正規化（先頭の `\\` 除去 → trim → 空除外 → 大小無視で重複排除 → 序数ソート）。
/// 自ホストは除外しない。
fn normalize_hosts_js(list: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<String> = Vec::with_capacity(list.len());
    for h in list {
        let t = h.trim_start_matches('\\').trim();
        if t.is_empty() {
            continue;
        }
        if seen.insert(t.to_lowercase()) {
            out.push(t.to_string());
        }
    }
    out.sort_by_key(|a| a.to_lowercase());
    out
}

/// 戻り値 `{hosts, total, truncated, partial, enumError}` を作る。
/// `total` は切り捨て前の件数。`partial` は列挙自体が途中で失敗したときだけ true。
fn hosts_result(e: &crate::client::HostEnum, limit: usize) -> Value {
    let total = e.hosts.len();
    let truncated = limit > 0 && total > limit;
    let mut hosts = e.hosts.clone();
    if truncated {
        hosts.truncate(limit);
    }
    json!({
        "hosts": hosts,
        "total": total,
        "truncated": truncated,
        "partial": e.partial.is_some(),
        "enumError": e.partial.as_ref().map(enum_error_json),
    })
}

/// `runAll` の並列実行。結果は**入力順**。
fn run_jobs_parallel(
    allow: &Option<Vec<String>>,
    jobs: &[(String, bool)],
    opts: &Value,
    n: usize,
    dl: &crate::jsengine::Deadline,
    progress: &crate::progress::RunProgress,
    default_encoding: crate::encoding::EncMode,
) -> Vec<Value> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<Option<Value>>> = Mutex::new((0..jobs.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..n.max(1) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= jobs.len() {
                    break;
                }
                let (host, sweep) = &jobs[i];
                let r = run_json(
                    &with_host(opts, host),
                    allow,
                    *sweep,
                    Some(dl),
                    default_encoding,
                );
                progress.host_done(host, r.get("ok").and_then(|v| v.as_bool()).unwrap_or(false));
                out.lock().unwrap()[i] = Some(r);
            });
        }
    });
    out.into_inner()
        .unwrap()
        .into_iter()
        .map(|v| v.unwrap_or(Value::Null))
        .collect()
}

/// `psexec.run` の実体。`{ok, exitCode, stdout, stderr, durationMs, host}` を返す。
/// 失敗も例外にせず `{ok:false, error}` で返す（`mustRun` だけが throw する）。
/// `opts.encoding`（JS）> `--encoding`（CLI）> `auto` の優先順位で実効値を返す。
fn resolve_encoding(opts: &Value, default_encoding: crate::encoding::EncMode) -> Result<&str, ()> {
    match opts.get("encoding") {
        None => Ok(default_encoding.as_str()),
        Some(Value::String(s)) if matches!(s.as_str(), "auto" | "utf8" | "cp932" | "raw") => {
            Ok(s.as_str())
        }
        Some(_) => Err(()),
    }
}

fn run_json(
    opts: &Value,
    allow: &Option<Vec<String>>,
    sweep: bool,
    dl: Option<&crate::jsengine::Deadline>,
    default_encoding: crate::encoding::EncMode,
) -> Value {
    let host = opts.get("host").and_then(|v| v.as_str()).unwrap_or("");
    if host.is_empty() {
        return json!({"ok": false, "error": "host is required"});
    }
    if !crate::share::valid_host_name(host) {
        return json!({
            "ok": false,
            "host": host,
            "error": format!("invalid host '{}': allowed characters are ASCII alphanumerics, '-', '.', '_', ':'", host)
        });
    }
    if let Err(e) = validate_interactive(opts) {
        return json!({"ok": false, "host": host, "error": e});
    }
    // 文字コード（`--encoding` と同じ経路）。優先順位は opts.encoding > CLI --encoding > auto。
    // `raw` は生バイトを base64 で返す（`stdout`/`stderr` は null）。
    let encoding = match resolve_encoding(opts, default_encoding) {
        Ok(e) => e,
        Err(()) => {
            return json!({
                "ok": false, "host": host,
                "error": {
                    "code": "type",
                    "message": "encoding must be one of \"auto\", \"utf8\", \"cp932\", \"raw\""
                }
            });
        }
    };
    if encoding == "raw" {
        // スクリプトの戻り値切り詰め（maxBody）が base64 を割らないよう、raw 使用を記録する。
        if let Some(d) = dl {
            d.mark_raw();
        }
    }
    // スクリプト全体の締切が来ていたら、ホスト呼び出しを始めない。
    let remaining = dl.and_then(|d| d.remaining_ms());
    if remaining == Some(0) {
        return json!({
            "ok": false, "host": host,
            "error": {"code": "timeout", "reason": "deadline",
                      "message": "script deadline reached before starting"}
        });
    }
    if !host_allowed(host, allow) {
        return json!({
            "ok": false, "host": host,
            "error": format!("host '{}' is not allowed (--allow-host)", host)
        });
    }

    let requested = {
        let t = opts
            .get("timeout_sec")
            .and_then(|v| v.as_u64())
            .unwrap_or(300);
        if t == 0 {
            300
        } else {
            t.min(3600)
        }
    };
    // クランプは run_host の setup 完了後（svc-start 直前）に残時間で行う。
    let timeout = requested;

    // password 直指定時のみ一時ファイルへ書き `-p@d` で渡す（argv に載せない）。
    let tmp_password = match opts.get("password").and_then(|v| v.as_str()) {
        Some(pw) => match write_temp_password(pw) {
            Ok(t) => Some(t),
            Err(e) => {
                return json!({"ok": false, "host": host, "error": format!("一時ファイルを作成できません: {}", e)})
            }
        },
        None => None,
    };
    let tmp_path = tmp_password.as_ref().map(|t| t.path_str());

    // MCP の引数を CLI の argv に落とし、既存のパーサで RunOptions にする
    // （`build_argv` を再利用するので `-c` の SHA-256 使い回しや sweep がそのまま効く）。
    let argv = build_argv(opts, timeout, tmp_path.as_deref(), default_encoding);
    let cli = match crate::cli::parse_command_line_args(&argv) {
        Ok(c) => c,
        Err(e) => return json!({"ok": false, "host": host, "error": e}),
    };
    let run_opts = crate::cli::to_run_options(cli);
    match crate::client::run_host_captured(&run_opts, host, sweep, dl) {
        Ok(r) => {
            // クランプ由来の時間切れは `-14` に寄せる（子の `-10` は「子自身の -t 超過」の
            // 意味なので、締切のせいで落ちたことを呼び出し側が区別できるようにする）。
            let code = map_clamped_exit(r.timeout_clamped, r.exit_code);
            crate::log_info!(
                "[i] run end host={} exit={} mapped={} clamped={} ms={}",
                host,
                r.exit_code,
                code,
                if r.timeout_clamped { 1 } else { 0 },
                r.duration_ms
            );
            let mut obj = json!({
                "host": host,
                "exitCode": code,
                "durationMs": r.duration_ms,
                "setupMs": r.setup_ms,
                "ok": r.exit_code == 0,
                "timeoutClamped": r.timeout_clamped,
                "timeoutEffectiveMs": r.timeout_effective_ms,
                "stdoutTruncated": r.stdout_truncated,
                "stderrTruncated": r.stderr_truncated
            });
            if encoding == "raw" {
                // raw は生バイトを base64 で返す。`stdout`/`stderr` は null にして
                // 二重解釈を防ぐ。検出しないので `encodingRecovered` は出さない。
                obj["stdout"] = Value::Null;
                obj["stderr"] = Value::Null;
                obj["stdoutBase64"] = Value::String(b64_encode(&r.stdout));
                obj["stderrBase64"] = Value::String(b64_encode(&r.stderr));
            } else {
                obj["stdout"] = Value::String(String::from_utf8_lossy(&r.stdout).into_owned());
                obj["stderr"] = Value::String(String::from_utf8_lossy(&r.stderr).into_owned());
            }
            obj
        }
        Err(crate::error::PsexecRsError::Deadline { message, setup_ms }) => {
            crate::log_info!(
                "[i] run end host={} exit=-14 mapped=-14 clamped=1 ms={}",
                host,
                setup_ms
            );
            json!({
                "ok": false, "host": host, "setupMs": setup_ms,
                "error": {"code": "timeout", "reason": "deadline", "message": message}
            })
        }
        Err(e) => {
            crate::log_error!("[!] run error host={} code={} error={}", host, e.code(), e);
            if let Some(h) = e.hint() {
                crate::log_error!("[!] run hint host={} hint={}", host, h);
            }
            json!({
                "ok": false, "host": host,
                "error": e.to_string(), "exitCode": e.code()
            })
        }
    }
}

/// クランプした `timeout_sec` で子が時間切れ（`-10`）になったら `-14` に読み替える。
/// クランプしていない `-10` は「子自身の `-t` 超過」なのでそのまま残す。
fn map_clamped_exit(clamped: bool, code: i32) -> i32 {
    if clamped && code == crate::error::EXIT_TIMEOUT {
        crate::error::EXIT_MCP_TIMEOUT
    } else {
        code
    }
}

fn tool_err_text(text: &str) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": true})
}

/// `psexec_run` の引数から CLI の argv を組み立てる。
///
/// すべて「1 要素 = 1 argv」で渡す（文字列連結・シェル経由はしない）。
/// `command` と `args` はアプリ引数として末尾に置くので、`args` に `-s` などの
/// PsExec オプション名が来てもオプションにはならない。
fn build_argv(
    args: &Value,
    timeout: u64,
    password_path: Option<&str>,
    default_encoding: crate::encoding::EncMode,
) -> Vec<String> {
    let host = args.get("host").and_then(|v| v.as_str()).unwrap_or("");
    let command = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
    let mut argv: Vec<String> = vec![format!("\\\\{}", host)];
    if args
        .get("system")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        argv.push("-s".into());
    }
    match args.get("interactive") {
        Some(Value::Bool(true)) => argv.push("-i".into()),
        Some(Value::Number(n)) => {
            argv.push("-i".into());
            argv.push(n.to_string());
        }
        _ => {}
    }
    if args
        .get("detached")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        argv.push("-d".into());
    }
    argv.push("-t".into());
    argv.push(timeout.to_string());
    if let Some(w) = args.get("working_dir").and_then(|v| v.as_str()) {
        argv.push("-w".into());
        argv.push(w.into());
    }
    if let Some(a) = args.get("affinity").and_then(|v| v.as_str()) {
        argv.push("-a".into());
        argv.push(a.into());
    }
    if let Some(p) = args.get("priority").and_then(|v| v.as_str()) {
        argv.push(format!("-{}", p));
    }
    if args
        .get("no_profile")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        argv.push("-e".into());
    }
    if let Some(env) = args.get("env").and_then(|v| v.as_object()) {
        for (k, val) in env {
            if let Some(s) = val.as_str() {
                argv.push("-env".into());
                argv.push(format!("{}={}", k, s));
            }
        }
    }
    if let Some(n) = args.get("connect_timeout_sec").and_then(|v| v.as_u64()) {
        argv.push("-n".into());
        argv.push(n.to_string());
    }
    if let Some(prof) = args.get("profile").and_then(|v| v.as_str()) {
        argv.push("--profile".into());
        argv.push(prof.into());
    }
    if let Some(u) = args.get("user").and_then(|v| v.as_str()) {
        argv.push("-u".into());
        argv.push(u.into());
    }
    if let Some(path) = password_path {
        argv.push("-p@d".into());
        argv.push(path.to_string());
    }
    let enc = args
        .get("encoding")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| {
            if default_encoding != crate::encoding::EncMode::Auto {
                Some(default_encoding.as_str().to_string())
            } else {
                None
            }
        });
    if let Some(enc) = enc {
        argv.push("--encoding".into());
        argv.push(enc);
    }
    if args
        .get("dry_run")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        argv.push("--dry-run".into());
    }
    if let Some(n) = args.get("parallel").and_then(|v| v.as_u64()) {
        argv.push("--parallel".into());
        argv.push(n.clamp(1, 16).to_string());
    }
    if let Some(n) = args.get("service_name").and_then(|v| v.as_str()) {
        argv.push("-r".into());
        argv.push(n.into());
    }
    if args
        .get("elevated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        argv.push("-h".into());
    }
    if args
        .get("limited")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        argv.push("-l".into());
    }
    if args
        .get("background")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        argv.push("-background".into());
    }
    if let Some(c) = args.get("copy") {
        if let Some(path) = c.get("path").and_then(|v| v.as_str()) {
            argv.push("-c".into());
            if c.get("force").and_then(|v| v.as_bool()).unwrap_or(false) {
                argv.push("-f".into());
            } else if c.get("if_newer").and_then(|v| v.as_bool()).unwrap_or(false) {
                argv.push("-v".into());
            }
            argv.push("-csrc".into());
            argv.push(path.into());
        }
    }
    argv.push(command.to_string());
    if let Some(a) = args.get("args").and_then(|v| v.as_array()) {
        for x in a {
            if let Some(s) = x.as_str() {
                argv.push(s.to_string());
            }
        }
    }
    argv
}

/// `psexec_run` の host は単一ホスト、カンマ区切りのリスト、`*` を受け付ける。
fn valid_run_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .split(',')
            .all(|h| h == "*" || crate::share::valid_host_name(h))
}

/// `interactive` は bool または 0 以上の整数（セッション ID）だけを許可する。
fn validate_interactive(args: &Value) -> Result<(), String> {
    match args.get("interactive") {
        None | Some(Value::Null) | Some(Value::Bool(_)) => Ok(()),
        Some(Value::Number(n)) => match n.as_u64() {
            Some(v) if v <= i32::MAX as u64 => Ok(()),
            _ => Err("interactive must be a boolean or a non-negative integer session id".into()),
        },
        Some(_) => Err("interactive must be a boolean or a non-negative integer session id".into()),
    }
}

fn tool_run(id: Value, args: &Value, ctx: &Ctx) -> Value {
    let host = args.get("host").and_then(|v| v.as_str()).unwrap_or("");
    let command = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
    if host.is_empty() || command.is_empty() {
        return ok(id, tool_err_text("host と command は必須です"));
    }
    if !valid_run_host(host) {
        return ok(
            id,
            tool_err_text(&format!(
                "invalid host '{}': allowed characters are ASCII alphanumerics, '-', '.', '_', ':' (comma-separated hosts and * are supported)",
                host
            )),
        );
    }
    if let Err(e) = validate_interactive(args) {
        return ok(id, tool_err_text(&e));
    }
    // 非昇格なら子を起動しない（ADMIN$ 書き込みと SCM 接続ができない）
    if !ctx.elevated {
        return ok(id, tool_err_text(ELEVATION_MSG));
    }
    if !host_allowed(host, &ctx.allow) {
        return ok(
            id,
            tool_err_text(&format!(
                "host '{}' は許可されていません（--allow-host）",
                host
            )),
        );
    }

    // タイムアウト（既定 300、上限 3600）
    let explicit_timeout = args.get("timeout_sec").and_then(|v| v.as_u64());
    let mut timeout = explicit_timeout.unwrap_or(300);
    if timeout == 0 {
        timeout = 300;
    }
    if timeout > 3600 {
        teprintln!("[mcp] timeout_sec {} を 3600 にクランプしました", timeout);
        timeout = 3600;
    }

    // password 直指定時のみ一時ファイルへ書き、-p@d で渡す（argv に載せない）
    let tmp_password = match args.get("password").and_then(|v| v.as_str()) {
        Some(pw) => match write_temp_password(pw) {
            Ok(t) => Some(t),
            Err(e) => {
                return ok(
                    id,
                    tool_err_text(&format!("一時ファイルを作成できません: {}", e)),
                )
            }
        },
        None => None,
    };
    let tmp_path = tmp_password.as_ref().map(|t| t.path_str());
    let argv = build_argv(args, timeout, tmp_path.as_deref(), ctx.default_encoding);

    let exe = std::env::current_exe().unwrap_or_else(|_| "psexec_rs".into());
    let start = std::time::Instant::now();
    let mut child = match std::process::Command::new(&exe)
        .args(&argv)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return ok(id, tool_err_text(&format!("実行できません: {}", e))),
    };

    // stdout/stderr はパイプが詰まらないよう別スレッドで読み切る。上限まで保持し、
    // 以降は読み捨てる（`read_to_end` だと巨大出力でメモリを食い潰す）。
    let so_thread = child.stdout.take().map(|r| read_capped(r, MAX_OUTPUT));
    let se_thread = child.stderr.take().map(|r| read_capped(r, MAX_OUTPUT));

    // 子の終了を待つ。次のいずれかで打ち切る。
    //   - クライアント切断（stdin EOF）
    //   - MCP 側の wall-clock 上限（timeout_sec。`*` のように子が長引く場合の安全網）
    // 打ち切った場合も、それまでの出力（部分出力）は返す。
    let deadline = start + std::time::Duration::from_secs(timeout);
    let mut stopped: Option<&str> = None;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {
                if ctx.eof.load(Ordering::SeqCst) {
                    stopped = Some("stdin");
                    let _ = child.kill();
                    let _ = child.wait();
                    break -1;
                }
                if std::time::Instant::now() >= deadline {
                    stopped = Some("timeout");
                    let _ = child.kill();
                    let _ = child.wait();
                    break crate::error::EXIT_MCP_TIMEOUT;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => {
                teprintln!("[mcp] 子プロセスの状態を取得できません: {}", e);
                let _ = child.kill();
                let _ = child.wait();
                stopped = Some("error");
                break -1;
            }
        }
    };
    let dur = start.elapsed().as_millis();

    let (so_b, so_drop) = so_thread
        .map(|t| t.join().unwrap_or_default())
        .unwrap_or_default();
    let (se_b, se_drop) = se_thread
        .map(|t| t.join().unwrap_or_default())
        .unwrap_or_default();
    let mut so = String::from_utf8_lossy(&so_b).into_owned();
    let mut se = String::from_utf8_lossy(&se_b).into_owned();
    // 取り込みを切った時点で注記を 1 回だけ付ける。
    if so_drop > 0 {
        so.push_str(&format!("\n[... truncated {} bytes]", so_drop));
    }
    if se_drop > 0 {
        se.push_str(&format!("\n[... truncated {} bytes]", se_drop));
    }
    match stopped {
        Some("stdin") => {
            teprintln!("[mcp] stdin が閉じられたため子プロセスを停止しました");
            if !se.is_empty() && !se.ends_with('\n') {
                se.push('\n');
            }
            se.push_str("[mcp] クライアントの stdin が閉じられたため子プロセスを停止しました");
        }
        Some("timeout") => {
            teprintln!(
                "[mcp] timeout_sec={} を超えたため子プロセスを停止しました",
                timeout
            );
            if !se.is_empty() && !se.ends_with('\n') {
                se.push('\n');
            }
            // 何台まで進んだかを出す（次の判断: timeout_sec を上げる / limit で分割）。
            let done = so.lines().filter(|l| l.starts_with("=== ")).count();
            let total = se
                .lines()
                .find_map(|l| l.strip_prefix("[*] ").and_then(|r| r.split(' ').next()))
                .unwrap_or("");
            let progress = if total.is_empty() {
                format!("{} ホスト完了", done)
            } else {
                format!("{}/{} ホスト完了", done, total)
            };
            se.push_str(&format!(
                "[mcp] timeout_sec={} を超えたため子プロセスを停止しました（部分出力・{}。timeout_sec を上げるか、対象を分割してください）",
                timeout, progress
            ));
        }
        _ => {}
    }
    let so_tr = truncate(&mut so);
    let se_tr = truncate(&mut se);

    let body = format_body(
        host,
        explicit_timeout.is_some(),
        code,
        dur,
        &so,
        &se,
        so_tr || se_tr,
    );
    let mut res = json!({"content": [{"type": "text", "text": body}]});
    if code < 0 {
        res["isError"] = json!(true);
    }
    ok(id, res)
}

/// `psexec_run` の返り値本文。`*` かつ timeout 未指定なら警告を先頭に置く。
fn format_body(
    host: &str,
    explicit_timeout: bool,
    code: i32,
    dur_ms: u128,
    stdout: &str,
    stderr: &str,
    truncated: bool,
) -> String {
    let mut body = String::new();
    if host.contains('*') && !explicit_timeout {
        body.push_str(
            "[warn] host に * を指定しています。全ホスト（数百台規模）に流れるため timeout_sec を指定してください\n",
        );
    }
    body.push_str(&format!(
        "exit_code={}\nduration_ms={}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        code, dur_ms, stdout, stderr
    ));
    if truncated {
        body.push_str(&format!(
            "\n[note] 出力は {}MB で切り詰めました",
            MAX_OUTPUT / (1024 * 1024)
        ));
    }
    body
}

/// 上限までチャンク読みし、以降は読み捨てる。`(内容, 捨てたバイト数)` を返す。
fn read_capped<R: std::io::Read + Send + 'static>(
    mut r: R,
    limit: usize,
) -> std::thread::JoinHandle<(Vec<u8>, usize)> {
    std::thread::spawn(move || {
        let mut buf = Vec::with_capacity(limit.min(1 << 20));
        let mut chunk = [0u8; 64 * 1024];
        let mut dropped = 0usize;
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < limit {
                        let take = (limit - buf.len()).min(n);
                        buf.extend_from_slice(&chunk[..take]);
                        dropped += n - take;
                    } else {
                        // 上限到達後も読み捨てを続ける（止めるとパイプが詰まる）。
                        dropped += n;
                    }
                }
            }
        }
        (buf, dropped)
    })
}

/// 上限（`MAX_OUTPUT`）を超えていたら切って `[truncated]` を付ける。切ったら true。
fn truncate(s: &mut String) -> bool {
    if s.len() <= MAX_OUTPUT {
        return false;
    }
    let mut end = MAX_OUTPUT;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s.push_str("\n[truncated]");
    true
}

/// パスワードを一時ファイルに書き、`-p@d` で読ませる。
///
/// 置き場所は `%LOCALAPPDATA%\Temp`。作成直後に「現在ユーザーのみ」の
/// 保護 DACL（`D:P(A;;FA;;;OW)`）を付ける。返るガードは drop 時に
/// 残っていれば削除する（`-p@d` が消せなかった場合の保険）。
fn write_temp_password(pw: &str) -> std::io::Result<TempPassword> {
    let dir = temp_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("psexec_rs_pw_{}.tmp", rand::random::<u64>()));
    // 作成（空）→ DACL 適用 → 書き込み、の順にする（既定 DACL の短い窓を作らない）。
    {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
    }
    if let Err(e) = restrict_to_current_user(&path) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    if let Err(e) = std::fs::write(&path, pw.as_bytes()) {
        let _ = std::fs::remove_file(&path);
        return Err(e);
    }
    Ok(TempPassword { path })
}

/// 一時パスワードファイルのガード。drop で残骸を消す。
struct TempPassword {
    path: std::path::PathBuf,
}

impl TempPassword {
    fn path_str(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempPassword {
    fn drop(&mut self) {
        // 削除前にゼロで上書きする。
        if let Ok(len) = std::fs::metadata(&self.path).map(|m| m.len()) {
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&self.path) {
                let zeros = vec![0u8; 64 * 1024];
                let mut left = len;
                while left > 0 {
                    let n = left.min(zeros.len() as u64) as usize;
                    if f.write_all(&zeros[..n]).is_err() {
                        break;
                    }
                    left -= n as u64;
                }
                let _ = f.flush();
            }
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 一時ファイルの置き場所。`%TEMP%` ではなく `%LOCALAPPDATA%\Temp` を使う。
fn temp_dir() -> std::path::PathBuf {
    match std::env::var_os("LOCALAPPDATA") {
        Some(base) => std::path::PathBuf::from(base).join("Temp"),
        None => std::env::temp_dir(),
    }
}

/// ファイルの DACL を「所有者のみフルアクセス」に置き換える（継承は切る）。
///
/// SDDL `D:P(A;;FA;;;OW)`: P = 保護（継承なし）、A = 許可 ACE、
/// FA = フルアクセス、OW = Owner Rights（= 作成した現在ユーザー）。
fn restrict_to_current_user(path: &std::path::Path) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION,
    };

    let sddl: Vec<u16> = "D:P(A;;FA;;;OW)\0".encode_utf16().collect();
    unsafe {
        let mut sd: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }

        let mut present = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted = 0;
        if GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) == 0
            || present == 0
        {
            let e = std::io::Error::last_os_error();
            LocalFree(sd);
            return Err(e);
        }

        let wide = crate::win::Wide::new(&path.to_string_lossy());
        let rc = SetNamedSecurityInfoW(
            wide.pcwstr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        );
        LocalFree(sd);
        if rc != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
    }
    Ok(())
}

/// 許可リスト照合のためのホスト正規化（前後空白除去・先頭 `\\` 除去・小文字化）。
fn normalize_host_for_allow(host: &str) -> String {
    host.trim().trim_start_matches('\\').to_ascii_lowercase()
}

/// `--allow-host` の検査。未指定なら全許可。`*` も許可パターンに一致するときだけ許可する。
fn host_allowed(host: &str, allow: &Option<Vec<String>>) -> bool {
    let Some(pats) = allow else { return true };
    for h in host.split(',') {
        let h = normalize_host_for_allow(h);
        if !pats.iter().any(|p| glob_match(p, &h)) {
            return false;
        }
    }
    true
}

/// 単純な glob（`*` と `?`）。大文字小文字は無視する。
fn glob_match(pat: &str, s: &str) -> bool {
    let p: Vec<char> = pat.to_lowercase().chars().collect();
    let t: Vec<char> = s.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(v: Value) -> Vec<String> {
        build_argv(&v, 300, None, crate::encoding::EncMode::Auto)
    }

    #[test]
    fn base64_vectors() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foo"), "Zm9v");
        assert_eq!(b64_encode(b"foobar"), "Zm9vYmFy");
        // 0x00..=0xFF の全バイト（JSON に直接置けない生バイト）も安全に符号化できる。
        let all: Vec<u8> = (0u8..=255).collect();
        let enc = b64_encode(&all);
        assert_eq!(enc.len(), 344);
        assert!(enc
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/' || c == b'='));
    }

    #[test]
    fn cap_response_handles_raw_base64() {
        // raw の結果は stdout が null で本文は base64。base64 後の長さで判定する。
        let big = b64_encode(&vec![b'a'; 300]); // 400 文字
        let one = json!({
            "host": "h", "stdout": null, "stderr": null,
            "stdoutBase64": big, "stderrBase64": "",
            "stdoutTruncated": false, "stderrTruncated": false
        });
        let mut rs = vec![one.clone(), one];
        cap_response(&mut rs, 700);
        assert_eq!(rs[0]["stdoutBase64"], Value::String(big));
        assert_eq!(rs[0]["stdoutTruncated"], Value::Bool(false));
        assert_eq!(rs[1]["stdout"], Value::Null);
        assert_eq!(rs[1]["stdoutTruncated"], Value::Bool(true));
        assert_eq!(rs[1]["stderrTruncated"], Value::Bool(true));
        // 置換後はマーカーの base64（元の 400 文字より短い）。
        let replaced = rs[1]["stdoutBase64"].as_str().unwrap();
        assert_ne!(replaced, b64_encode(&vec![b'a'; 300]));
        assert_eq!(
            String::from_utf8_lossy(&b64_decode_for_test(replaced)),
            RESPONSE_BUDGET_MARKER
        );
    }

    /// テスト専用の最小 base64 デコーダ（往復検証用）。
    fn b64_decode_for_test(s: &str) -> Vec<u8> {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let val = |c: u8| -> Option<u32> { T.iter().position(|&x| x == c).map(|i| i as u32) };
        let bytes: Vec<u8> = s.bytes().filter(|&c| c != b'=').collect();
        let mut out = Vec::new();
        for chunk in bytes.chunks(4) {
            let mut n = 0u32;
            for (i, &c) in chunk.iter().enumerate() {
                n |= val(c).unwrap() << (18 - 6 * i);
            }
            out.push((n >> 16) as u8);
            if chunk.len() > 2 {
                out.push((n >> 8) as u8);
            }
            if chunk.len() > 3 {
                out.push(n as u8);
            }
        }
        out
    }

    #[test]
    fn app_args_are_not_options() {
        // args の "-s" は PsExec オプションではなく cmd の引数として末尾に残る。
        let a = argv(json!({
            "host": "127.0.0.1",
            "command": "cmd",
            "args": ["-s", "/c", "whoami"]
        }));
        assert_eq!(
            a,
            vec!["\\\\127.0.0.1", "-t", "300", "cmd", "-s", "/c", "whoami"]
        );
        assert_eq!(a.iter().filter(|x| x.as_str() == "-s").count(), 1);
    }

    #[test]
    fn host_stays_one_argv() {
        // 空白を含む host も 1 要素のまま。オプションに分割されない。
        let a = argv(json!({ "host": "127.0.0.1 -s", "command": "cmd" }));
        assert_eq!(a[0], "\\\\127.0.0.1 -s");
        assert_eq!(a.len(), 4);
        assert!(!a.iter().any(|x| x == "-s"));
    }

    #[test]
    fn command_with_spaces_is_one_argv() {
        let a = argv(json!({
            "host": "h",
            "command": "C:\\Program Files\\tool.exe",
            "args": ["a b", "c"]
        }));
        assert!(a.contains(&"C:\\Program Files\\tool.exe".to_string()));
        assert!(a.contains(&"a b".to_string()));
        assert!(!a.contains(&"a".to_string()));
    }

    #[test]
    fn env_is_one_element_per_var() {
        let a = argv(json!({
            "host": "h",
            "command": "cmd",
            "env": {"A": "1 2", "B": "x=y"}
        }));
        assert!(a.contains(&"-env".to_string()));
        assert!(a.contains(&"A=1 2".to_string()));
        assert!(a.contains(&"B=x=y".to_string()));
        assert!(!a.contains(&"A=1".to_string()));
    }

    #[test]
    fn password_path_is_separate_argv() {
        let a = build_argv(
            &json!({ "host": "h", "command": "cmd" }),
            300,
            Some("C:\\t\\p.tmp"),
            crate::encoding::EncMode::Auto,
        );
        let i = a.iter().position(|x| x == "-p@d").expect("-p@d");
        assert_eq!(a[i + 1], "C:\\t\\p.tmp");
    }

    #[test]
    fn parse_encoding_accepts_both_forms_and_sjis() {
        use crate::encoding::EncMode;
        assert_eq!(
            parse_encoding(&["--encoding".into(), "cp932".into()]).unwrap(),
            EncMode::Cp932
        );
        assert_eq!(
            parse_encoding(&["--encoding=cp932".into()]).unwrap(),
            EncMode::Cp932
        );
        assert_eq!(
            parse_encoding(&["--encoding=sjis".into()]).unwrap(),
            EncMode::Cp932
        );
        assert_eq!(
            parse_encoding(&["-encoding".into(), "raw".into()]).unwrap(),
            EncMode::Raw
        );
        assert_eq!(parse_encoding(&[]).unwrap(), EncMode::Auto);
        assert!(parse_encoding(&["--encoding=bogus".into()]).is_err());
        // 後から指定されたものが優先（先頭の --encoding も読む）。
        assert_eq!(
            parse_encoding(&[
                "--encoding".into(),
                "utf8".into(),
                "--encoding".into(),
                "cp932".into()
            ])
            .unwrap(),
            EncMode::Cp932
        );
    }

    #[test]
    fn encoding_priority_is_opts_then_cli_then_auto() {
        use crate::encoding::EncMode;
        // 既定: opts なし + CLI なし -> auto
        assert_eq!(resolve_encoding(&json!({}), EncMode::Auto).unwrap(), "auto");
        // CLI --encoding が opts より優先される（opts なし）
        assert_eq!(
            resolve_encoding(&json!({}), EncMode::Cp932).unwrap(),
            "cp932"
        );
        // JS の opts.encoding が CLI --encoding より優先される
        assert_eq!(
            resolve_encoding(&json!({"encoding": "utf8"}), EncMode::Cp932).unwrap(),
            "utf8"
        );
        // 不正な opts.encoding はエラー（CLI 既定でフォールバックしない）
        assert!(resolve_encoding(&json!({"encoding": "sjis"}), EncMode::Cp932).is_err());

        // build_argv は CLI 既定を子プロセスへ渡し、opts.encoding があれば上書きする。
        let a = build_argv(
            &json!({"host": "h", "command": "cmd"}),
            300,
            None,
            EncMode::Cp932,
        );
        let i = a
            .iter()
            .position(|x| x == "--encoding")
            .expect("--encoding");
        assert_eq!(a[i + 1], "cp932");
        let a = build_argv(
            &json!({"host": "h", "command": "cmd", "encoding": "utf8"}),
            300,
            None,
            EncMode::Cp932,
        );
        let i = a
            .iter()
            .position(|x| x == "--encoding")
            .expect("--encoding");
        assert_eq!(a[i + 1], "utf8");
        let a = build_argv(
            &json!({"host": "h", "command": "cmd"}),
            300,
            None,
            EncMode::Auto,
        );
        assert!(!a.iter().any(|x| x == "--encoding"));
    }

    #[test]
    fn parallel_is_clamped_to_cli_range() {
        let a = argv(json!({"host": "h", "command": "cmd", "parallel": 0}));
        let i = a
            .iter()
            .position(|x| x == "--parallel")
            .expect("--parallel");
        assert_eq!(a[i + 1], "1");
        let a = argv(json!({"host": "h", "command": "cmd", "parallel": 99}));
        let i = a
            .iter()
            .position(|x| x == "--parallel")
            .expect("--parallel");
        assert_eq!(a[i + 1], "16");
    }

    #[test]
    fn service_name_and_token_flags() {
        // v0.3.2: service_name / elevated / limited / background が 1 要素ずつになる。
        let a = argv(json!({
            "host": "h",
            "command": "cmd",
            "args": ["/c", "whoami"],
            "service_name": "mysvc",
            "elevated": true,
            "limited": true,
            "background": true
        }));
        let i = a.iter().position(|x| x == "-r").expect("-r");
        assert_eq!(a[i + 1], "mysvc");
        assert!(a.contains(&"-h".to_string()));
        assert!(a.contains(&"-l".to_string()));
        assert!(a.contains(&"-background".to_string()));
        // すべて command より前（アプリ引数に混ざらない）
        let ci = a.iter().position(|x| x == "cmd").unwrap();
        assert!(a.iter().position(|x| x == "-r").unwrap() < ci);
        assert_eq!(a.last().unwrap(), "whoami");
    }

    #[test]
    fn star_without_timeout_warns_first() {
        let b = format_body("*", false, 0, 1, "", "", false);
        assert!(b.starts_with("[warn]"), "warn must be the first line");
        assert!(b.lines().next().unwrap().contains("timeout_sec"));
    }

    #[test]
    fn star_with_timeout_has_no_warning() {
        let b = format_body("*", true, 0, 1, "", "", false);
        assert!(!b.contains("[warn]"));
    }

    #[test]
    fn normal_host_has_no_warning() {
        let b = format_body("srv01", false, 0, 1, "hi", "", false);
        assert!(b.starts_with("exit_code=0"));
        assert!(!b.contains("[warn]"));
    }

    #[test]
    fn leading_bom_is_stripped() {
        let ctx = Ctx {
            allow: None,
            elevated: true,
            eof: Arc::new(AtomicBool::new(false)),
            limits: crate::jsengine::Limits::default(),
            render: crate::diag::RenderConfig::resolve(
                &crate::diag::RenderOptions::default(),
                false,
                None,
            ),
            no_progress: false,
            default_encoding: crate::encoding::EncMode::Auto,
        };
        let line = "\u{feff}{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}";
        let (v, _) = handle(line, &ctx).expect("response");
        assert_eq!(v["id"], 7);
        assert!(v.get("error").is_none(), "BOM must not cause a parse error");
    }

    #[test]
    fn options_precede_command() {
        let a = argv(json!({
            "host": "h",
            "command": "cmd",
            "system": true,
            "detached": true,
            "working_dir": "C:\\Windows",
            "priority": "high",
            "connect_timeout_sec": 3
        }));
        let cmd_at = a.iter().position(|x| x == "cmd").unwrap();
        for opt in ["-s", "-d", "-w", "-high", "-n"] {
            let at = a.iter().position(|x| x == opt).unwrap();
            assert!(at < cmd_at, "{} should precede command", opt);
        }
        assert_eq!(a.last().unwrap(), "cmd");
    }

    fn test_ctx() -> Ctx {
        Ctx {
            allow: None,
            elevated: true,
            eof: Arc::new(AtomicBool::new(false)),
            limits: crate::jsengine::Limits::default(),
            render: crate::diag::RenderConfig::resolve(
                &crate::diag::RenderOptions::default(),
                false,
                None,
            ),
            no_progress: false,
            default_encoding: crate::encoding::EncMode::Auto,
        }
    }

    #[test]
    fn allow_host_star_is_not_a_bypass() {
        let only_loopback = Some(vec!["127.0.0.1".to_string()]);
        assert!(host_allowed("127.0.0.1", &only_loopback));
        assert!(!host_allowed("*", &only_loopback));
        assert!(!host_allowed("127.0.0.1,other", &only_loopback));
        let all = Some(vec!["*".to_string()]);
        assert!(host_allowed("*", &all));
        assert!(host_allowed("srv01", &all));
    }

    #[test]
    fn allow_host_matching_is_normalized() {
        let allow = Some(vec!["srv*".to_string()]);
        assert!(host_allowed("\\\\SRV01", &allow));
        assert!(host_allowed(" SRV01 ", &allow));
        assert!(!host_allowed("other", &allow));
    }

    #[test]
    fn valid_run_host_accepts_lists_and_star() {
        assert!(valid_run_host("127.0.0.1"));
        assert!(valid_run_host("127.0.0.1,127.0.0.1"));
        assert!(valid_run_host("srv01,srv02"));
        assert!(valid_run_host("*"));
        assert!(valid_run_host("*,a"));
        assert!(!valid_run_host(""));
        assert!(!valid_run_host("a,"));
        assert!(!valid_run_host("bad host"));
        assert!(!valid_run_host("*foo"));
    }

    #[test]
    fn interactive_is_validated() {
        assert!(validate_interactive(&json!({})).is_ok());
        assert!(validate_interactive(&json!({"interactive": true})).is_ok());
        assert!(validate_interactive(&json!({"interactive": false})).is_ok());
        assert!(validate_interactive(&json!({"interactive": 0})).is_ok());
        assert!(validate_interactive(&json!({"interactive": 42})).is_ok());
        assert!(validate_interactive(&json!({"interactive": 1.5})).is_err());
        assert!(validate_interactive(&json!({"interactive": -1})).is_err());
        assert!(validate_interactive(&json!({"interactive": "1"})).is_err());
        assert!(validate_interactive(&json!({"interactive": 2147483648u32})).is_err());
    }

    #[test]
    fn run_json_rejects_invalid_host_characters() {
        let r = run_json(
            &json!({"host": "host,other", "command": "cmd"}),
            &None,
            false,
            None,
            crate::encoding::EncMode::Auto,
        );
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap_or("").contains("invalid host"));
    }

    #[test]
    fn parse_allow_hosts_rejects_missing_and_supports_inline() {
        assert_eq!(parse_allow_hosts(&[]).unwrap(), None);
        assert_eq!(
            parse_allow_hosts(&["--allow-host".into(), "srv*".into()]).unwrap(),
            Some(vec!["srv*".to_string()])
        );
        assert_eq!(
            parse_allow_hosts(&["--allow-host=srv*".into()]).unwrap(),
            Some(vec!["srv*".to_string()])
        );
        assert!(parse_allow_hosts(&["--allow-host".into()]).is_err());
        assert!(parse_allow_hosts(&["--allow-host=".into()]).is_err());
    }

    #[test]
    fn stdin_script_read_is_bounded() {
        let ok = read_all_limited(std::io::Cursor::new(b"abc".to_vec()), 3).unwrap();
        assert_eq!(ok, b"abc");
        let err = read_all_limited(std::io::Cursor::new(b"abcd".to_vec()), 3).unwrap_err();
        assert_eq!(err.0, "too_large");
    }

    #[test]
    fn stdin_line_limit_accepts_limit_and_recovers_after_oversize() {
        let data = b"abc\r\n0123456789\nnext\n";
        let mut r = std::io::Cursor::new(&data[..]);
        match next_stdin_event(&mut r, 5).unwrap() {
            Some(StdinEvent::Line(s)) => assert_eq!(s, "abc"),
            _ => panic!("expected first line"),
        }
        assert!(matches!(
            next_stdin_event(&mut r, 5).unwrap(),
            Some(StdinEvent::TooLarge)
        ));
        match next_stdin_event(&mut r, 5).unwrap() {
            Some(StdinEvent::Line(s)) => assert_eq!(s, "next"),
            _ => panic!("expected line after oversized line"),
        }
        assert!(next_stdin_event(&mut r, 5).unwrap().is_none());
    }

    #[test]
    fn stdin_line_limit_rejects_unterminated_oversized_line() {
        let mut r = std::io::Cursor::new(&b"abcdef"[..]);
        assert!(matches!(
            next_stdin_event(&mut r, 4).unwrap(),
            Some(StdinEvent::TooLarge)
        ));
        assert!(next_stdin_event(&mut r, 4).unwrap().is_none());
    }

    #[test]
    fn jsonrpc_notifications_get_no_response() {
        let ctx = test_ctx();
        assert!(handle(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &ctx
        )
        .is_none());
        assert!(handle(
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#,
            &ctx
        )
        .is_none());
        assert!(handle(r#"{"jsonrpc":"2.0","method":"ping"}"#, &ctx).is_none());
        let (v, _) = handle(r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#, &ctx)
            .expect("ping with id must get a response");
        assert_eq!(v["id"], 9);
        assert!(v.get("result").is_some());
    }
}

#[cfg(test)]
mod temp_password_tests {
    use super::*;

    /// ファイルの DACL の ACE 数と先頭 ACE のマスクを返す。
    fn ace_count_and_mask(path: &std::path::Path) -> (u32, u32) {
        use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
        use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
        use windows_sys::Win32::Security::{
            GetAce, ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION,
        };
        unsafe {
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut sd = std::ptr::null_mut();
            let wide = crate::win::Wide::new(&path.to_string_lossy());
            let rc = GetNamedSecurityInfoW(
                wide.pcwstr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            );
            assert_eq!(rc, ERROR_SUCCESS, "GetNamedSecurityInfoW rc={}", rc);
            let mut count = 0u32;
            let mut mask = 0u32;
            loop {
                let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
                if GetAce(dacl, count, &mut ace) == 0 {
                    break;
                }
                if count == 0 {
                    mask = (*(ace as *const ACCESS_ALLOWED_ACE)).Mask;
                }
                count += 1;
            }
            LocalFree(sd);
            (count, mask)
        }
    }

    #[test]
    fn temp_password_is_owner_only_in_localappdata() {
        let t = write_temp_password("secret").unwrap();
        let path = t.path.clone();
        assert!(path.exists());
        // `%LOCALAPPDATA%\Temp` に作られる
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            let expected = std::path::PathBuf::from(base).join("Temp");
            assert_eq!(path.parent().unwrap(), expected.as_path());
        }
        // DACL は 1 ACE のみ、フルアクセス（= 所有者だけ）
        let (count, mask) = ace_count_and_mask(&path);
        assert_eq!(count, 1, "DACL should have exactly one ACE");
        assert_eq!(mask, 0x001F_01FF, "ACE should be FILE_ALL_ACCESS");
        // drop で残骸を消す
        drop(t);
        assert!(!path.exists(), "temp file must be removed on drop");
    }

    #[test]
    fn clamped_timeout_maps_to_14() {
        use crate::error::{EXIT_MCP_TIMEOUT, EXIT_TIMEOUT};
        // クランプ由来の時間切れは -14。
        assert_eq!(map_clamped_exit(true, EXIT_TIMEOUT), EXIT_MCP_TIMEOUT);
        // クランプしていない -10 は「子自身の -t 超過」なので残す。
        assert_eq!(map_clamped_exit(false, EXIT_TIMEOUT), EXIT_TIMEOUT);
        // それ以外のコードは触らない。
        assert_eq!(map_clamped_exit(true, 0), 0);
        assert_eq!(map_clamped_exit(true, -9), -9);
    }

    #[test]
    fn hosts_normalize_strips_dedupes_sorts() {
        let list = vec![
            "\\\\Srv02".to_string(),
            "srv01".to_string(),
            " SRV01 ".to_string(),
            String::new(),
            "\\\\srv03".to_string(),
        ];
        assert_eq!(
            normalize_hosts_js(&list),
            vec![
                "srv01".to_string(),
                "Srv02".to_string(),
                "srv03".to_string()
            ]
        );
    }

    #[test]
    fn hosts_limit_truncates_and_reports_total() {
        let e = crate::client::HostEnum {
            hosts: (0..5).map(|i| format!("h{}", i)).collect(),
            partial: None,
        };
        let v = hosts_result(&e, 2);
        assert_eq!(v["hosts"].as_array().unwrap().len(), 2);
        assert_eq!(v["total"], json!(5), "total is the count before truncation");
        assert_eq!(v["truncated"], json!(true));
        assert_eq!(
            v["partial"],
            json!(false),
            "limit truncation is not partial"
        );
        assert_eq!(v["enumError"], json!(null));
        // limit 0 は無制限
        let v0 = hosts_result(&e, 0);
        assert_eq!(v0["hosts"].as_array().unwrap().len(), 5);
        assert_eq!(v0["total"], json!(5));
        assert_eq!(v0["truncated"], json!(false));
        assert_eq!(v0["partial"], json!(false));
    }

    #[test]
    fn hosts_partial_reports_enum_error() {
        let e = crate::client::HostEnum {
            hosts: vec!["a".to_string()],
            partial: Some(crate::client::HostEnumError::Win32 {
                context: "NetQueryDisplayInformation",
                code: 1234,
                message: "列挙が途中で中断しました（部分結果）",
            }),
        };
        let v = hosts_result(&e, 0);
        assert_eq!(v["partial"], json!(true));
        assert_eq!(v["truncated"], json!(false));
        assert_eq!(
            v["enumError"]["context"],
            json!("NetQueryDisplayInformation")
        );
        assert_eq!(v["enumError"]["win32"], json!(1234));
    }

    #[test]
    fn hosts_limit_type_is_validated() {
        assert_eq!(parse_limit(&json!({})).unwrap(), 0);
        assert_eq!(parse_limit(&json!({"limit": 3})).unwrap(), 3);
        assert_eq!(parse_limit(&json!({"limit": 0})).unwrap(), 0);
        assert_eq!(parse_limit(&json!({"limit": null})).unwrap(), 0);
        assert_eq!(
            parse_limit(&json!({"limit": -1})).unwrap_err()["name"],
            json!("TypeError")
        );
        assert_eq!(
            parse_limit(&json!({"limit": 1.5})).unwrap_err()["code"],
            json!("type")
        );
        assert_eq!(
            parse_limit(&json!({"limit": "2"})).unwrap_err()["code"],
            json!("type")
        );
    }

    #[test]
    fn hosts_rejects_encoding() {
        let cache = std::sync::Mutex::new(None);
        let e = hosts_json(&json!({"encoding": "cp932"}), &cache, None).unwrap_err();
        assert_eq!(e["code"], json!("type"));
        assert_eq!(e["name"], json!("TypeError"));
        // 列挙は走らず即座に拒否される（DC が無くても同じ結果）。
        let e = hosts_json(&json!({"encoding": "auto", "limit": 5}), &cache, None).unwrap_err();
        assert_eq!(e["code"], json!("type"));
    }

    #[test]
    fn results_accum_limits_and_counts_omitted() {
        let value = json!({
            "host": "127.0.0.1",
            "ok": true,
            "stdout": "x".repeat(400),
            "stderr": "",
        });
        let size = serde_json::to_string(&value).unwrap().len();
        let limit = size * 2 + 8;
        let mut acc = ResultsAccum::default();
        for _ in 0..5 {
            acc.push_with_limit(value.clone(), limit);
        }
        assert_eq!(acc.items.len(), 2);
        assert_eq!(acc.omitted, 3);
        assert!(acc.total <= limit, "total={} limit={}", acc.total, limit);
    }
}
