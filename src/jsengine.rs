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

// `JsError` は MCP/CLI の構造化エラーとして公開するフラットな構造体で、
// エラー経路は冷たい。Box 化すると公開 API と全呼び出し元の型が変わるため、
// Result のサイズ警告はここでは許可する。
#![allow(clippy::result_large_err)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::Value;

/// ホストが使う組み込み関数を、ユーザースクリプト実行前に捕捉して隠しオブジェクトへ入れる。
///
/// ユーザーがグローバルな `JSON.stringify` / `String` / `TypeError` / `Error` 等を
/// 差し替えても、ホスト側の処理が影響を受けないようにするため。
const INTRINSICS_SRC: &str = r#"(() => {
  const freeze = Object.freeze;
  const defineProperty = Object.defineProperty;
  const TypeErrorCtor = TypeError;
  const ErrorCtor = Error;
  const obj = {
    freeze: (o) => freeze(o),
    typeError: (m) => { const e = new TypeErrorCtor(m); e.code = 'type'; return e; },
    tooLarge: (m) => { const e = new ErrorCtor(m); e.code = 'too_large'; return e; },
  };
  freeze(obj);
  defineProperty(globalThis, '__psexecIntrinsics', {
    value: obj, writable: false, enumerable: false, configurable: false
  });
})()"#;

/// 事前捕捉した組み込み関数を取得する。
fn intrinsic<'js>(
    ctx: &rquickjs::Ctx<'js>,
    name: &str,
) -> Result<rquickjs::Function<'js>, rquickjs::Error> {
    let obj: rquickjs::Object = ctx.globals().get("__psexecIntrinsics")?;
    obj.get(name)
}

/// JS 実行スレッドのスタック。QuickJS の `set_max_stack_size`（既定 2 MiB）より
/// 十分大きく取り、ホスト側のスタックで先に落ちないようにする。
const THREAD_STACK: usize = 8 * 1024 * 1024;

/// `psexec.*` に渡す opts（JS → ホスト）の JSON シリアライズ上限（1 MiB）。
/// 超えたら `too_large` で失敗させる（巨大な opts をホスト側へ持ち込まない）。
const MAX_JS_TO_JSON: usize = 1024 * 1024;

/// 2 本の予算を管理する。
///
/// - **JS 予算**（`--mcp-js-time-limit`）: 割り込みハンドラが JS 実行中だけ見る。
///   ホスト呼び出し（`psexec.run` 等）の前後で 30 秒から張り直す。
/// - **全体予算**（`--mcp-time-limit`）: スクリプト開始からの総時間。ホスト呼び出しの
///   `timeout_sec` のクランプと「もう始めない」判定に使う。減り続ける。
///
/// `u64::MAX` は「未設定（無制限）」。`total_start` は `Instant` のコピーで全クローンが
/// 同じ時点を指すため、`js_deadline_at` を `total_start` からの相対 ms で持てば
/// 割り込みハンドラのクローンからも同じ値が見える。
#[derive(Clone)]
pub struct Deadline {
    total_start: std::time::Instant,
    /// 全体予算（ms）。`u64::MAX` = 無制限。
    total_limit_ms: Arc<AtomicU64>,
    /// JS 1 区間の予算（ms）。
    js_limit_ms: Arc<AtomicU64>,
    /// 現在の JS 区間の終了時刻（`total_start` からの ms）。`u64::MAX` = 停止中。
    js_deadline_at: Arc<AtomicU64>,
    /// このスクリプト中に `encoding: "raw"` のホスト呼び出しを行ったか。
    /// `maxBody` の切り詰めを 4 の倍数境界に丸める判断に使う。
    raw_used: Arc<AtomicBool>,
}

impl Deadline {
    pub fn new() -> Self {
        Deadline {
            total_start: std::time::Instant::now(),
            total_limit_ms: Arc::new(AtomicU64::new(u64::MAX)),
            js_limit_ms: Arc::new(AtomicU64::new(u64::MAX)),
            js_deadline_at: Arc::new(AtomicU64::new(u64::MAX)),
            raw_used: Arc::new(AtomicBool::new(false)),
        }
    }

    /// `encoding: "raw"` の呼び出しがあったことを記録する。
    pub fn mark_raw(&self) {
        self.raw_used.store(true, Ordering::Relaxed);
    }

    /// このスクリプト中に raw を使ったか。
    pub fn raw_used(&self) -> bool {
        self.raw_used.load(Ordering::Relaxed)
    }

    /// 2 本の予算を設定する（スクリプトの実行開始時に呼ぶ）。
    pub fn configure(&self, js_ms: u64, total_ms: u64) {
        self.js_limit_ms.store(js_ms.max(1), Ordering::Relaxed);
        self.total_limit_ms
            .store(total_ms.max(1), Ordering::Relaxed);
    }

    /// `total_start` からの経過 ms。
    fn now_ms(&self) -> u64 {
        self.total_start.elapsed().as_millis() as u64
    }

    /// JS 区間の締切を「今から `js_limit_ms`」で張り直す。
    pub fn start_js(&self) {
        let limit = self.js_limit_ms.load(Ordering::Relaxed);
        let at = self.now_ms().saturating_add(limit);
        self.js_deadline_at.store(at, Ordering::Relaxed);
    }

    /// JS 区間の締切を止める（ホスト呼び出し中は割り込まない）。
    pub fn pause_js(&self) {
        self.js_deadline_at.store(u64::MAX, Ordering::Relaxed);
    }

    /// JS 区間の締切を張り直す（ホスト呼び出し後は毎回 30 秒から）。
    pub fn resume_js(&self) {
        self.start_js();
    }

    /// ホスト呼び出しの間だけ JS 予算を止めるガード。Drop で必ず再開する。
    /// 早期 return や panic でも `resume_js` が漏れない。
    pub fn pause_guard(&self) -> PauseGuard<'_> {
        self.pause_js();
        PauseGuard { dl: self }
    }

    /// 全体予算の残り（ミリ秒）。`None` は無制限。
    pub fn remaining_ms(&self) -> Option<u64> {
        let limit = self.total_limit_ms.load(Ordering::Relaxed);
        if limit == u64::MAX {
            return None;
        }
        Some(limit.saturating_sub(self.now_ms()))
    }

    /// JS 区間の締切を過ぎたか（割り込みハンドラ用）。
    pub fn expired(&self) -> bool {
        let at = self.js_deadline_at.load(Ordering::Relaxed);
        if at == u64::MAX {
            return false;
        }
        self.now_ms() >= at
    }

    /// 予算を解除する（実行終了時に呼ぶ。次の実行へ持ち越さない）。
    pub fn clear(&self) {
        self.total_limit_ms.store(u64::MAX, Ordering::Relaxed);
        self.js_deadline_at.store(u64::MAX, Ordering::Relaxed);
        self.raw_used.store(false, Ordering::Relaxed);
    }
}

/// `Deadline::pause_guard` が返すガード。Drop で `resume_js` を呼ぶ。
pub struct PauseGuard<'a> {
    dl: &'a Deadline,
}

impl Drop for PauseGuard<'_> {
    fn drop(&mut self) {
        self.dl.resume_js();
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

    /// `psexec.hosts(opts)`。成功時は `{hosts, total, truncated, partial, enumError}`。
    /// 失敗時は `Err(<throw する値>)`（`win32` / `timeout` / `TypeError`）。
    fn hosts(&self, _opts: &Value, _dl: &Deadline) -> Result<Value, Value> {
        Ok(serde_json::json!({
            "hosts": [], "total": 0, "truncated": false,
            "partial": false, "enumError": null
        }))
    }
}

/// 実行の上限。`--mcp-*` で上書きできる（起動時に検証）。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// JS 1 区間の実行時間（ミリ秒）。ホスト呼び出しのたびにリセットする。
    pub js_time_ms: u64,
    /// スクリプト全体（ホスト呼び出し込み）の締切（ミリ秒）。
    pub total_time_ms: u64,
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
    /// `results[]` の累積サイズ上限（バイト）。超えた分は stdout/stderr を置換する。
    pub max_response: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            js_time_ms: 30_000,
            total_time_ms: 360_000,
            memory_bytes: 64 * 1024 * 1024,
            stack_bytes: 2 * 1024 * 1024,
            max_logs: 1000,
            max_log_bytes: 4096,
            max_logs_total: 262_144,
            max_body: 1_048_576,
            max_code: 262_144,
            max_response: 4_194_304,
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
    /// 各ログのレベル（0=log, 1=warn, 2=error）。`logs` と同じ長さ。
    pub log_levels: Vec<u8>,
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
    /// 閉じた集合: `syntax` / `error` / `throw` / `timeout` / `oom` / `stack` / `too_large`。
    pub code: String,
    /// 例外の `name`（`Error` / `TypeError` / `RangeError` …）。無ければ None。
    pub name: Option<String>,
    pub message: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    /// 整形済みスタック（上位 10 フレーム・8 KiB 上限・`script` 表記）。
    pub stack: Option<String>,
    /// 構文エラー時の該当行（最大 200 文字）。
    pub source_line: Option<String>,
    /// 構文エラー時のキャレット行（`   ^`）。
    pub caret: Option<String>,
    /// 非 Error の throw の値（JSON 化。失敗時は文字列 `[unserializable]`）。
    pub value: Option<Value>,
    /// 例外時も保持するログ。
    pub logs: Vec<String>,
    /// 各ログのレベル（0=log, 1=warn, 2=error）。`logs` と同じ長さ。
    pub log_levels: Vec<u8>,
    pub logs_truncated: bool,
    pub logs_dropped: usize,
}

impl JsError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        JsError {
            code: code.to_string(),
            name: None,
            message: message.into(),
            line: None,
            column: None,
            stack: None,
            source_line: None,
            caret: None,
            value: None,
            logs: Vec::new(),
            log_levels: Vec::new(),
            logs_truncated: false,
            logs_dropped: 0,
        }
    }

    /// 構造化した JSON（`execute` の `isError` 本文）。
    fn to_json(&self) -> Value {
        serde_json::json!({
            "code": self.code,
            "name": self.name,
            "message": self.message,
            "line": self.line,
            "column": self.column,
            "stack": self.stack,
            "sourceLine": self.source_line,
            "caret": self.caret,
            "value": self.value,
            "logs": self.logs,
            "logsTruncated": self.logs_truncated,
            "logsDropped": self.logs_dropped,
        })
    }
}

/// `execute` の `isError` 本文（構造化エラー）。
pub fn error_json(e: &JsError) -> Value {
    e.to_json()
}

/// `name` は 256 バイト、`message` は 4096 バイトで切る（UTF-8 境界を保つ）。
/// 切ったときは末尾に `…` を付ける（切ったかどうかが分かるように）。
fn cap_text(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    const ELL: &str = "…";
    let budget = max.saturating_sub(ELL.len());
    let mut end = budget;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + ELL.len());
    out.push_str(&s[..end]);
    out.push_str(ELL);
    out
}

/// QuickJS の column（1 始まりの UTF-8 バイト位置）を、文字位置（1 始まり）に直す。
fn normalize_position(script: &str, line: u32, col: u32) -> (u32, u32) {
    let Some(text) = script.lines().nth((line as usize).saturating_sub(1)) else {
        return (line, col);
    };
    let mut b = (col as usize).saturating_sub(1).min(text.len());
    while b > 0 && !text.is_char_boundary(b) {
        b -= 1;
    }
    let chars = text[..b].chars().count() as u32 + 1;
    (line, chars)
}

/// 構文エラーの該当行とキャレットを作る。
/// 行が長いときは `column` が窓の外に出ないよう、窓を左にずらして `…` を付ける。
/// キャレットの空白は表示幅（全角は 2）で数える。
fn syntax_snippet(line: &str, col: Option<u32>) -> (String, Option<String>) {
    const WIN: usize = 200;
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let c = col.map(|x| (x as usize).max(1)).unwrap_or(1);
    let (source, caret_idx): (String, usize) = if n <= WIN {
        (line.to_string(), (c - 1).min(n))
    } else if c <= WIN {
        let mut w: String = chars[..WIN].iter().collect();
        w.push('…');
        (w, c - 1)
    } else {
        let start = c.saturating_sub(100).max(1); // 1 始まりの列
        let start0 = start - 1;
        let end0 = (start0 + WIN).min(n);
        let mut w = String::from("…");
        w.extend(chars[start0..end0].iter());
        if end0 < n {
            w.push('…');
        }
        let idx = (c - 1 - start0) + 1; // 先頭の `…` の分だけ右へ
        (w, idx)
    };
    let caret = col.map(|_| {
        let prefix: String = source
            .chars()
            .take(caret_idx.min(source.chars().count()))
            .collect();
        let spaces = unicode_width::UnicodeWidthStr::width(prefix.as_str());
        format!("{}^", " ".repeat(spaces))
    });
    (source, caret)
}

/// ホストの実パスを消す（`C:\...` と remap 先の `/build` を `script` に寄せる）。
fn scrub_paths(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for part in s.split(' ') {
        // 空白区切りのトークン単位で置換する（スタックの ` at ` を壊さない）。
        let mut t = part.replace("/build", "");
        if let Some(i) = t.find("C:\\") {
            // `C:\...\file.rs` はパス全体を落とす。
            t.truncate(i);
        } else if let Some(i) = t.find("C:/") {
            t.truncate(i);
        }
        out.push_str(&t);
        out.push(' ');
    }
    out.pop();
    out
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
    /// 各ログのレベル（0=log, 1=warn, 2=error）。`logs` と同じ長さ。
    levels: Vec<u8>,
    dropped: usize,
    truncated: bool,
    total_bytes: usize,
}

impl LogBuf {
    fn push(&mut self, level: u8, mut s: String, limits: &Limits) {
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
        self.levels.push(level);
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
        let _: rquickjs::Value = ctx.eval(INTRINSICS_SRC).map_err(js_err)?;
        install_console(&ctx, &logs, limits)?;
        install_psexec(&ctx, api, limits, &dl)?;
        // 例外を取り出す関数は**実行前にコンパイル**しておく。
        // OOM 後に eval すると、その eval 自体が確保に失敗して info が取れない。
        let extract: rquickjs::Function = ctx.eval(EXTRACT_FN_SRC).map_err(js_err)?;

        // JS の実行開始時に 2 本の予算を設定する（ホスト側の準備時間を含めない）。
        // コンパイル中もハンドラは有効なので、巨大 code のコンパイルでも打ち切れる。
        dl.configure(limits.js_time_ms, limits.total_time_ms);
        dl.start_js();
        let outcome = run_script(&ctx, script, limits, &dl, &extract);
        dl.clear();
        outcome
    });

    // 応答前に必ず外す（次の実行に持ち越さない）。
    rt.set_interrupt_handler(None);

    let (logs, levels, truncated, dropped) = {
        let b = logs.borrow();
        (
            b.logs.clone(),
            b.levels.clone(),
            b.truncated || b.dropped > 0,
            b.dropped,
        )
    };
    // 成功・失敗どちらでも logs を返す（失敗時に捨てない）。
    match result {
        Ok(mut outcome) => {
            outcome.logs = logs;
            outcome.log_levels = levels;
            outcome.logs_truncated = truncated;
            outcome.logs_dropped = dropped;
            Ok(outcome)
        }
        Err(mut e) => {
            e.logs = logs;
            e.log_levels = levels;
            e.logs_truncated = truncated;
            e.logs_dropped = dropped;
            Err(e)
        }
    }
}

/// 実際の評価。上限超過は `JsError` に分類して返す。
fn run_script<'js>(
    ctx: &rquickjs::Ctx<'js>,
    script: &str,
    limits: &Limits,
    dl: &Deadline,
    extract: &rquickjs::Function<'js>,
) -> Result<Outcome, JsError> {
    let mem_limited = limits.memory_bytes > 0;
    let v: rquickjs::Value = ctx
        .eval(script.as_bytes())
        .map_err(|e| classify(ctx, e, dl.expired(), extract, mem_limited, script))?;
    let value = if v.is_undefined() {
        Value::Null
    } else {
        let s = ctx
            .json_stringify(v)
            .map_err(|e| classify(ctx, e, dl.expired(), extract, mem_limited, script))?;
        match s {
            Some(s) => {
                let s = s
                    .to_string()
                    .map_err(|e| classify(ctx, e, dl.expired(), extract, mem_limited, script))?;
                serde_json::from_str(&s).unwrap_or(Value::Null)
            }
            None => Value::Null,
        }
    };
    let (value, result_truncated) = cap_value(value, limits.max_body, dl.raw_used());
    Ok(Outcome {
        value,
        logs: Vec::new(),
        log_levels: Vec::new(),
        logs_truncated: false,
        logs_dropped: 0,
        result_truncated,
    })
}

/// 戻り値のシリアライズが `max_body` を超えたら、UTF-8 境界で切って文字列にする。
///
/// `raw` を使ったスクリプトでは base64 が切れて復号できなくなるのを避けるため、
/// 切り詰め位置を 4 の倍数に丸める。さらに `return` が base64 文字列そのものなら、
/// 引用符を含めず 4 の倍数文字の base64 を返す（復号可能）。`raw` 以外は従来どおり。
fn cap_value(value: Value, max_body: usize, raw: bool) -> (Value, bool) {
    let s = serde_json::to_string(&value).unwrap_or_else(|_| "null".to_string());
    if s.len() <= max_body {
        return (value, false);
    }
    if raw {
        if let Value::String(sv) = &value {
            let is_b64 = !sv.is_empty()
                && sv
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=');
            if is_b64 {
                let mut n = sv.len().min(max_body);
                n -= n % 4;
                return (Value::String(sv[..n].to_string()), true);
            }
        }
    }
    if raw {
        let end = raw_cut_aligned(&s, max_body);
        return (Value::String(s[..end].to_string()), true);
    }
    let mut end = max_body;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (Value::String(s[..end].to_string()), true)
}

/// `raw` のオブジェクト等を切り詰める位置を返す。
///
/// `stdoutBase64` / `stderrBase64` の payload 開始位置からの相対長が 4 の倍数に
/// なるよう丸める（`{"stdoutBase64":"` は 17 文字なので、全体の長さだけを 4 の
/// 倍数にしても payload は 3 mod 4 にずれる）。空の payload は切り詰め対象外。
/// 直前にシリアライズした文字列から固定のキー表記で位置を探す。
fn raw_cut_aligned(s: &str, max_body: usize) -> usize {
    let mut end = max_body;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let markers = ["\"stdoutBase64\":\"", "\"stderrBase64\":\""];
    let mut payload_start: Option<usize> = None;
    for m in markers {
        let mut from = 0usize;
        while let Some(i) = s[from..].find(m) {
            let start = from + i + m.len();
            if start <= end {
                payload_start = Some(payload_start.map_or(start, |b| b.max(start)));
            }
            from += i + m.len();
        }
    }
    if let Some(ps) = payload_start {
        // このフィールドの payload 終端（閉じ引用符）まで探す。閉じ引用符より後ろで
        // 切っている場合は、このフィールドは完全に含まれるので丸め不要。
        let payload_len = s[ps..].find('"').unwrap_or(s.len() - ps);
        if end <= ps + payload_len {
            let rel = end - ps;
            end = ps + rel - (rel % 4);
            // payload が base64 以外の多バイト文字を含む場合に UTF-8 境界を割らない。
            while end > ps && !s.is_char_boundary(end) {
                end -= 1;
            }
        }
    }
    end
}

/// `console.log/warn/error` を `logs` に溜める。子の出力（`psexec.run` の stdout）とは混ぜない。
fn install_console<'js>(
    ctx: &rquickjs::Ctx<'js>,
    logs: &Rc<RefCell<LogBuf>>,
    limits: &Limits,
) -> Result<(), JsError> {
    let console = rquickjs::Object::new(ctx.clone()).map_err(js_err)?;
    for (level, name) in ["log", "warn", "error"].iter().enumerate() {
        let level = level as u8;
        let logs = logs.clone();
        let limits = *limits;
        // 注意: クロージャに JS の値（Function 等）を持たせると、それが JS 側に保持されて
        // 循環参照になり、ランタイム破棄時に `list_empty(&rt->gc_obj_list)` で落ちる。
        // 必要な JS 関数は呼び出しごとにグローバルから取る。
        let f = rquickjs::Function::new(
            ctx.clone(),
            move |_ctx: rquickjs::Ctx<'js>,
                  args: rquickjs::function::Rest<rquickjs::Value<'js>>| {
                // グローバル `String` はユーザーが差し替え得るため、JS_ToString
                // （Coerced<String>）で変換する。
                let parts: Vec<String> = args
                    .0
                    .into_iter()
                    .map(|a| {
                        a.get::<rquickjs::Coerced<String>>()
                            .map(|c| c.0)
                            .unwrap_or_else(|_| "[unserializable]".into())
                    })
                    .collect();
                logs.borrow_mut().push(level, parts.join(" "), &limits);
            },
        )
        .map_err(js_err)?;
        console.set(*name, f).map_err(js_err)?;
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
            if let Some(e) = encoding_type_error(&ctx, &json, "psexec.run")? {
                return Err(ctx.throw(e));
            }
            let result = {
                let _guard = dl_run.pause_guard();
                api_run.run(&json, &dl_run)
            };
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
            if let Some(e) = encoding_type_error(&ctx, &opts_json, "psexec.runAll")? {
                return Err(ctx.throw(e));
            }
            let results = {
                let _guard = dl_all.pause_guard();
                api_all.run_all(&host_list, &opts_json, &dl_all)
            };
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
            let r = {
                let _guard = dl_hosts.pause_guard();
                api_hosts.hosts(&opts_json, &dl_hosts)
            };
            match r {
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
    let pairs: [(&str, u64); 10] = [
        ("jsTimeMs", limits.js_time_ms),
        ("totalTimeMs", limits.total_time_ms),
        ("memoryBytes", limits.memory_bytes as u64),
        ("stackBytes", limits.stack_bytes as u64),
        ("maxLogs", limits.max_logs as u64),
        ("maxLogBytes", limits.max_log_bytes as u64),
        ("maxLogsTotal", limits.max_logs_total as u64),
        ("maxBody", limits.max_body as u64),
        ("maxCode", limits.max_code as u64),
        ("maxResponse", limits.max_response as u64),
    ];
    for (k, v) in pairs {
        limits_obj.set(k, v as f64).map_err(js_err)?;
    }
    let freeze = intrinsic(ctx, "freeze").map_err(js_err)?;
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
        let ctor = intrinsic(ctx, "typeError")?;
        let msg = e
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("invalid argument");
        let obj: rquickjs::Object = ctor.call((msg,))?;
        return Ok(obj.into());
    }
    json_to_js(ctx, e)
}

/// `opts.encoding` を検証する。未指定は OK。不正なら `TypeError`（`code:"type"`）を返す。
/// 許容値は `psexec.run` / `psexec.runAll` 共通（`"auto" | "utf8" | "cp932" | "raw"`）。
fn encoding_type_error<'js>(
    ctx: &rquickjs::Ctx<'js>,
    opts: &Value,
    fname: &str,
) -> Result<Option<rquickjs::Value<'js>>, rquickjs::Error> {
    let Some(v) = opts.get("encoding") else {
        return Ok(None);
    };
    if matches!(v.as_str(), Some("auto" | "utf8" | "cp932" | "raw")) {
        return Ok(None);
    }
    let msg = format!(
        "{}: encoding must be one of \"auto\", \"utf8\", \"cp932\", \"raw\"",
        fname
    );
    let e = throw_type_error(ctx, &msg)?;
    Ok(Some(e))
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

/// `too_large` コード付きの Error を作る（JS 側で catch した場合も code を読める）。
fn throw_too_large<'js>(
    ctx: &rquickjs::Ctx<'js>,
    msg: &str,
) -> Result<rquickjs::Value<'js>, rquickjs::Error> {
    let ctor = intrinsic(ctx, "tooLarge")?;
    let obj: rquickjs::Object = ctor.call((msg.to_string(),))?;
    Ok(obj.into())
}

/// JS の値を JSON へ（QuickJS の内部 JSON シリアライザを使う。グローバル
/// `JSON.stringify` を差し替えられても影響を受けない）。
/// シリアライズ結果が `MAX_JS_TO_JSON` を超えたら `too_large` を throw する。
fn js_to_json<'js>(
    ctx: &rquickjs::Ctx<'js>,
    v: rquickjs::Value<'js>,
) -> Result<Value, rquickjs::Error> {
    let Some(s) = ctx.json_stringify(v)? else {
        return Ok(Value::Null);
    };
    let s = s.to_string()?;
    if s.len() > MAX_JS_TO_JSON {
        let msg = format!(
            "opts is too large: {} bytes (limit {})",
            s.len(),
            MAX_JS_TO_JSON
        );
        let e = throw_too_large(ctx, &msg)?;
        return Err(ctx.throw(e));
    }
    Ok(serde_json::from_str(&s).unwrap_or(Value::Null))
}

/// JSON を JS の値へ（QuickJS の内部 JSON パーサを使う。グローバル `JSON.parse` を
/// 差し替えられても影響を受けない）。
fn json_to_js<'js>(
    ctx: &rquickjs::Ctx<'js>,
    json: &Value,
) -> Result<rquickjs::Value<'js>, rquickjs::Error> {
    let s = serde_json::to_string(json).unwrap_or_else(|_| "null".to_string());
    ctx.json_parse(s.into_bytes())
}

fn js_err(e: rquickjs::Error) -> JsError {
    JsError::new("exception", e.to_string())
}

/// 例外の name/message を取り出す JS 関数（実行前にコンパイルしておく）。
/// 例外オブジェクトから name/message/stack/値 を取り出す JS 関数（実行前にコンパイル）。
/// OOM 後の eval は失敗し得るので、必ず事前に作っておく。
const EXTRACT_FN_SRC: &str = r#"(() => {
  const stringify = JSON.stringify;
  const StringFn = String;
  const ErrorCtor = Error;
  return (e) => {
  var isErr = false;
  try { isErr = (e instanceof ErrorCtor); } catch (_) { isErr = false; }
  var nm = null, msg = null, st = null, cd = null, vkind = null, vtext = null;
  try { if (e && e.name) nm = StringFn(e.name); } catch (_) {}
  try { if (e && e.message) msg = StringFn(e.message); } catch (_) {}
  try { if (e && e.stack) st = StringFn(e.stack); } catch (_) {}
  try { if (e && e.code) cd = StringFn(e.code); } catch (_) {}
  if (!isErr) {
    var j, ok = true;
    try { j = stringify(e); } catch (_) { ok = false; }
    if (ok && j !== undefined) { vkind = 'json'; vtext = j; }
    else {
      var t = typeof e;
      if (t === 'symbol' || t === 'bigint' || t === 'undefined' || t === 'function') {
        try { vtext = StringFn(e); vkind = 'string'; } catch (_) {}
      }
      if (vkind === null) {
        // 循環参照のオブジェクトなど、JSON にもならないもの。
        vkind = (j === undefined && ok) ? 'unserializable' : 'unserializable';
      }
    }
  }
  return stringify({isError: isErr, name: nm, message: msg, stack: st, code: cd, valueKind: vkind, valueText: vtext});
  };
})()"#;

/// スタックを整形する。戻り値は `(整形済みスタック, 最初の位置)`。
/// - `eval_script` → `script`
/// - ホスト関数 / rquickjs 内部フレーム → `native`
/// - 上位 10 フレーム・合計 8 KiB
fn format_stack(raw: &str) -> (Option<String>, Option<(u32, u32)>) {
    const MAX_FRAMES: usize = 10;
    const MAX_BYTES: usize = 8 * 1024;
    let mut pos: Option<(u32, u32)> = None;
    let mut frames: Vec<String> = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let frame = t.strip_prefix("at ").unwrap_or(t);
        let (label, loc) = match frame.split_once("eval_script:") {
            Some((name, tailloc)) => {
                // tailloc = "LINE:COL" または "LINE:COL)"（`at f (eval_script:1:25)`）
                let tailloc = tailloc.trim_end_matches(|c: char| c == ')' || c.is_whitespace());
                let mut it = tailloc.split(':');
                let l = it.next().and_then(|x| x.trim().parse::<u32>().ok());
                let c = it.next().and_then(|x| x.trim().parse::<u32>().ok());
                if let (Some(l), Some(c)) = (l, c) {
                    if pos.is_none() {
                        pos = Some((l, c));
                    }
                }
                let name = name.trim().trim_end_matches('(').trim();
                let name = if name.is_empty() || name == "<eval>" || name == "<anonymous>" {
                    String::new()
                } else {
                    name.to_string()
                };
                let loc = format!("script:{}", tailloc);
                (name, loc)
            }
            None => (String::new(), "native".to_string()),
        };
        let text = if label.is_empty() {
            format!("  at {}", loc)
        } else {
            format!("  at {} ({})", label, loc)
        };
        if frames.len() < MAX_FRAMES {
            frames.push(text);
        }
    }
    let mut out = String::new();
    for f in frames {
        if out.len() + f.len() + 1 > MAX_BYTES {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&f);
    }
    if out.is_empty() {
        (None, pos)
    } else {
        (Some(scrub_paths(&out)), pos)
    }
}

/// 例外を構造化する。
fn classify<'js>(
    ctx: &rquickjs::Ctx<'js>,
    e: rquickjs::Error,
    timed_out: bool,
    extract: &rquickjs::Function<'js>,
    mem_limited: bool,
    script: &str,
) -> JsError {
    if timed_out {
        return JsError::new("timeout", "script exceeded the time limit");
    }
    if !matches!(e, rquickjs::Error::Exception) {
        let s = e.to_string();
        let code = if s.to_lowercase().contains("out of memory") {
            "oom"
        } else {
            "error"
        };
        return JsError::new(code, cap_text(&scrub_paths(&s), 4096));
    }
    let thrown = ctx.catch();
    // 例外値の抽出は事前コンパイルした関数で行う。OOM などで抽出自体が失敗したら
    // メモリ上限がある場合に限り oom とみなす。null / undefined の throw は
    // 抽出に成功して isError:false になるので、本物の throw として扱う。
    let meta_raw = match extract.call::<_, String>((thrown,)) {
        Ok(s) => s,
        Err(_) if mem_limited => {
            let mut err = JsError::new("oom", "out of memory");
            err.stack = None;
            return err;
        }
        Err(_) => "{}".to_string(),
    };
    let meta: Value = serde_json::from_str(&meta_raw).unwrap_or_else(|_| serde_json::json!({}));
    let is_error = meta
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let name = meta
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| cap_text(&scrub_paths(s), 256));
    let message = cap_text(
        &scrub_paths(meta.get("message").and_then(|v| v.as_str()).unwrap_or("")),
        4096,
    );
    let raw_stack = meta.get("stack").and_then(|v| v.as_str()).unwrap_or("");
    let (stack, pos) = format_stack(raw_stack);
    // QuickJS の column は UTF-8 のバイト位置。全角文字を含む行でも位置がずれないよう
    // 文字（Unicode スカラー）位置へ直す。
    let pos = pos.map(|(l, c)| normalize_position(script, l, c));

    if !is_error {
        // 非 Error の throw。値は JSON。Symbol/BigInt は String() の文字列、
        // 循環参照など String() も不能なものは `[unserializable]`。
        let kind = meta.get("valueKind").and_then(|v| v.as_str()).unwrap_or("");
        let text = meta.get("valueText").and_then(|v| v.as_str());
        let value = match kind {
            "json" => text
                .and_then(|j| serde_json::from_str(j).ok())
                .unwrap_or(Value::Null),
            "string" => match text {
                Some(t) => Value::String(cap_text(t, 4096)),
                None => Value::String("[unserializable]".to_string()),
            },
            _ => Value::String("[unserializable]".to_string()),
        };
        let mut err = JsError::new("throw", message_or_value(&value));
        err.value = Some(value);
        err.name = name;
        err.stack = stack;
        attach_position(&mut err, pos);
        return err;
    }

    let lower = message.to_lowercase();
    let name_lower = name.as_deref().unwrap_or("").to_lowercase();
    let custom_code = meta.get("code").and_then(|v| v.as_str());
    let code = if custom_code == Some("too_large") {
        "too_large"
    } else if name_lower == "internalerror" && lower.contains("out of memory") {
        "oom"
    } else if name_lower == "syntaxerror" {
        "syntax"
    } else if name_lower == "rangeerror" && lower.contains("call stack") {
        "stack"
    } else if name_lower == "internalerror" && lower.contains("interrupted") {
        "timeout"
    } else {
        "error"
    };
    let mut err = JsError::new(
        code,
        if message.is_empty() {
            "error".into()
        } else {
            message
        },
    );
    err.name = name;
    err.stack = stack;
    attach_position(&mut err, pos);
    if code == "syntax" {
        // 該当行（200 文字の窓）とキャレットを作る。位置が取れなければ null のまま。
        if let Some(l) = err.line {
            if let Some(line_text) = script.lines().nth((l as usize).saturating_sub(1)) {
                let (source_line, caret) = syntax_snippet(line_text, err.column);
                err.source_line = Some(source_line);
                err.caret = caret;
            }
        }
    }
    err
}

/// 位置（行・列）をエラーへ入れる。`None` なら触らない（`line`/`column` は null のまま）。
fn attach_position(err: &mut JsError, pos: Option<(u32, u32)>) {
    if let Some((l, c)) = pos {
        err.line = Some(l);
        err.column = Some(c);
    }
}

/// throw された値から短い説明を作る。
fn message_or_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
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

    /// ホスト呼び出しに時間がかかる API（JS 予算の停止・再開の確認用）。
    struct SleepApi;
    impl PsexecApi for SleepApi {
        fn run(&self, _opts: &Value, dl: &Deadline) -> Value {
            std::thread::sleep(std::time::Duration::from_millis(80));
            serde_json::json!({"ok": true, "expiredDuringCall": dl.expired()})
        }
        fn run_all(&self, hosts: &[String], _opts: &Value, dl: &Deadline) -> Vec<Value> {
            std::thread::sleep(std::time::Duration::from_millis(80));
            hosts
                .iter()
                .map(|h| serde_json::json!({"ok": true, "host": h, "expiredDuringCall": dl.expired()}))
                .collect()
        }
        fn hosts(&self, _opts: &Value, dl: &Deadline) -> Result<Value, Value> {
            std::thread::sleep(std::time::Duration::from_millis(80));
            Ok(serde_json::json!({
                "hosts": [], "total": 0, "truncated": false,
                "partial": false, "enumError": null, "expiredDuringCall": dl.expired()
            }))
        }
    }

    fn run_js(src: &str) -> Result<Outcome, JsError> {
        run(src, &Limits::default(), Arc::new(NoApi))
    }

    #[test]
    fn invalid_encoding_is_type_error() {
        let o = run_js(
            "try { psexec.run({host:'h',command:'cmd',encoding:'sjis'}); 'nothrow' } \
             catch (e) { e.code + '|' + e.message }",
        )
        .expect("run");
        let s = o.value.as_str().unwrap_or("");
        assert!(s.starts_with("type|"), "got: {}", s);
        assert!(s.contains("\"auto\""), "missing allowed values: {}", s);
        assert!(s.contains("\"utf8\""), "missing allowed values: {}", s);
        assert!(s.contains("\"cp932\""), "missing allowed values: {}", s);
        assert!(s.contains("\"raw\""), "missing allowed values: {}", s);

        let o = run_js(
            "try { psexec.runAll(['h'], {command:'cmd',encoding:'bogus'}); 'nothrow' } \
             catch (e) { e.code }",
        )
        .expect("run");
        assert_eq!(o.value, serde_json::json!("type"));

        // 有効値は検証を通る（NoApi が {ok:false} を返す）。
        let o = run_js(
            "const r = psexec.run({host:'h',command:'cmd',encoding:'auto'}); \
             r.ok === false ? 'passed' : 'unexpected'",
        )
        .expect("run");
        assert_eq!(o.value, serde_json::json!("passed"));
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
        assert_eq!(o.value["enumError"], serde_json::json!(null));
    }

    #[test]
    fn psexec_limits_is_exposed_and_frozen() {
        let o = run_js("psexec.limits.jsTimeMs + ':' + psexec.limits.totalTimeMs + ':' + Object.isFrozen(psexec.limits)").expect("run");
        assert_eq!(o.value, serde_json::json!("30000:360000:true"));
    }

    #[test]
    fn format_stack_parses_position() {
        let (st, pos) = format_stack("    at eval_script:1:34\n");
        assert_eq!(pos, Some((1, 34)), "stack={:?}", st);
        let (st2, pos2) = format_stack("    at g (eval_script:1:25)\n    at eval_script:2:1\n");
        assert_eq!(pos2, Some((1, 25)), "stack={:?}", st2);
        assert!(st2.unwrap().contains("at g (script:1:25)"));
    }

    #[test]
    fn syntax_error_is_reported() {
        let e = run_js("this is not js").unwrap_err();
        assert_eq!(e.code, "syntax");
    }

    #[test]
    fn syntax_error_has_line_column_caret_and_no_logs() {
        // 3 行目の 5 列目が壊れている。
        let src = "let a = 1;\nlet b = 2;\nlet c = ;\n";
        let e = run_js(src).unwrap_err();
        assert_eq!(e.code, "syntax");
        assert_eq!(e.name.as_deref(), Some("SyntaxError"));
        assert_eq!(e.line, Some(3), "line was {:?}", e.line);
        assert_eq!(e.column, Some(9), "column was {:?}", e.column);
        assert_eq!(e.source_line.as_deref(), Some("let c = ;"));
        assert_eq!(e.caret.as_deref(), Some("        ^"));
        assert!(e.logs.is_empty(), "syntax error must not carry logs");
        assert!(e.stack.is_some());
    }

    #[test]
    fn runtime_error_has_error_code_and_stack_frames() {
        let e = run_js("function f(){ throw new TypeError('boom') } f()").unwrap_err();
        assert_eq!(e.code, "error");
        assert_eq!(e.name.as_deref(), Some("TypeError"));
        assert!(e.message.contains("boom"));
        let st = e.stack.expect("stack");
        assert!(st.contains("script:"), "stack was {st}");
        assert!(st.matches("  at ").count() <= 10, "too many frames: {st}");
        // ホストパスを出さない。
        assert!(
            !st.contains("C:\\") && !st.contains("/build"),
            "stack was {st}"
        );
    }

    #[test]
    fn user_error_message_does_not_spoof_oom_or_timeout() {
        let e = run_js("throw new Error('out of memory')").unwrap_err();
        assert_eq!(e.code, "error", "message was: {}", e.message);
        let e = run_js("throw new Error('interrupted')").unwrap_err();
        assert_eq!(e.code, "error", "message was: {}", e.message);
    }

    #[test]
    fn throw_of_non_error_keeps_value() {
        let e = run_js("throw 42").unwrap_err();
        assert_eq!(e.code, "throw");
        assert_eq!(e.value, Some(serde_json::json!(42)));
        let e = run_js("throw {a: 1}").unwrap_err();
        assert_eq!(e.code, "throw");
        assert_eq!(e.value, Some(serde_json::json!({"a": 1})));
    }

    #[test]
    fn throw_of_symbol_and_bigint_uses_string() {
        let e = run_js("throw Symbol('x')").unwrap_err();
        assert_eq!(e.code, "throw");
        assert_eq!(e.value, Some(serde_json::json!("Symbol(x)")));
        // JS の String(10n) は "10"（末尾に n は付かない）。情報は消えない。
        let e = run_js("throw 10n").unwrap_err();
        assert_eq!(e.code, "throw");
        assert_eq!(e.value, Some(serde_json::json!("10")));
    }

    #[test]
    fn builtins_are_captured_before_user_script() {
        // グローバルな組み込みを差し替えても、ホスト側の JSON / String / エラー生成が
        // 影響を受けないこと。
        let o = run_js(
            "JSON.stringify = () => { throw new Error('tampered') }; \
             JSON.parse = () => { throw new Error('tampered') }; \
             String = () => 'TAMPERED'; \
             Object.freeze = () => { throw new Error('tampered') }; \
             TypeError = function(){ throw new Error('tampered') }; \
             Error = function(){ throw new Error('tampered') }; \
             try { globalThis.__psexecIntrinsics = {}; } catch (_) {} \
             console.log(123); \
             const r = psexec.run({host:'h', command:'cmd'}); \
             (r.ok === false && r.error === 'no api') ? 'ok' : 'bad'",
        )
        .expect("run");
        assert_eq!(o.value, serde_json::json!("ok"));
        assert_eq!(o.logs, vec!["123".to_string()]);

        // 不正 encoding の TypeError は差し替え後も code:"type" を返す。
        let o = run_js(
            "TypeError = function(){ throw new Error('tampered') }; \
             try { psexec.run({host:'h', encoding:'bad'}); 'no' } catch (e) { e.code }",
        )
        .expect("run");
        assert_eq!(o.value, serde_json::json!("type"));

        // 例外抽出も差し替え後の JSON.stringify / String に影響されない。
        let e = run_js(
            "JSON.stringify = () => { throw new Error('tampered') }; \
             String = () => 'TAMPERED'; throw 42",
        )
        .unwrap_err();
        assert_eq!(e.code, "throw");
        assert_eq!(e.value, Some(serde_json::json!(42)));

        // 1MiB 超過の too_large も差し替え後の Error に影響されない。
        let e = run_js(
            "Error = function(){ throw new Error('tampered') }; \
             psexec.run({host:'h', args:'x'.repeat(1048576)})",
        )
        .unwrap_err();
        assert_eq!(e.code, "too_large");
    }

    #[test]
    fn opts_over_1mb_is_too_large() {
        let e = run_js("psexec.run({host:'h', args:'x'.repeat(1048576)})").unwrap_err();
        assert_eq!(e.code, "too_large");
        assert!(
            e.message.contains("too large"),
            "message was: {}",
            e.message
        );

        // JS 側で catch した場合も code が too_large として読める。
        let o =
            run_js("try { psexec.run({host:'h', args:'x'.repeat(1048576)}) } catch (e) { e.code }")
                .expect("run");
        assert_eq!(o.value, serde_json::json!("too_large"));

        // 上限未満は通る。
        let o = run_js("psexec.run({host:'h', args:'x'.repeat(1000000)}); 'ok'").expect("run");
        assert_eq!(o.value, serde_json::json!("ok"));
    }

    #[test]
    fn throw_of_null_and_undefined_is_not_oom() {
        let e = run_js("throw null").unwrap_err();
        assert_eq!(e.code, "throw");
        assert_eq!(e.message, "null");
        assert_eq!(e.value, Some(Value::Null));
        let e = run_js("throw undefined").unwrap_err();
        assert_eq!(e.code, "throw");
        assert_eq!(e.message, "undefined");
        assert_eq!(e.value, Some(serde_json::json!("undefined")));
    }

    #[test]
    fn throw_of_cycle_is_unserializable() {
        let e = run_js("const o = {}; o.self = o; throw o").unwrap_err();
        assert_eq!(e.code, "throw");
        assert_eq!(e.value, Some(serde_json::json!("[unserializable]")));
    }

    #[test]
    fn fullwidth_column_and_caret_use_chars_and_display_width() {
        // QuickJS の column は UTF-8 バイト位置（この行では 14）だが、文字位置は 10。
        let line = "let 日本 = ;";
        let (src, caret) = syntax_snippet(line, Some(10));
        assert_eq!(src, line);
        let caret = caret.expect("caret");
        // "let 日本 = " の表示幅: 4 + 2 + 2 + 3 = 11。
        assert_eq!(caret.find('^').unwrap(), 11);
        // 実際の構文エラーでも、列は文字位置・キャレットは表示幅になる。
        let e = run_js("let 日本 = ;").unwrap_err();
        assert_eq!(e.code, "syntax");
        assert_eq!(e.line, Some(1));
        assert_eq!(e.column, Some(10), "column must be char-based");
        assert_eq!(e.caret.expect("caret").find('^').unwrap(), 11);
    }

    #[test]
    fn long_line_caret_stays_under_column() {
        // 400 文字の行の 250 列目（1 始まり）を指すとき、窓を左へずらしてキャレットを合わせる。
        let line: String = (1..=400)
            .map(|i| if i == 250 { ';' } else { 'a' })
            .collect();
        let (src, caret) = syntax_snippet(&line, Some(250));
        assert!(src.starts_with('…'), "source must start with ellipsis");
        assert!(src.ends_with('…'), "source must end with ellipsis");
        let caret_pos = caret.expect("caret").find('^').expect("caret pos");
        let chars: Vec<char> = src.chars().collect();
        assert_eq!(
            chars[caret_pos], ';',
            "caret must be under ';' (caret_pos={caret_pos}, src={src})"
        );
        // 窓内に収まっている。
        assert!(caret_pos < chars.len());
        // 左端より手前には出ない（左に … の 1 文字があるので 0 にはならない）。
        assert!(caret_pos >= 1);
        // 末尾は窓内（column + 100 以内）に収まり、右側にも … が付く。
        assert!(caret_pos < 200, "caret_pos={caret_pos}");
        // 300 文字の行（右端まで窓が届く）では右の … が付かない。
        let short: String = (1..=300)
            .map(|i| if i == 250 { ';' } else { 'a' })
            .collect();
        let (s2, _) = syntax_snippet(&short, Some(250));
        assert!(
            s2.starts_with('…') && !s2.ends_with('…'),
            "s2 ends with: {:?}",
            s2.chars().last()
        );
    }

    #[test]
    fn long_line_error_real_run_matches() {
        // 実際の構文エラーでも、キャレットが指す文字が元の行の column 位置と一致する。
        let mut line: Vec<char> = (1..=300)
            .map(|i| if i == 250 { ';' } else { 'a' })
            .collect();
        line[240] = 'l';
        line[241] = 'e';
        line[242] = 't';
        line[243] = ' ';
        line[244] = 'c';
        line[245] = ' ';
        line[246] = '=';
        line[247] = ' ';
        let line: String = line.into_iter().collect();
        let e = run_js(&line).unwrap_err();
        assert_eq!(e.code, "syntax");
        let col = e.column.expect("column") as usize;
        let src = e.source_line.expect("source line");
        let caret = e.caret.expect("caret");
        let pos = caret.find('^').unwrap();
        let ch = src.chars().nth(pos).unwrap_or(' ');
        let orig = line.chars().nth(col - 1).unwrap_or('?');
        assert_eq!(ch, orig, "col={col} src={src}");
        assert!(src.starts_with('…'), "src={src}");
    }

    #[test]
    fn truncation_is_marked_with_ellipsis() {
        let e = run_js("const n='n'.repeat(300); const m='m'.repeat(5000); const x = new Error(m); x.name = n; throw x").unwrap_err();
        let name = e.name.as_deref().unwrap();
        assert!(
            name.len() <= 256 && name.ends_with('…'),
            "name len {} tail {:?}",
            name.len(),
            name.chars().last()
        );
        assert!(
            e.message.len() <= 4096 && e.message.ends_with('…'),
            "message len {}",
            e.message.len()
        );
        // ちょうど上限なら印は付かない。
        let exact = format!("x{}", "y".repeat(4095)); // 4096 バイト
        assert_eq!(cap_text(&exact, 4096), exact);
    }

    #[test]
    fn missing_position_keeps_code_and_null_fields() {
        // 位置が取れない例外（スタックに eval_script: が無い）でも code は維持し、
        // line / column / caret は null のまま（eval_script 名が変わっても静かに死なない）。
        let mut err = JsError::new("syntax", "unexpected token");
        err.name = Some("SyntaxError".to_string());
        attach_position(&mut err, None);
        assert_eq!(err.code, "syntax");
        assert_eq!(err.line, None);
        assert_eq!(err.column, None);
        assert_eq!(err.caret, None);
        let (st, pos) = format_stack("    at <native>\n    at f (unknown:1:2)\n");
        assert_eq!(pos, None, "no eval_script => no position");
        assert!(st.is_some());
        attach_position(&mut err, pos);
        assert_eq!(err.line, None);
    }

    #[test]
    fn missing_position_keeps_syntax_and_null_fields() {
        // `eval_script` 表記が無いスタック → 位置は取れない（null）。
        let (st, pos) = format_stack("    at native\n    at <native>\n");
        assert_eq!(pos, None);
        assert!(st.unwrap().contains("native"));
        // 位置が無ければキャレットも付けない（source_line は作る）。
        let (src, caret) = syntax_snippet("let c = ;", None);
        assert_eq!(src, "let c = ;");
        assert_eq!(caret, None);
        let (src, caret) = syntax_snippet("let c = ;", Some(9));
        assert_eq!(src, "let c = ;");
        assert_eq!(caret.as_deref(), Some("        ^"));
    }

    #[test]
    fn long_name_and_message_are_capped() {
        let e = run_js("const n='n'.repeat(300); const m='m'.repeat(5000); const x = new Error(m); x.name = n; throw x").unwrap_err();
        assert_eq!(e.code, "error");
        assert!(
            e.name.as_deref().unwrap().len() <= 256,
            "name len {}",
            e.name.as_deref().unwrap().len()
        );
        assert!(e.message.len() <= 4096, "message len {}", e.message.len());
    }

    #[test]
    fn error_keeps_logs_written_before_it() {
        let e = run_js("console.log('before'); throw new Error('x')").unwrap_err();
        assert_eq!(e.code, "error");
        assert_eq!(e.logs, vec!["before".to_string()]);
    }

    #[test]
    fn deep_recursion_stack_is_capped_to_10_frames() {
        let e = run_js("function f(n){ if (n === 0) throw new Error('bottom'); f(n-1) } f(500)")
            .unwrap_err();
        let st = e.stack.expect("stack");
        assert!(
            st.matches("  at ").count() <= 10,
            "frames: {}",
            st.matches("  at ").count()
        );
        assert!(st.len() <= 8 * 1024, "stack bytes {}", st.len());
    }

    #[test]
    fn infinite_loop_is_interrupted() {
        let limits = Limits {
            js_time_ms: 500,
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
    fn raw_body_truncation_aligns_payload_offset() {
        // オブジェクトの payload は `{"stdoutBase64":"`（17 文字）の後ろ。
        // 全体を 4 の倍数で切ると payload が 3 mod 4 にずれるので、相対で丸める。
        let b64 = "QUJD".repeat(100); // 400 文字
        let (v, trunc) = cap_value(serde_json::json!({"stdoutBase64": b64}), 64, true);
        assert!(trunc);
        let s = v.as_str().expect("string");
        let payload = s.strip_prefix("{\"stdoutBase64\":\"").expect("prefix");
        assert_eq!(payload.len(), 44, "payload aligned from its start");
        assert_eq!(payload.len() % 4, 0);
        assert_eq!(s.len(), 61);

        // 2 フィールドあっても、切り詰め位置を含むフィールドの payload が 4 の倍数。
        let (v, trunc) = cap_value(
            serde_json::json!({"stdoutBase64": b64, "stderrBase64": "Zm9v".repeat(100)}),
            64,
            true,
        );
        assert!(trunc);
        let s = v.as_str().expect("string");
        let payload = s
            .strip_prefix("{\"stderrBase64\":\"")
            .expect("stderr prefix");
        assert_eq!(payload.len() % 4, 0);

        // return が base64 文字列そのものなら、引用符を含めず 4 の倍数文字を返す（復号可能）。
        let (v, trunc) = cap_value(Value::String(b64), 64, true);
        assert!(trunc);
        let s = v.as_str().expect("string");
        assert_eq!(s.len(), 64);
        assert_eq!(s.len() % 4, 0);
        assert!(s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'='));

        // raw 以外は従来どおり（4 の倍数に丸めない）。
        let (v, trunc) = cap_value(serde_json::json!("X".repeat(100)), 63, false);
        assert!(trunc);
        assert_eq!(v.as_str().unwrap().len(), 63);

        // raw でも上限以内なら触らない。
        let (v, trunc) = cap_value(serde_json::json!({"stdoutBase64": "QUJD"}), 100, true);
        assert!(!trunc);
        assert!(v.is_object());
    }

    #[test]
    fn raw_truncation_does_not_split_multibyte_char() {
        let (v, trunc) = cap_value(
            serde_json::json!({"stdoutBase64": "あ".repeat(100)}),
            64,
            true,
        );
        assert!(trunc);
        assert!(v.is_string());
        assert!(v.as_str().unwrap().starts_with("{\"stdoutBase64\":\""));
    }

    #[test]
    fn deep_recursion_is_ok() {
        // 既定 2 MiB のスタックで fib(20) 程度の再帰が通ること。
        let o = run_js("function fib(n){return n<2?n:fib(n-1)+fib(n-2)} fib(20)").expect("run");
        assert_eq!(o.value, serde_json::json!(6765));
    }

    #[test]
    fn pause_guard_resumes_on_drop() {
        let dl = Deadline::new();
        dl.configure(40, 10_000);
        dl.start_js();
        {
            let _g = dl.pause_guard();
            std::thread::sleep(std::time::Duration::from_millis(80));
            assert!(!dl.expired(), "paused during host call");
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert!(dl.expired(), "resumed after guard drop");
        dl.clear();
    }

    #[test]
    fn host_calls_pause_js_budget_and_finite_loop_does_not_timeout() {
        // 各ホスト呼び出しは JS 予算 (40ms) より長い 80ms かかる。呼び出し中は
        // 予算が止まり、戻ったら 40ms から張り直されるので、直後の有限ループは
        // 締切超過で誤発火しない。
        let limits = Limits {
            js_time_ms: 40,
            total_time_ms: 10_000,
            ..Limits::default()
        };
        let src = r#"
            const r = psexec.run({host:'h'});
            if (r.expiredDuringCall) throw new Error('expired during run');
            const a = psexec.runAll(['a','b'], {command:'cmd'});
            if (a.some(x => x.expiredDuringCall)) throw new Error('expired during runAll');
            const h = psexec.hosts();
            if (h.expiredDuringCall) throw new Error('expired during hosts');
            let s = 0;
            for (let i = 0; i < 100000; i++) s += i;
            s
        "#;
        let o = run(src, &limits, Arc::new(SleepApi)).expect("finite loop must not time out");
        assert_eq!(o.value, serde_json::json!(4999950000i64));
    }

    #[test]
    fn deadline_remaining_counts_down() {
        let dl = Deadline::new();
        assert_eq!(dl.remaining_ms(), None, "unset means unlimited");
        dl.configure(1000, 2000);
        dl.start_js();
        let r = dl.remaining_ms().expect("limited");
        assert!(r <= 2000 && r > 1900, "remaining was {}", r);
        assert!(!dl.expired(), "js budget just started");
        dl.pause_js();
        assert!(!dl.expired(), "paused js budget never expires");
        dl.resume_js();
        assert!(!dl.expired(), "resumed js budget starts over");
        dl.clear();
        assert_eq!(dl.remaining_ms(), None);
    }

    #[test]
    fn js_budget_is_separate_from_total() {
        let dl = Deadline::new();
        dl.configure(30, 10_000);
        dl.start_js();
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert!(dl.expired(), "js budget (30ms) must expire");
        let rem = dl.remaining_ms().expect("total is limited");
        assert!(
            rem > 9_000,
            "total budget must keep counting down slowly: {}",
            rem
        );
        dl.pause_js();
        assert!(!dl.expired(), "js budget is off during host calls");
        dl.clear();
    }

    #[test]
    fn normal_logs_are_ok() {
        let o = run_js("console.log('hello'); 'done'").expect("run");
        assert_eq!(o.logs, vec!["hello".to_string()]);
        assert!(!o.logs_truncated);
        assert_eq!(o.logs_dropped, 0);
    }
}
