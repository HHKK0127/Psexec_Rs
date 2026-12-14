//! Code Mode（`execute` ツール）の JavaScript エンジン境界。
//!
//! エンジン（現行: `rquickjs` = QuickJS）はこのモジュールに閉じ込める。
//! 差し替え時（例: `boa`）はここだけを直す。上位（`mcp.rs`）はエンジンの API を知らない。
//!
//! **同期のみ。** プロミスとイベントループは持ち込まない。
//!
//! スクリプトから見えるのは `psexec.*` と `console.log/warn/error` だけ。FS・ネットワーク・
//! `eval` 経由の外部コード取得は与えない。`psexec.*` の実体は [`PsexecApi`] を
//! 実装した側（`mcp.rs`）が持ち、ここはその呼び出しだけを行う。
//!
//! 暴走（無限ループ・再帰爆発・確保爆発・ログ爆発・巨大戻り値）は、**プロセスを殺さずに**
//! [`JsError`]（`code` 付き）として返す。Runtime/Context は**リクエストごとに作り直す**。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::Value;

/// JS 実行スレッドのスタック。QuickJS の `set_max_stack_size`（既定 2 MiB）より
/// 十分大きく取り、ホスト側のスタックで先に落ちないようにする。
const THREAD_STACK: usize = 8 * 1024 * 1024;

/// スクリプト全体の締切。割り込みハンドラとホスト呼び出し（`run` / `hosts` / `runAll`）で
/// 同じ値を見る。`u64::MAX` は「未設定（無制限）」。
#[derive(Clone)]
pub struct Deadline {
    start: std::time::Instant,
    limit_ms: Arc<AtomicU64>,
}

impl Deadline {
    pub fn new() -> Self {
        Deadline {
            start: std::time::Instant::now(),
            limit_ms: Arc::new(AtomicU64::new(u64::MAX)),
        }
    }

    /// 締切を設定する（スクリプトの実行開始時に呼ぶ）。
    pub fn set(&self, ms: u64) {
        self.limit_ms.store(ms.max(1), Ordering::Relaxed);
    }

    /// 締切を解除する（実行終了時に呼ぶ。次の実行へ持ち越さない）。
    pub fn clear(&self) {
        self.limit_ms.store(u64::MAX, Ordering::Relaxed);
    }

    /// 残り時間（ミリ秒）。`None` は無制限。
    pub fn remaining_ms(&self) -> Option<u64> {
        let limit = self.limit_ms.load(Ordering::Relaxed);
        if limit == u64::MAX {
            return None;
        }
        let elapsed = self.start.elapsed().as_millis() as u64;
        Some(limit.saturating_sub(elapsed))
    }

    /// 締切を過ぎたか（割り込みハンドラ用）。
    pub fn expired(&self) -> bool {
        matches!(self.remaining_ms(), Some(0))
    }
}

impl Default for Deadline {
    fn default() -> Self {
        Self::new()
    }
}

/// `execute` から見える `psexec.*` の実体。エンジンから呼ばれる。
///
/// 実装は JS 実行スレッドへ `Arc` で渡すため `Send + Sync` を要求する。
pub trait PsexecApi: Send + Sync {
    /// `psexec.run(opts)`。`opts` は JSON オブジェクト。
    /// 戻り値はそのまま JS の値になる（`ok` / `exitCode` / `stdout` / `stderr` など）。
    /// `dl` はスクリプト全体の締切（残時間で `timeout_sec` をクランプする）。
    fn run(&self, opts: &Value, dl: &Deadline) -> Value;

    /// `psexec.runAll(hosts, opts)`。結果は**入力順**。
    /// 既定は逐次。並列にしたい実装は上書きする（`opts.parallel`）。
    fn run_all(&self, hosts: &[String], opts: &Value, dl: &Deadline) -> Vec<Value> {
        hosts
            .iter()
            .map(|h| {
                let mut o = opts.clone();
                if let Some(obj) = o.as_object_mut() {
                    obj.insert("host".to_string(), Value::String(h.clone()));
                }
                self.run(&o, dl)
            })
            .collect()
    }

    /// `psexec.hosts(opts)`。成功時は `{hosts, total, truncated, partial, enum_error}`。
    /// 失敗時は `Err(<throw する値>)`（`win32` / `timeout` / `TypeError`）。
    fn hosts(&self, _opts: &Value, _dl: &Deadline) -> Result<Value, Value> {
        Ok(serde_json::json!({
            "hosts": [], "total": 0, "truncated": false,
            "partial": false, "enum_error": null
        }))
    }
}

/// 実行の上限。`--mcp-*` で上書きできる（起動時に検証）。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// JS の実行時間（ミリ秒）。JS の実行開始から測る。
    pub time_ms: u64,
    /// JS ヒープの上限（バイト）。0 なら無制限（`set_memory_limit` を呼ばない）。
    pub memory_bytes: usize,
    /// スタックの上限（バイト）。
    pub stack_bytes: usize,
    /// `console.*` の最大件数。超えた分は捨てる。
    pub max_logs: usize,
    /// `console.*` 1 件の最大バイト数（超えたら切って `…`）。
    pub max_log_bytes: usize,
    /// `console.*` の合計バイト数の上限。
    pub max_logs_total: usize,
    /// 戻り値（シリアライズ後）の上限。超えたら切る。
    pub max_body: usize,
    /// 入力スクリプトの上限。超えたら実行前に弾く。
    pub max_code: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            time_ms: 30_000,
            memory_bytes: 64 * 1024 * 1024,
            stack_bytes: 2 * 1024 * 1024,
            max_logs: 1000,
            max_log_bytes: 4096,
            max_logs_total: 262_144,
            max_body: 1_048_576,
            max_code: 262_144,
        }
    }
}

/// 実行結果。
#[derive(Debug, Default)]
pub struct Outcome {
    /// スクリプト最後の式（JSON 化）。`undefined` は `null` にする。
    pub value: Value,
    /// `console.*` の出力。
    pub logs: Vec<String>,
    /// ログを切った（1 件の切り詰め、または件数/合計超過で捨てた）なら true。
    pub logs_truncated: bool,
    /// 件数/合計超過で捨てたログの件数。
    pub logs_dropped: usize,
    /// 戻り値を `max_body` で切ったなら true。
    pub result_truncated: bool,
}

/// 実行エラー。`code` は `timeout` / `oom` / `stack` / `too_large` / `syntax` / `exception`。
#[derive(Debug)]
pub struct JsError {
    pub code: String,
    pub message: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl JsError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        JsError {
            code: code.to_string(),
            message: message.into(),
            line: None,
            column: None,
        }
    }
}

impl std::fmt::Display for JsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)?;
        match (self.line, self.column) {
            (Some(l), Some(c)) => write!(f, " (line {}, column {})", l, c),
            (Some(l), None) => write!(f, " (line {})", l),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for JsError {}

/// `console.*` のバッファ。上限を超えたら切る/捨てる。
#[derive(Default)]
struct LogBuf {
    logs: Vec<String>,
    dropped: usize,
    truncated: bool,
    total_bytes: usize,
}

impl LogBuf {
    fn push(&mut self, mut s: String, limits: &Limits) {
        if self.logs.len() >= limits.max_logs {
            self.dropped += 1;
            return;
        }
        if s.len() > limits.max_log_bytes {
            let mut end = limits.max_log_bytes;
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
            s.truncate(end);
            s.push('…');
            self.truncated = true;
        }
        if self.total_bytes + s.len() > limits.max_logs_total {
            self.dropped += 1;
            return;
        }
        self.total_bytes += s.len();
        self.logs.push(s);
    }
}

/// スクリプトを同期実行し、最後の式とログを返す。
pub fn run(script: &str, limits: &Limits, api: Arc<dyn PsexecApi>) -> Result<Outcome, JsError> {
    // 入力の大きさは実行前に見る（巨大な code を engine に渡さない）。
    if script.len() > limits.max_code {
        return Err(JsError::new(
            "too_large",
            format!(
                "script is too large: {} bytes (limit {})",
                script.len(),
                limits.max_code
            ),
        ));
    }

    let script = script.to_string();
    let limits = *limits;
    // Runtime/Context は専用スレッド（スタック 8 MiB）の内側で生成・実行・drop する。
    std::thread::Builder::new()
        .name("code-mode".to_string())
        .stack_size(THREAD_STACK)
        .spawn(move || run_inner(&script, &limits, api))
        .map_err(|e| JsError::new("exception", format!("thread: {}", e)))?
        .join()
        .unwrap_or_else(|_| Err(JsError::new("exception", "js thread panicked")))
}

/// 実行スレッドの本体。
fn run_inner(script: &str, limits: &Limits, api: Arc<dyn PsexecApi>) -> Result<Outcome, JsError> {
    let rt = rquickjs::Runtime::new()
        .map_err(|e| JsError::new("exception", format!("engine init: {}", e)))?;
    // 0 は無制限の意図なので、`set_memory_limit(0)` の挙動（実装依存）に頼らず呼ばない。
    if limits.memory_bytes > 0 {
        rt.set_memory_limit(limits.memory_bytes);
    }
    if limits.stack_bytes > 0 {
        rt.set_max_stack_size(limits.stack_bytes);
    }

    // 割り込みハンドラは `Context::full` の**前**に付ける（`ctx.with` の中で付けると
    // Runtime 内部の RefCell を再入 borrow して panic する）。締切は `Deadline` で
    // 一元管理し、ホスト呼び出し（`psexec.run` 等）も同じ値を見る。
    let dl = Deadline::new();
    {
        let d = dl.clone();
        rt.set_interrupt_handler(Some(Box::new(move || d.expired())));
    }

    let ctx = rquickjs::Context::full(&rt)
        .map_err(|e| JsError::new("exception", format!("context init: {}", e)))?;

    let logs: Rc<RefCell<LogBuf>> = Rc::new(RefCell::new(LogBuf::default()));
    let result = ctx.with(|ctx| {
        install_console(&ctx, &logs, limits)?;
        install_psexec(&ctx, api, limits, &dl)?;
        // 例外の name/message を取り出す関数は**実行前にコンパイル**しておく。
        // OOM 後に eval すると、その eval 自体が確保に失敗して message が取れない。
        let msg_fn: rquickjs::Function = ctx.eval(MSG_FN_SRC).map_err(js_err)?;

        // JS の実行開始時に締切を設定する（ホスト側の準備時間を含めない）。
        dl.set(limits.time_ms);
        let outcome = run_script(&ctx, script, limits, &dl, &msg_fn);
        dl.clear();
        outcome
    });

    // 応答前に必ず外す（次の実行に持ち越さない）。
    rt.set_interrupt_handler(None);

    let mut outcome = result?;
    let (logs, truncated, dropped) = {
        let b = logs.borrow();
        (b.logs.clone(), b.truncated || b.dropped > 0, b.dropped)
    };
    outcome.logs = logs;
    outcome.logs_truncated = truncated;
    outcome.logs_dropped = dropped;
    Ok(outcome)
}

/// 実際の評価。上限超過は `JsError` に分類して返す。
fn run_script<'js>(
    ctx: &rquickjs::Ctx<'js>,
    script: &str,
    limits: &Limits,
    dl: &Deadline,
    msg_fn: &rquickjs::Function<'js>,
) -> Result<Outcome, JsError> {
    let mem_limited = limits.memory_bytes > 0;
    let v: rquickjs::Value = ctx
        .eval(script.as_bytes())
        .map_err(|e| classify(ctx, e, dl.expired(), msg_fn, mem_limited))?;
    let value = if v.is_undefined() {
        Value::Null
    } else {
        let stringify: rquickjs::Function = ctx
            .eval("(v) => JSON.stringify(v)")
            .map_err(|e| classify(ctx, e, dl.expired(), msg_fn, mem_limited))?;
        let s: String = stringify
            .call((v,))
            .map_err(|e| classify(ctx, e, dl.expired(), msg_fn, mem_limited))?;
        serde_json::from_str(&s).unwrap_or(Value::Null)
    };
    let (value, result_truncated) = cap_value(value, limits.max_body);
    Ok(Outcome {
        value,
        logs: Vec::new(),
        logs_truncated: false,
        logs_dropped: 0,
        result_truncated,
    })
}

/// 戻り値のシリアライズが `max_body` を超えたら、UTF-8 境界で切って文字列にする。
fn cap_value(value: Value, max_body: usize) -> (Value, bool) {
    let s = serde_json::to_string(&value).unwrap_or_else(|_| "null".to_string());
    if s.len() <= max_body {
        return (value, false);
    }
    let mut end = max_body;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (Value::String(s[..end].to_string()), true)
}

/// `console.log/warn/error` を `logs` に溜める。子の出力（`psexec.run` の stdout）とは混ぜない。
fn install_console<'js>(
    ctx: &rquickjs::Ctx<'js>,
    logs: &Rc<RefCell<LogBuf>>,
    limits: &Limits,
) -> Result<(), JsError> {
    let console = rquickjs::Object::new(ctx.clone()).map_err(js_err)?;
    for name in ["log", "warn", "error"] {
        let logs = logs.clone();
        let limits = *limits;
        // 注意: クロージャに JS の値（Function 等）を持たせると、それが JS 側に保持されて
        // 循環参照になり、ランタイム破棄時に `list_empty(&rt->gc_obj_list)` で落ちる。
        // 必要な JS 関数は呼び出しごとにグローバルから取る。
        let f = rquickjs::Function::new(
            ctx.clone(),
            move |ctx: rquickjs::Ctx<'js>,
                  args: rquickjs::function::Rest<rquickjs::Value<'js>>| {
                let string_fn: rquickjs::Function = match ctx.globals().get("String") {
                    Ok(f) => f,
                    Err(_) => return,
                };
                let parts: Vec<String> = args
                    .0
                    .into_iter()
                    .map(|a| {
                        string_fn
                            .call::<_, String>((a,))
                            .unwrap_or_else(|_| "[unserializable]".into())
                    })
                    .collect();
                logs.borrow_mut().push(parts.join(" "), &limits);
            },
        )
        .map_err(js_err)?;
        console.set(name, f).map_err(js_err)?;
    }
    ctx.globals().set("console", console).map_err(js_err)?;
    Ok(())
}

/// `psexec.run` / `psexec.runAll` / `psexec.hosts` / `psexec.limits` を生やす。
fn install_psexec<'js>(
    ctx: &rquickjs::Ctx<'js>,
    api: Arc<dyn PsexecApi>,
    limits: &Limits,
    dl: &Deadline,
) -> Result<(), JsError> {
    let psexec = rquickjs::Object::new(ctx.clone()).map_err(js_err)?;

    let api_run = api.clone();
    let dl_run = dl.clone();
    let run = rquickjs::Function::new(
        ctx.clone(),
        move |ctx: rquickjs::Ctx<'js>,
              opts: rquickjs::Value<'js>|
              -> Result<rquickjs::Value<'js>, rquickjs::Error> {
            let json = js_to_json(&ctx, opts)?;
            let result = api_run.run(&json, &dl_run);
            json_to_js(&ctx, &result)
        },
    )
    .map_err(js_err)?;
    psexec.set("run", run).map_err(js_err)?;

    let api_all = api.clone();
    let dl_all = dl.clone();
    let run_all = rquickjs::Function::new(
        ctx.clone(),
        move |ctx: rquickjs::Ctx<'js>,
              hosts: rquickjs::Value<'js>,
              opts: rquickjs::Value<'js>|
              -> Result<rquickjs::Value<'js>, rquickjs::Error> {
            let hosts_json = js_to_json(&ctx, hosts)?;
            let host_list: Vec<String> = hosts_json
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let mut opts_json = js_to_json(&ctx, opts)?;
            if !opts_json.is_object() {
                opts_json = Value::Object(serde_json::Map::new());
            }
            let results = api_all.run_all(&host_list, &opts_json, &dl_all);
            json_to_js(&ctx, &Value::Array(results))
        },
    )
    .map_err(js_err)?;
    psexec.set("runAll", run_all).map_err(js_err)?;

    let api_hosts = api.clone();
    let dl_hosts = dl.clone();
    let hosts_fn = rquickjs::Function::new(
        ctx.clone(),
        move |ctx: rquickjs::Ctx<'js>,
              args: rquickjs::function::Rest<rquickjs::Value<'js>>|
              -> Result<rquickjs::Value<'js>, rquickjs::Error> {
            // `psexec.hosts(opts?)`。第2引数以降は受け付けない（`Rest` にした時点で
            // 引数検証はホスト側の責務になる）。
            if args.0.len() > 1 {
                let e = throw_type_error(&ctx, "psexec.hosts takes at most 1 argument")?;
                return Err(ctx.throw(e));
            }
            let opts_json = match args.0.into_iter().next() {
                None => Value::Object(serde_json::Map::new()),
                Some(v) => {
                    let j = js_to_json(&ctx, v)?;
                    if j.is_null() {
                        // `undefined` / `null` は空 opts
                        Value::Object(serde_json::Map::new())
                    } else if j.is_object() {
                        j
                    } else {
                        let e = throw_type_error(&ctx, "psexec.hosts: opts must be an object")?;
                        return Err(ctx.throw(e));
                    }
                }
            };
            match api_hosts.hosts(&opts_json, &dl_hosts) {
                Ok(v) => json_to_js(&ctx, &v),
                Err(e) => {
                    let js = error_to_js(&ctx, &e)?;
                    Err(ctx.throw(js))
                }
            }
        },
    )
    .map_err(js_err)?;
    psexec.set("hosts", hosts_fn).map_err(js_err)?;

    // `psexec.limits`（読み取り専用）。スクリプトが自主的に分割できるように実効値を出す。
    let limits_obj = rquickjs::Object::new(ctx.clone()).map_err(js_err)?;
    let pairs: [(&str, u64); 8] = [
        ("timeMs", limits.time_ms),
        ("memoryBytes", limits.memory_bytes as u64),
        ("stackBytes", limits.stack_bytes as u64),
        ("maxLogs", limits.max_logs as u64),
        ("maxLogBytes", limits.max_log_bytes as u64),
        ("maxLogsTotal", limits.max_logs_total as u64),
        ("maxBody", limits.max_body as u64),
        ("maxCode", limits.max_code as u64),
    ];
    for (k, v) in pairs {
        limits_obj.set(k, v as f64).map_err(js_err)?;
    }
    let freeze: rquickjs::Function = ctx.eval("(o) => Object.freeze(o)").map_err(js_err)?;
    let frozen: rquickjs::Object = freeze.call((limits_obj,)).map_err(js_err)?;
    psexec.set("limits", frozen).map_err(js_err)?;

    ctx.globals().set("psexec", psexec).map_err(js_err)?;
    Ok(())
}

/// エラーオブジェクトを JS の値へ。`name:"TypeError"` なら本物の `TypeError` を作る。
fn error_to_js<'js>(
    ctx: &rquickjs::Ctx<'js>,
    e: &Value,
) -> Result<rquickjs::Value<'js>, rquickjs::Error> {
    if e.get("name").and_then(|v| v.as_str()) == Some("TypeError") {
        let ctor: rquickjs::Function = ctx.eval("(m) => new TypeError(m)")?;
        let msg = e
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("invalid argument");
        let obj: rquickjs::Object = ctor.call((msg,))?;
        obj.set("code", "type")?;
        return Ok(obj.into());
    }
    json_to_js(ctx, e)
}

/// 本物の `TypeError`（`code:"type"` 付き）を作る。
fn throw_type_error<'js>(
    ctx: &rquickjs::Ctx<'js>,
    msg: &str,
) -> Result<rquickjs::Value<'js>, rquickjs::Error> {
    error_to_js(
        ctx,
        &serde_json::json!({"name": "TypeError", "code": "type", "message": msg}),
    )
}

/// JS の値を JSON へ（`JSON.stringify` をエンジンにやらせる）。
fn js_to_json<'js>(
    ctx: &rquickjs::Ctx<'js>,
    v: rquickjs::Value<'js>,
) -> Result<Value, rquickjs::Error> {
    let stringify: rquickjs::Function = ctx.eval("(v) => JSON.stringify(v)")?;
    let s: String = stringify.call((v,))?;
    Ok(serde_json::from_str(&s).unwrap_or(Value::Null))
}

/// JSON を JS の値へ（`JSON.parse` をエンジンにやらせる）。
fn json_to_js<'js>(
    ctx: &rquickjs::Ctx<'js>,
    json: &Value,
) -> Result<rquickjs::Value<'js>, rquickjs::Error> {
    let parse: rquickjs::Function = ctx.eval("(s) => JSON.parse(s)")?;
    let s = serde_json::to_string(json).unwrap_or_else(|_| "null".to_string());
    parse.call((s,))
}

fn js_err(e: rquickjs::Error) -> JsError {
    JsError::new("exception", e.to_string())
}

/// 例外の name/message を取り出す JS 関数（実行前にコンパイルしておく）。
const MSG_FN_SRC: &str = "(e) => { const n = (e && e.name) ? String(e.name) : ''; \
     const m = (e && e.message) ? String(e.message) : String(e); \
     return n ? (n + ': ' + m) : m; }";

/// 例外を `code` に分類する。締切超過は QuickJS のメッセージに依らず timeout とする。
fn classify<'js>(
    ctx: &rquickjs::Ctx<'js>,
    e: rquickjs::Error,
    timed_out: bool,
    msg_fn: &rquickjs::Function<'js>,
    mem_limited: bool,
) -> JsError {
    if timed_out {
        return JsError::new("timeout", "script exceeded the time limit");
    }
    if !matches!(e, rquickjs::Error::Exception) {
        let s = e.to_string();
        let code = if s.to_lowercase().contains("out of memory") {
            "oom"
        } else {
            "exception"
        };
        return JsError::new(code, s);
    }
    let thrown = ctx.catch();
    // QuickJS の OOM では catch が null を返す（例外値を作る余裕がない）。
    // メモリ上限を設定しているときだけ oom とみなす。
    if mem_limited && (thrown.is_null() || thrown.is_undefined()) {
        return JsError::new("oom", "out of memory");
    }
    let msg = msg_fn
        .call::<_, String>((thrown,))
        .unwrap_or_else(|_| "exception".to_string());
    let lower = msg.to_lowercase();
    let code = if lower.contains("out of memory") {
        "oom"
    } else if lower.contains("stack") {
        // QuickJS: "RangeError: Maximum call stack size exceeded"
        "stack"
    } else if lower.contains("interrupted") {
        "timeout"
    } else if lower.contains("syntaxerror") {
        "syntax"
    } else {
        "exception"
    };
    JsError::new(code, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 何もしない API（エンジン単体テスト用）。
    struct NoApi;
    impl PsexecApi for NoApi {
        fn run(&self, _opts: &Value, _dl: &Deadline) -> Value {
            serde_json::json!({"ok": false, "error": "no api"})
        }
    }

    fn run_js(src: &str) -> Result<Outcome, JsError> {
        run(src, &Limits::default(), Arc::new(NoApi))
    }

    #[test]
    fn empty_script_is_undefined() {
        let o = run_js("").expect("run");
        assert_eq!(o.value, Value::Null);
        assert!(o.logs.is_empty());
    }

    #[test]
    fn last_expression_is_returned() {
        let o = run_js("1 + 1").expect("run");
        assert_eq!(o.value, serde_json::json!(2));
    }

    #[test]
    fn object_is_jsonified() {
        let o = run_js("({a: 1, b: [2, 3]})").expect("run");
        assert_eq!(o.value, serde_json::json!({"a": 1, "b": [2, 3]}));
    }

    #[test]
    fn console_log_goes_to_logs() {
        let o = run_js("console.log('hi'); console.log(1, 'x'); 42").expect("run");
        assert_eq!(o.value, serde_json::json!(42));
        assert_eq!(o.logs, vec!["hi".to_string(), "1 x".to_string()]);
        assert!(!o.logs_truncated);
    }

    #[test]
    fn psexec_run_calls_the_api() {
        let o = run_js("psexec.run({host: 'h', command: 'cmd'})").expect("run");
        assert_eq!(o.value, serde_json::json!({"ok": false, "error": "no api"}));
    }

    #[test]
    fn psexec_run_all_calls_the_api_in_order() {
        let o = run_js("psexec.runAll(['a', 'b'], {command: 'cmd'})").expect("run");
        assert_eq!(
            o.value,
            serde_json::json!([
                {"ok": false, "error": "no api"},
                {"ok": false, "error": "no api"}
            ])
        );
    }

    #[test]
    fn psexec_hosts_rejects_non_object() {
        let o = run_js("try { psexec.hosts(2); 'no' } catch (e) { e.code }").expect("run");
        assert_eq!(o.value, serde_json::json!("type"));
    }

    #[test]
    fn psexec_hosts_rejects_extra_args() {
        let o = run_js("try { psexec.hosts({}, 1); 'no' } catch (e) { e.code }").expect("run");
        assert_eq!(o.value, serde_json::json!("type"));
    }

    #[test]
    fn psexec_hosts_null_and_missing_are_empty_opts() {
        let o = run_js("psexec.hosts(null)").expect("run");
        assert_eq!(o.value["total"], serde_json::json!(0));
        assert_eq!(o.value["partial"], serde_json::json!(false));
        let o = run_js("psexec.hosts()").expect("run");
        assert_eq!(o.value["enum_error"], serde_json::json!(null));
    }

    #[test]
    fn psexec_limits_is_exposed_and_frozen() {
        let o = run_js("psexec.limits.timeMs + ':' + Object.isFrozen(psexec.limits)").expect("run");
        assert_eq!(o.value, serde_json::json!("30000:true"));
    }

    #[test]
    fn syntax_error_is_reported() {
        let e = run_js("this is not js").unwrap_err();
        assert_eq!(e.code, "syntax");
    }

    #[test]
    fn infinite_loop_is_interrupted() {
        let limits = Limits {
            time_ms: 500,
            ..Limits::default()
        };
        let start = std::time::Instant::now();
        let r = run("for(;;){}", &limits, Arc::new(NoApi));
        assert!(r.is_err(), "must be interrupted");
        assert_eq!(r.unwrap_err().code, "timeout");
        assert!(start.elapsed().as_secs() < 5);
    }

    #[test]
    fn stack_overflow_is_reported() {
        // 専用スレッド（8 MiB）の上で、QuickJS の既定 2 MiB 制限が先に効く。
        // プロセスが落ちずに code=stack で返ることを確認する。
        let r = run("function f(){f()} f()", &Limits::default(), Arc::new(NoApi));
        let e = r.unwrap_err();
        assert_eq!(e.code, "stack", "message was: {}", e.message);
    }

    #[test]
    fn memory_limit_is_reported() {
        let limits = Limits {
            memory_bytes: 8 * 1024 * 1024,
            ..Limits::default()
        };
        let r = run(
            "let a=[]; while(true) a.push(new Array(100000))",
            &limits,
            Arc::new(NoApi),
        );
        let e = r.unwrap_err();
        assert_eq!(e.code, "oom", "message was: {}", e.message);
    }

    #[test]
    fn huge_code_boundary_is_exact() {
        // max_code = 5000: 5000 バイトは通り、5001 バイトは弾く。
        let limits = Limits {
            max_code: 5000,
            ..Limits::default()
        };
        let ok = format!("1{}", " ".repeat(4999));
        assert_eq!(ok.len(), 5000);
        assert_eq!(
            run(&ok, &limits, Arc::new(NoApi))
                .expect("5000 bytes must pass")
                .value,
            serde_json::json!(1)
        );
        let ng = format!("1{}", " ".repeat(5000));
        assert_eq!(ng.len(), 5001);
        assert_eq!(
            run(&ng, &limits, Arc::new(NoApi)).unwrap_err().code,
            "too_large"
        );
    }

    #[test]
    fn logs_are_truncated_and_dropped() {
        let limits = Limits {
            max_logs: 5,
            ..Limits::default()
        };
        // 10000 回呼び、max_logs=5 なら dropped は 9995（捨てた呼び出し回数）。
        let o = run(
            "for (let i=0;i<10000;i++) console.log('x'+i); 1",
            &limits,
            Arc::new(NoApi),
        )
        .expect("run");
        assert_eq!(o.logs.len(), 5);
        assert!(o.logs_truncated);
        assert_eq!(o.logs_dropped, 9995);
    }

    #[test]
    fn huge_result_is_truncated() {
        let limits = Limits {
            max_body: 64,
            ..Limits::default()
        };
        let o = run("'a'.repeat(1000)", &limits, Arc::new(NoApi)).expect("run");
        assert!(o.result_truncated);
    }

    #[test]
    fn deep_recursion_is_ok() {
        // 既定 2 MiB のスタックで fib(20) 程度の再帰が通ること。
        let o = run_js("function fib(n){return n<2?n:fib(n-1)+fib(n-2)} fib(20)").expect("run");
        assert_eq!(o.value, serde_json::json!(6765));
    }

    #[test]
    fn deadline_remaining_counts_down() {
        let dl = Deadline::new();
        assert_eq!(dl.remaining_ms(), None, "unset means unlimited");
        dl.set(1000);
        let r = dl.remaining_ms().expect("limited");
        assert!(r <= 1000 && r > 900, "remaining was {}", r);
        dl.clear();
        assert_eq!(dl.remaining_ms(), None);
    }

    #[test]
    fn normal_logs_are_ok() {
        let o = run_js("console.log('hello'); 'done'").expect("run");
        assert_eq!(o.logs, vec!["hello".to_string()]);
        assert!(!o.logs_truncated);
        assert_eq!(o.logs_dropped, 0);
    }
}
