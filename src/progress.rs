//! MCP `psexec.runAll` の進捗表示（`indicatif`）。
//!
//! stdout は JSON-RPC 専用なので、進捗は **stderr にだけ** 書く。
//! `ProgressDrawTarget::stderr()` は stderr が TTY でないとき hidden になるため、
//! パイプ・リダイレクト（MCP クライアント配下を含む）では一切出力されない。
//! 画面に出す文字は ASCII だけにして、CP932 コンソールでも崩れないようにする。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use indicatif::{ProgressBar, ProgressStyle};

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

/// 進捗バーを隠した状態で `f` を実行する。
///
/// 表示中のバーが無ければそのまま `f` を呼ぶだけ。バーの描画中に stderr へ
/// 直接書く（ログ行など）と行が壊れるため、その書き込みをここで包む。
pub fn suspend<R>(f: impl FnOnce() -> R) -> R {
    let bar = active().lock().unwrap_or_else(|e| e.into_inner()).clone();
    match bar {
        Some(bar) => bar.suspend(f),
        None => f(),
    }
}

/// `runAll` 1 回分の進捗。ホスト完了ごとに `host_done` を呼ぶ。
///
/// 2 台未満・stderr 非 TTY では何も表示しない（`bar` が `None`）。
pub struct RunProgress {
    bar: Option<ProgressBar>,
    ok: AtomicUsize,
    fail: AtomicUsize,
    finished: AtomicBool,
}

impl RunProgress {
    pub fn start(total: usize) -> Self {
        if total < 2 {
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
        let style = ProgressStyle::with_template("{spinner} [{bar:28}] {pos}/{len} {msg}")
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
            bar.set_message(format!("ok={} fail={} last={}", n_ok, n_fail, host));
            bar.inc(1);
        }
    }

    /// 完了表示で終わる（bar が hidden のときは何も書かない）。
    pub fn finish(&self) {
        if self.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(bar) = &self.bar {
            unregister();
            bar.disable_steady_tick();
            let ok = self.ok.load(Ordering::Relaxed);
            let fail = self.fail.load(Ordering::Relaxed);
            bar.finish_with_message(format!("done ok={} fail={}", ok, fail));
        }
    }
}

impl Drop for RunProgress {
    fn drop(&mut self) {
        if !self.finished.swap(true, Ordering::SeqCst) {
            if let Some(bar) = &self.bar {
                unregister();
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

    #[derive(Debug, Clone)]
    struct TestTerm(Arc<Mutex<Vec<u8>>>);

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
            self.0.lock().unwrap().extend_from_slice(s.as_bytes());
            self.0.lock().unwrap().extend_from_slice(b"\n");
            Ok(())
        }
        fn write_str(&self, s: &str) -> io::Result<()> {
            self.0.lock().unwrap().extend_from_slice(s.as_bytes());
            Ok(())
        }
        fn clear_line(&self) -> io::Result<()> {
            Ok(())
        }
        fn flush(&self) -> io::Result<()> {
            Ok(())
        }
    }

    fn test_progress(total: usize) -> (RunProgress, Arc<Mutex<Vec<u8>>>) {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let term = TestTerm(buf.clone());
        let bar = ProgressBar::with_draw_target(
            Some(total as u64),
            ProgressDrawTarget::term_like(Box::new(term)),
        );
        (RunProgress::init(bar, false, false), buf)
    }

    #[test]
    fn single_host_has_no_bar() {
        let p = RunProgress::start(1);
        assert!(p.bar.is_none());
        assert!(p.finished.load(Ordering::Relaxed));
        let p = RunProgress::start(0);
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
    fn counts_and_finish_message() {
        let (p, buf) = test_progress(3);
        p.host_done("h1", true);
        p.host_done("h2", false);
        assert_eq!(p.ok.load(Ordering::Relaxed), 1);
        assert_eq!(p.fail.load(Ordering::Relaxed), 1);
        let bar = p.bar.as_ref().unwrap();
        assert_eq!(bar.position(), 2);
        p.host_done("h3", true);
        assert_eq!(p.ok.load(Ordering::Relaxed), 2);
        p.finish();
        assert!(p.finished.load(Ordering::Relaxed));
        let out = String::from_utf8_lossy(&buf.lock().unwrap()).into_owned();
        assert!(out.contains("3/3"), "output={:?}", out);
        assert!(out.contains("done ok=2 fail=1"), "output={:?}", out);
        // 二重の finish は無害
        p.finish();
    }

    #[test]
    fn suspend_runs_closure_without_panic() {
        let (p, _buf) = test_progress(2);
        let mut hit = false;
        suspend(|| hit = true);
        assert!(hit);
        p.finish();
        // 終了後はアクティブバーが外れている
        let mut hit2 = false;
        suspend(|| hit2 = true);
        assert!(hit2);
    }
}
