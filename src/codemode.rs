// SPDX-License-Identifier: MIT OR Apache-2.0
//! Code Mode のホスト側で共有する型（実行予算と構造化エラー）。
//!
//! JavaScript エンジン（`jsengine`）は `mcp` feature に依存するが、[`Deadline`] は
//! クライアント（`client`）、[`JsError`] は診断描画（`diag`）でも使うため、
//! このモジュールは feature に関係なくコンパイルする。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::Value;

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
    #[cfg(feature = "mcp")]
    pub(crate) fn new(code: &str, message: impl Into<String>) -> Self {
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
