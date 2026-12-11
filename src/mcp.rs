//! MCP サーバ（JSON-RPC 2.0 over stdio）。
//!
//! 設計方針: 自分の CLI を子プロセスとして呼ぶ。ライブラリは直接叩かない。
//! stdout には JSON-RPC 以外を一切書かない（診断は stderr）。

use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;

use serde_json::{json, Value};

/// 非昇格時のメッセージ（stderr と tools/call の両方で使う）。
const ELEVATION_MSG: &str =
    "昇格されていません。MCP クライアントを管理者として起動してください（ADMIN$ 書き込みと SCM 接続に必要）";

const BASE_INSTRUCTIONS: &str = "資格情報は `cred set <name>` で登録し、ツール引数の `profile` で参照します（`user` も指定）。パスワードを引数に直接書かないでください。";

/// 1 リクエストの処理に必要な文脈。
struct Ctx {
    allow: Option<Vec<String>>,
    elevated: bool,
    /// stdin が閉じられた（クライアント切断）。実行中の子を止めるために見る。
    eof: Arc<AtomicBool>,
}

/// `psexec_rs mcp [--allow-host <glob>...]`。
pub fn main(args: &[String]) -> i32 {
    // stdin は読み取りスレッドだけが触る。行はキューへ、EOF はフラグへ。
    // メインループが実行中でも切断を検出できるようにするため。
    let (tx, rx) = mpsc::channel::<String>();
    let eof = Arc::new(AtomicBool::new(false));
    {
        let eof = Arc::clone(&eof);
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            eof.store(true, Ordering::SeqCst);
        });
    }

    let ctx = Ctx {
        allow: parse_allow_hosts(args),
        elevated: crate::win::is_admin(),
        eof,
    };
    if !ctx.elevated {
        eprintln!("{}", ELEVATION_MSG);
    }
    eprintln!("[mcp] ready");

    let mut out = std::io::stdout();
    while let Ok(line) = rx.recv() {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(resp) = handle(&line, &ctx) {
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

fn handle(line: &str, ctx: &Ctx) -> Option<Value> {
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
            let instructions = if ctx.elevated {
                BASE_INSTRUCTIONS.to_string()
            } else {
                format!("【昇格が必要】{}\n{}", ELEVATION_MSG, BASE_INSTRUCTIONS)
            };
            Some(ok(
                id,
                json!({
                    "protocolVersion": pv,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "psexec_rs", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": instructions
                }),
            ))
        }
        // 通知（id 無し）なので応答しない
        "notifications/initialized" => None,
        "ping" => Some(ok(id, json!({}))),
        "tools/list" => Some(ok(id, json!({"tools": tool_defs()}))),
        "tools/call" => Some(tools_call(id, &v, ctx)),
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

/// 出力の上限（256KB）。
const MAX_OUTPUT: usize = 256 * 1024;

fn tools_call(id: Value, v: &Value, ctx: &Ctx) -> Value {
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
        "psexec_run" => tool_run(id, &args, ctx),
        "psexec_list_hosts" => tool_list_hosts(id),
        _ => ok(id, tool_err_text(&format!("unknown tool: {}", name))),
    }
}

/// `psexec_list_hosts`: `\\*` の列挙だけを行い、改行区切りで返す。実行はしない。
fn tool_list_hosts(id: Value) -> Value {
    match crate::client::enumerate_hosts() {
        Ok(list) => ok(id, json!({"content": [{"type": "text", "text": list.join("\n")}]})),
        Err(e) => ok(id, tool_err_text(&format!("列挙できませんでした: {}", e))),
    }
}

fn tool_err_text(text: &str) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": true})
}

fn tool_run(id: Value, args: &Value, ctx: &Ctx) -> Value {
    let host = args.get("host").and_then(|v| v.as_str()).unwrap_or("");
    let command = args.get("command").and_then(|v| v.as_str()).unwrap_or("");
    if host.is_empty() || command.is_empty() {
        return ok(id, tool_err_text("host と command は必須です"));
    }
    // 非昇格なら子を起動しない（ADMIN$ 書き込みと SCM 接続ができない）
    if !ctx.elevated {
        return ok(id, tool_err_text(ELEVATION_MSG));
    }
    if !host_allowed(host, &ctx.allow) {
        return ok(
            id,
            tool_err_text(&format!("host '{}' は許可されていません（--allow-host）", host)),
        );
    }

    // タイムアウト（既定 300、上限 3600）
    let explicit_timeout = args.get("timeout_sec").and_then(|v| v.as_u64());
    let mut timeout = explicit_timeout.unwrap_or(300);
    if timeout == 0 {
        timeout = 300;
    }
    if timeout > 3600 {
        eprintln!("[mcp] timeout_sec {} を 3600 にクランプしました", timeout);
        timeout = 3600;
    }

    let mut argv: Vec<String> = vec![format!("\\\\{}", host)];
    if args.get("system").and_then(|v| v.as_bool()).unwrap_or(false) {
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
    if args.get("detached").and_then(|v| v.as_bool()).unwrap_or(false) {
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
    if args.get("no_profile").and_then(|v| v.as_bool()).unwrap_or(false) {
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
    // password 直指定時のみ一時ファイルへ書き、-p@d で渡す（argv に載せない）
    if let Some(pw) = args.get("password").and_then(|v| v.as_str()) {
        match write_temp_password(pw) {
            Ok(path) => {
                argv.push("-p@d".into());
                argv.push(path);
            }
            Err(e) => {
                return ok(id, tool_err_text(&format!("一時ファイルを作成できません: {}", e)))
            }
        }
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

    // stdout/stderr はパイプが詰まらないよう別スレッドで読み切る。
    let so_thread = child.stdout.take().map(read_all_thread);
    let se_thread = child.stderr.take().map(read_all_thread);

    // stdin が閉じられたら（クライアント切断）子を終了させる。
    // 放置すると -t までサービスと子が残る。
    let mut aborted = false;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) => {
                if ctx.eof.load(Ordering::SeqCst) {
                    aborted = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break -1;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => {
                eprintln!("[mcp] 子プロセスの状態を取得できません: {}", e);
                let _ = child.kill();
                let _ = child.wait();
                aborted = true;
                break -1;
            }
        }
    };
    let dur = start.elapsed().as_millis();

    let so_b = so_thread
        .map(|t| t.join().unwrap_or_default())
        .unwrap_or_default();
    let se_b = se_thread
        .map(|t| t.join().unwrap_or_default())
        .unwrap_or_default();
    let mut so = String::from_utf8_lossy(&so_b).into_owned();
    let mut se = String::from_utf8_lossy(&se_b).into_owned();
    if aborted {
        eprintln!("[mcp] stdin が閉じられたため子プロセスを停止しました");
        if !se.is_empty() && !se.ends_with('\n') {
            se.push('\n');
        }
        se.push_str("[mcp] クライアントの stdin が閉じられたため子プロセスを停止しました");
    }
    let so_tr = truncate(&mut so);
    let se_tr = truncate(&mut se);

    let mut body = format!(
        "exit_code={}\nduration_ms={}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        code, dur, so, se
    );
    if host.contains('*') && explicit_timeout.is_none() {
        body.push_str(
            "\n[warn] host に * を指定しています。全ホストに流れるため timeout_sec を明示してください",
        );
    }
    if so_tr || se_tr {
        body.push_str("\n[note] 出力は 256KB で切り詰めました");
    }
    let mut res = json!({"content": [{"type": "text", "text": body}]});
    if code < 0 {
        res["isError"] = json!(true);
    }
    ok(id, res)
}

/// パイプを最後まで読み、バイト列を返すスレッドを立てる。
fn read_all_thread<R: std::io::Read + Send + 'static>(mut r: R) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = r.read_to_end(&mut buf);
        buf
    })
}

/// 256KB を超えていたら切って印を付ける。切ったら true。
fn truncate(s: &mut String) -> bool {
    if s.len() <= MAX_OUTPUT {
        return false;
    }
    let cut = s.len() - MAX_OUTPUT;
    let mut end = MAX_OUTPUT;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s.push_str(&format!("\n[... truncated {} bytes]", cut));
    true
}

/// パスワードを一時ファイルに書き、そのパスを返す（`-p@d` で読ませて消す）。
fn write_temp_password(pw: &str) -> std::io::Result<String> {
    let dir = std::env::temp_dir();
    let name = format!("psexec_rs_pw_{}.tmp", rand::random::<u64>());
    let path = dir.join(name);
    std::fs::write(&path, pw)?;
    Ok(path.to_string_lossy().into_owned())
}

/// `--allow-host` の検査。未指定なら全許可、`*` は許可。
fn host_allowed(host: &str, allow: &Option<Vec<String>>) -> bool {
    let Some(pats) = allow else { return true };
    for h in host.split(',') {
        let h = h.trim().trim_start_matches('\\');
        if h == "*" {
            continue;
        }
        if !pats.iter().any(|p| glob_match(p, h)) {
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
