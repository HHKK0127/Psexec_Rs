//! MCP `psexec.runAll` の進捗表示（`indicatif`）。
//!
//! stdout は JSON-RPC 専用なので、進捗は **stderr にだけ** 書く。
//! `ProgressDrawTarget::stderr()` は stderr が TTY でないとき hidden になるため、
//! パイプ・リダイレクト（MCP クライアント配下を含む）では一切出力されない。
//!
//! 画面に出す文字は **ASCII のみ**。`console` crate は既定機能では
//! `--console-encoding` を解釈しないため、CP932 コンソールでも化けないよう
//! ホスト名などは `ascii_label` で ASCII に落とす。
//! また、色付きテンプレートを使わないので `console` の
//! `is_a_color_terminal`（Windows の VT モード変更）は呼ばれない。

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use indicatif::{ProgressBar, ProgressStyle};

/// 画面に出すテンプレート。すべて ASCII（色指定なし）。
const TEMPLATE: &str = "{spinner} [{bar:28}] {pos}/{len} {msg}";
/// 進捗メッセージに載せるホスト名の最大文字数。
const LABEL_MAX: usize = 48;

/// 現在表示中のバー。ログ行がバーに混ざらないよう `suspend` で一時停止する。
static ACTIVE: OnceLock<Mutex<Option<ProgressBar>>> = OnceLock::new();

fn active() -> &'static Mutex<Option<ProgressBar>> {
    ACTIVE.get_or_init(|| Mutex::new(None))
}

fn register(bar: &ProgressBar) {
    *active().lock().unwrap_or_else(|e| e.into_inner()) = Some(bar.clone());
}

fn unregister() {
    *active().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

thread_local! {
    /// 同一スレッドで `suspend` が入れ子になったか（indicatif の内部ロック再入を避ける）。
    static IN_SUSPEND: Cell<bool> = const { Cell::new(false) };
}

struct SuspendGuard;

impl SuspendGuard {
    fn enter() -> Self {
        IN_SUSPEND.with(|c| c.set(true));
        Self
    }
}

impl Drop for SuspendGuard {
    fn drop(&mut self) {
        IN_SUSPEND.with(|c| c.set(false));
    }
}

/// 進捗バーを隠した状態で `f` を実行する。
///
/// 表示中のバーが無ければそのまま `f` を呼ぶだけ。バーの描画中に stderr へ
/// 直接書く（ログ行など）と行が壊れるため、その書き込みをここで包む。
///
/// 入れ子で呼ばれた場合は `f` をそのまま実行する。`indicatif` の `suspend` は
/// 内部状態をロックしたままクロージャを呼ぶため、再入するとデッドロックする。
pub fn suspend<R>(f: impl FnOnce() -> R) -> R {
    if IN_SUSPEND.with(|c| c.get()) {
        return f();
    }
    let _guard = SuspendGuard::enter();
    let bar = active().lock().unwrap_or_else(|e| e.into_inner()).clone();
    match bar {
        Some(bar) => bar.suspend(f),
        None => f(),
    }
}

/// `--no-progress` がコマンドラインにあるか。
pub fn parse_no_progress(args: &[String]) -> bool {
    args.iter().any(|a| a == "--no-progress")
}

fn env_nonempty(name: &str) -> bool {
    matches!(std::env::var_os(name), Some(v) if !v.is_empty())
}

fn env_dumb() -> bool {
    std::env::var("TERM").map(|t| t == "dumb").unwrap_or(false)
}

/// 進捗バーを出す条件（TTY かどうかは `indicatif` 側で hidden 判定される）。
fn should_show(
    total: usize,
    cli_no_progress: bool,
    env_no_progress: bool,
    term_dumb: bool,
) -> bool {
    total >= 2 && !cli_no_progress && !env_no_progress && !term_dumb
}

/// ホスト名やラベルを ASCII 印字可能文字だけに落とす（最大 `LABEL_MAX` 文字）。
fn ascii_label(s: &str) -> String {
    let mut out = String::new();
    let mut n = 0usize;
    for ch in s.chars() {
        if n >= LABEL_MAX {
            break;
        }
        out.push(if ch.is_ascii_graphic() || ch == ' ' {
            ch
        } else {
            '?'
        });
        n += 1;
    }
    if out.is_empty() {
        out.push('?');
    }
    out
}

fn summary_line(ok: usize, fail: usize) -> String {
    format!("done ok={} fail={}", ok, fail)
}

/// `runAll` 1 回分の進捗。ホスト完了ごとに `host_done` を呼ぶ。
///
/// 2 台未満・stderr 非 TTY・`--no-progress`・`NO_PROGRESS`・`TERM=dumb` では
/// 何も表示しない（`bar` が `None`）。
pub struct RunProgress {
    bar: Option<ProgressBar>,
    ok: AtomicUsize,
    fail: AtomicUsize,
    finished: AtomicBool,
}

impl RunProgress {
    pub fn start(total: usize, cli_no_progress: bool) -> Self {
        if !should_show(
            total,
            cli_no_progress,
            env_nonempty("NO_PROGRESS"),
            env_dumb(),
        ) {
            return Self::empty();
        }
        let bar = ProgressBar::new(total as u64);
        Self::init(bar, true, true)
    }

    fn empty() -> Self {
        Self {
            bar: None,
            ok: AtomicUsize::new(0),
            fail: AtomicUsize::new(0),
            finished: AtomicBool::new(true),
        }
    }

    fn init(bar: ProgressBar, register_global: bool, steady: bool) -> Self {
        if bar.is_hidden() {
            return Self::empty();
        }
        // `console` crate が色判定の初期化で VT モードを直接変えるため、
        // バーを描き始める前に元のモードを記録しておき終了時に戻す。
        crate::terminal::ensure_vt();
        let style = ProgressStyle::with_template(TEMPLATE)
            .expect("valid progress template")
            .progress_chars("=>-")
            .tick_chars("|/-\\ ");
        bar.set_style(style);
        bar.set_message("starting");
        if steady {
            bar.enable_steady_tick(Duration::from_millis(250));
        }
        if register_global {
            register(&bar);
        }
        Self {
            bar: Some(bar),
            ok: AtomicUsize::new(0),
            fail: AtomicUsize::new(0),
            finished: AtomicBool::new(false),
        }
    }

    /// 1 ホスト完了。`ok` は `run` の結果 JSON の `ok` フィールドと同じ。
    pub fn host_done(&self, host: &str, ok: bool) {
        let (n_ok, n_fail) = if ok {
            (
                self.ok.fetch_add(1, Ordering::Relaxed) + 1,
                self.fail.load(Ordering::Relaxed),
            )
        } else {
            (
                self.ok.load(Ordering::Relaxed),
                self.fail.fetch_add(1, Ordering::Relaxed) + 1,
            )
        };
        if let Some(bar) = &self.bar {
            bar.set_message(format!(
                "ok={} fail={} last={}",
                n_ok,
                n_fail,
                ascii_label(host)
            ));
            bar.inc(1);
        }
    }

    /// バーを消してからサマリを 1 行書く（hidden のときは何も書かない）。
    pub fn finish(&self) {
        if self.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(bar) = &self.bar {
            unregister();
            bar.disable_steady_tick();
            bar.finish_and_clear();
            let ok = self.ok.load(Ordering::Relaxed);
            let fail = self.fail.load(Ordering::Relaxed);
            crate::terminal::err_line(&summary_line(ok, fail));
        }
    }
}

impl Drop for RunProgress {
    fn drop(&mut self) {
        if !self.finished.swap(true, Ordering::SeqCst) {
            if let Some(bar) = &self.bar {
                unregister();
                bar.disable_steady_tick();
                bar.finish_and_clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use indicatif::{ProgressDrawTarget, TermLike};
    use std::io;
    use std::sync::Arc;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[derive(Debug)]
    struct TestCapture {
        buf: Arc<Mutex<Vec<u8>>>,
        clears: Arc<AtomicUsize>,
    }

    impl TestCapture {
        fn new() -> (Self, TestTerm) {
            let buf = Arc::new(Mutex::new(Vec::new()));
            let clears = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    buf: buf.clone(),
                    clears: clears.clone(),
                },
                TestTerm { buf, clears },
            )
        }

        fn bytes(&self) -> Vec<u8> {
            self.buf.lock().unwrap().clone()
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.bytes()).into_owned()
        }
    }

    #[derive(Debug, Clone)]
    struct TestTerm {
        buf: Arc<Mutex<Vec<u8>>>,
        clears: Arc<AtomicUsize>,
    }

    impl TermLike for TestTerm {
        fn width(&self) -> u16 {
            120
        }
        fn move_cursor_up(&self, _n: usize) -> io::Result<()> {
            Ok(())
        }
        fn move_cursor_down(&self, _n: usize) -> io::Result<()> {
            Ok(())
        }
        fn move_cursor_right(&self, _n: usize) -> io::Result<()> {
            Ok(())
        }
        fn move_cursor_left(&self, _n: usize) -> io::Result<()> {
            Ok(())
        }
        fn write_line(&self, s: &str) -> io::Result<()> {
            let mut b = self.buf.lock().unwrap();
            b.extend_from_slice(s.as_bytes());
            b.extend_from_slice(b"\n");
            Ok(())
        }
        fn write_str(&self, s: &str) -> io::Result<()> {
            self.buf.lock().unwrap().extend_from_slice(s.as_bytes());
            Ok(())
        }
        fn clear_line(&self) -> io::Result<()> {
            self.clears.fetch_add(1, Ordering::Relaxed);
            self.buf.lock().unwrap().extend_from_slice(b"\x1b[2K");
            Ok(())
        }
        fn flush(&self) -> io::Result<()> {
            Ok(())
        }
    }

    fn test_progress(total: usize) -> (RunProgress, TestCapture) {
        let (cap, term) = TestCapture::new();
        let bar = ProgressBar::with_draw_target(
            Some(total as u64),
            ProgressDrawTarget::term_like(Box::new(term)),
        );
        (RunProgress::init(bar, false, false), cap)
    }

    fn has_active_bar() -> bool {
        active().lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    #[test]
    fn single_host_has_no_bar() {
        let p = RunProgress::start(1, false);
        assert!(p.bar.is_none());
        assert!(p.finished.load(Ordering::Relaxed));
        let p = RunProgress::start(0, false);
        assert!(p.bar.is_none());
    }

    #[test]
    fn hidden_target_emits_nothing() {
        let bar = ProgressBar::with_draw_target(Some(3), ProgressDrawTarget::hidden());
        let p = RunProgress::init(bar, false, false);
        assert!(p.bar.is_none());
        p.host_done("h1", true);
        p.finish();
    }

    #[test]
    fn suppression_conditions() {
        assert!(should_show(2, false, false, false));
        assert!(!should_show(1, false, false, false));
        assert!(!should_show(2, true, false, false));
        assert!(!should_show(2, false, true, false));
        assert!(!should_show(2, false, false, true));
        assert!(parse_no_progress(&["--no-progress".to_string()]));
        assert!(!parse_no_progress(&["--color=never".to_string()]));
        // `--no-progress` 指定時は start が空の RunProgress を返す。
        let p = RunProgress::start(3, true);
        assert!(p.bar.is_none());
        assert!(p.finished.load(Ordering::Relaxed));
        p.host_done("h1", true);
        p.finish();
    }

    #[test]
    fn counts_and_finish_clears_bar() {
        let (p, cap) = test_progress(3);
        p.host_done("h1", true);
        p.host_done("h2", false);
        assert_eq!(p.ok.load(Ordering::Relaxed), 1);
        assert_eq!(p.fail.load(Ordering::Relaxed), 1);
        let bar = p.bar.as_ref().unwrap();
        assert_eq!(bar.position(), 2);
        p.host_done("h3", true);
        assert_eq!(p.ok.load(Ordering::Relaxed), 2);
        assert_eq!(summary_line(2, 1), "done ok=2 fail=1");
        p.finish();
        assert!(p.finished.load(Ordering::Relaxed));
        let out = cap.text();
        assert!(out.contains("3/3"), "output={:?}", out);
        // バー自体には done 行を残さない（finish_and_clear の後にサマリを別書きする）。
        assert!(!out.contains("done ok"), "output={:?}", out);
        // 二重の finish は無害
        p.finish();
    }

    #[test]
    fn non_ascii_host_stays_ascii() {
        let (p, cap) = test_progress(2);
        p.host_done("ホストA", true);
        p.host_done("bad\x01name", false);
        p.finish();
        let bytes = cap.bytes();
        assert!(
            bytes.iter().all(|b| *b < 0x80),
            "non-ASCII bytes in progress output: {:?}",
            String::from_utf8_lossy(&bytes)
        );
        assert!(summary_line(2, 1).is_ascii());
        assert_eq!(ascii_label("ホストA"), "???A");
        assert_eq!(ascii_label(""), "?");
    }

    #[test]
    fn early_drop_clears_bar() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (p, cap) = test_progress(3);
        register(p.bar.as_ref().unwrap());
        assert!(has_active_bar());
        p.host_done("h1", true);
        let clears_before = cap.clears.load(Ordering::Relaxed);
        drop(p);
        assert!(!has_active_bar());
        assert!(cap.clears.load(Ordering::Relaxed) > clears_before);
    }

    #[test]
    fn suspend_reenters_without_deadlock() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (p, _cap) = test_progress(2);
        register(p.bar.as_ref().unwrap());
        let mut n = 0;
        suspend(|| {
            n += 1;
            suspend(|| n += 1);
        });
        assert_eq!(n, 2);
        p.finish();
        assert!(!has_active_bar());
    }

    #[test]
    fn log_line_and_progress_interleave() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (p, cap) = test_progress(2);
        register(p.bar.as_ref().unwrap());
        p.host_done("h1", true);
        let clears_before = cap.clears.load(Ordering::Relaxed);
        suspend(|| {
            cap.buf.lock().unwrap().extend_from_slice(b"LOG_LINE\n");
        });
        assert!(cap.clears.load(Ordering::Relaxed) > clears_before);
        p.host_done("h2", true);
        p.finish();
        let out = cap.text();
        assert!(
            out.contains("\x1b[2KLOG_LINE\n"),
            "log line must follow a line clear: {:?}",
            out
        );
        // ログ行の後ろにバーの再描画が続く。
        let after = out.split("LOG_LINE\n").nth(1).unwrap_or("");
        assert!(
            after.contains("2/2"),
            "bar must redraw after log: {:?}",
            out
        );
    }
}
