//! Code Mode（`execute` ツール）の JavaScript エンジン境界。
//!
//! エンジン（現行: `rquickjs` = QuickJS）はこのモジュールに閉じ込める。
//! 差し替え時（例: `boa`）はここだけを直す。上位（`mcp.rs`）はエンジンの API を知らない。
//!
//! **同期のみ。** プロミスとイベントループは持ち込まない。
//!
//! スクリプトから見えるのは `psexec.*` と `console.log` だけ。FS・ネットワーク・
//! `eval` 経由の外部コード取得は与えない。`psexec.*` の実体は [`PsexecApi`] を
//! 実装した側（`mcp.rs`）が持ち、ここはその呼び出しだけを行う。

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;

/// `execute` から見える `psexec.*` の実体。エンジンから呼ばれる。
pub trait PsexecApi {
    /// `psexec.run(opts)`。`opts` は JSON オブジェクト。
    /// 戻り値はそのまま JS の値になる（`ok` / `exitCode` / `stdout` / `stderr` など）。
    fn run(&self, opts: &Value) -> Value;

    /// `psexec.runAll(hosts, opts)`。結果は**入力順**。
    /// 既定は逐次。並列にしたい実装は上書きする（`opts.parallel`）。
    fn run_all(&self, hosts: &[String], opts: &Value) -> Vec<Value> {
        hosts
            .iter()
            .map(|h| {
                let mut o = opts.clone();
                if let Some(obj) = o.as_object_mut() {
                    obj.insert("host".to_string(), Value::String(h.clone()));
                }
                self.run(&o)
            })
            .collect()
    }

    /// `psexec.hosts(opts)`。成功時は `{hosts, total, truncated, partial, enum_error}`。
    /// 失敗時は `Err(<throw する値>)`（`win32` / `timeout` / `TypeError`）。
    fn hosts(&self, _opts: &Value) -> Result<Value, Value> {
        Ok(serde_json::json!({
            "hosts": [], "total": 0, "truncated": false,
            "partial": false, "enum_error": null
        }))
    }
}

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
pub fn run(script: &str, limits: &Limits, api: Rc<dyn PsexecApi>) -> Result<Outcome, JsError> {
    let rt = rquickjs::Runtime::new().map_err(|e| JsError::new(format!("engine init: {}", e)))?;
    rt.set_memory_limit(limits.memory_bytes);
    rt.set_max_stack_size(limits.stack_bytes);
    // 時間切れで割り込む（true を返すと QuickJS が中断する）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(limits.time_ms);
    rt.set_interrupt_handler(Some(Box::new(move || std::time::Instant::now() >= deadline)));

    let ctx = rquickjs::Context::full(&rt)
        .map_err(|e| JsError::new(format!("context init: {}", e)))?;

    ctx.with(|ctx| {
        let logs: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        install_console(&ctx, &logs)?;
        install_psexec(&ctx, api)?;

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
        let logs = logs.borrow().clone();
        Ok(Outcome { value, logs })
    })
}

/// `console.log(...)` を `logs` に溜める。子の出力（`psexec.run` の stdout）とは混ぜない。
fn install_console<'js>(
    ctx: &rquickjs::Ctx<'js>,
    logs: &Rc<RefCell<Vec<String>>>,
) -> Result<(), JsError> {
    let console = rquickjs::Object::new(ctx.clone()).map_err(js_err)?;
    let logs = logs.clone();
    // 注意: クロージャに JS の値（Function 等）を持たせると、それが JS 側に保持されて
    // 循環参照になり、ランタイム破棄時に `list_empty(&rt->gc_obj_list)` で落ちる。
    // 必要な JS 関数は呼び出しごとにグローバルから取る。
    let log = rquickjs::Function::new(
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
                        .unwrap_or_else(|_| "<error>".into())
                })
                .collect();
            logs.borrow_mut().push(parts.join(" "));
        },
    )
    .map_err(js_err)?;
    console.set("log", log).map_err(js_err)?;
    ctx.globals().set("console", console).map_err(js_err)?;
    Ok(())
}

/// `psexec.run(opts)` / `psexec.runAll(hosts, opts)` / `psexec.hosts()` を生やす。
fn install_psexec<'js>(
    ctx: &rquickjs::Ctx<'js>,
    api: Rc<dyn PsexecApi>,
) -> Result<(), JsError> {
    let psexec = rquickjs::Object::new(ctx.clone()).map_err(js_err)?;

    let api_run = api.clone();
    let run = rquickjs::Function::new(
        ctx.clone(),
        move |ctx: rquickjs::Ctx<'js>,
              opts: rquickjs::Value<'js>|
              -> Result<rquickjs::Value<'js>, rquickjs::Error> {
            let json = js_to_json(&ctx, opts)?;
            let result = api_run.run(&json);
            json_to_js(&ctx, &result)
        },
    )
    .map_err(js_err)?;
    psexec.set("run", run).map_err(js_err)?;

    let api_all = api.clone();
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
            let results = api_all.run_all(&host_list, &opts_json);
            json_to_js(&ctx, &Value::Array(results))
        },
    )
    .map_err(js_err)?;
    psexec.set("runAll", run_all).map_err(js_err)?;

    let api_hosts = api.clone();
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
            match api_hosts.hosts(&opts_json) {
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
    JsError::new(e.to_string())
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

    /// 何もしない API（エンジン単体テスト用）。
    struct NoApi;
    impl PsexecApi for NoApi {
        fn run(&self, _opts: &Value) -> Value {
            serde_json::json!({"ok": false, "error": "no api"})
        }
    }

    fn run_js(src: &str) -> Result<Outcome, JsError> {
        run(src, &Limits::default(), Rc::new(NoApi))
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
    fn syntax_error_is_reported() {
        let e = run_js("this is not js").unwrap_err();
        assert!(!e.message.is_empty());
    }

    #[test]
    fn infinite_loop_is_interrupted() {
        let limits = Limits {
            time_ms: 500,
            ..Limits::default()
        };
        let start = std::time::Instant::now();
        let r = run("for(;;){}", &limits, Rc::new(NoApi));
        assert!(r.is_err(), "must be interrupted");
        assert!(start.elapsed().as_secs() < 5);
    }
}
