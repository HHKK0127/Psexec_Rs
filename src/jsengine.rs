//! Code Mode（`execute` ツール）の JavaScript エンジン境界。
//!
//! エンジン（現行: `rquickjs` = QuickJS）はこのモジュールに閉じ込める。
//! 差し替え時（例: `boa`）はここだけを直す。上位（`mcp.rs`）はエンジンの API を知らない。
//!
//! **同期のみ。** プロミスとイベントループは持ち込まない。

use serde_json::Value;

/// 実行の上限。
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// スクリプト全体の実行時間（ミリ秒）。
    pub time_ms: u64,
    /// JS ヒープの上限（バイト）。
    pub memory_bytes: usize,
    /// スタックの上限（バイト）。
    pub stack_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            time_ms: 600_000,
            memory_bytes: 128 * 1024 * 1024,
            stack_bytes: 1024 * 1024,
        }
    }
}

/// 実行結果。
#[derive(Debug, Default)]
pub struct Outcome {
    /// スクリプト最後の式（JSON 化）。`undefined` は `null` にする。
    pub value: Value,
    /// `console.log` の出力。
    pub logs: Vec<String>,
}

/// 実行エラー。`line` / `column` は分かるときだけ入る。
#[derive(Debug)]
pub struct JsError {
    pub message: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl JsError {
    fn new(message: impl Into<String>) -> Self {
        JsError {
            message: message.into(),
            line: None,
            column: None,
        }
    }
}

impl std::fmt::Display for JsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)?;
        match (self.line, self.column) {
            (Some(l), Some(c)) => write!(f, " (line {}, column {})", l, c),
            (Some(l), None) => write!(f, " (line {})", l),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for JsError {}

/// スクリプトを同期実行し、最後の式とログを返す。
pub fn run(script: &str, limits: &Limits) -> Result<Outcome, JsError> {
    let rt = rquickjs::Runtime::new().map_err(|e| JsError::new(format!("engine init: {}", e)))?;
    rt.set_memory_limit(limits.memory_bytes);
    rt.set_max_stack_size(limits.stack_bytes);
    // 時間切れで割り込む（true を返すと QuickJS が中断する）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(limits.time_ms);
    rt.set_interrupt_handler(Some(Box::new(move || std::time::Instant::now() >= deadline)));

    let ctx = rquickjs::Context::full(&rt)
        .map_err(|e| JsError::new(format!("context init: {}", e)))?;

    ctx.with(|ctx| {
        let v: rquickjs::Value = ctx
            .eval(script.as_bytes())
            .map_err(|e| map_eval_error(&ctx, e))?;
        let value = if v.is_undefined() {
            Value::Null
        } else {
            // 値を JSON 化するのはエンジンに任せる（手書きの変換より漏れが少ない）。
            let stringify: rquickjs::Function = ctx
                .eval("(v) => JSON.stringify(v)")
                .map_err(|e| map_eval_error(&ctx, e))?;
            let s: String = stringify
                .call((v,))
                .map_err(|e| map_eval_error(&ctx, e))?;
            serde_json::from_str(&s).unwrap_or(Value::Null)
        };
        Ok(Outcome {
            value,
            logs: Vec::new(),
        })
    })
}

/// `rquickjs::Error` を `JsError` へ。例外は `catch()` の値を文字列化する。
fn map_eval_error<'js>(ctx: &rquickjs::Ctx<'js>, e: rquickjs::Error) -> JsError {
    if matches!(e, rquickjs::Error::Exception) {
        let thrown = ctx.catch();
        return JsError::new(thrown_to_string(ctx, thrown));
    }
    JsError::new(e.to_string())
}

/// 例外値から `stack`（あれば）または `String()` の結果を取り出す。
fn thrown_to_string<'js>(ctx: &rquickjs::Ctx<'js>, v: rquickjs::Value<'js>) -> String {
    let f: rquickjs::Function =
        match ctx.eval("(e) => (e && e.stack) ? String(e.stack) : String(e)") {
            Ok(f) => f,
            Err(_) => return "exception".to_string(),
        };
    f.call::<_, String>((v,))
        .unwrap_or_else(|_| "exception".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_script_is_undefined() {
        let o = run("", &Limits::default()).expect("run");
        assert_eq!(o.value, Value::Null);
        assert!(o.logs.is_empty());
    }

    #[test]
    fn last_expression_is_returned() {
        let o = run("1 + 1", &Limits::default()).expect("run");
        assert_eq!(o.value, serde_json::json!(2));
    }

    #[test]
    fn object_is_jsonified() {
        let o = run("({a: 1, b: [2, 3]})", &Limits::default()).expect("run");
        assert_eq!(o.value, serde_json::json!({"a": 1, "b": [2, 3]}));
    }

    #[test]
    fn syntax_error_is_reported() {
        let e = run("this is not js", &Limits::default()).unwrap_err();
        assert!(!e.message.is_empty());
    }

    #[test]
    fn infinite_loop_is_interrupted() {
        let limits = Limits {
            time_ms: 500,
            ..Limits::default()
        };
        let start = std::time::Instant::now();
        let r = run("for(;;){}", &limits);
        assert!(r.is_err(), "must be interrupted");
        assert!(start.elapsed().as_secs() < 5);
    }
}
