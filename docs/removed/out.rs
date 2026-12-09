//! stdout 抑止機構。
//!
//! MCP の stdio トランスポートでは stdout が JSON-RPC 専用になるため、
//! アプリ側の進捗表示が stdout に混ざるとプロトコルが壊れる。
//! `silence_stdout()` を呼ぶと、以降 `outln!` は stderr へ流れる。
//!
//! 注意: `set_output_capture` は未安定であり、`SetStdHandle` は tokio が
//! 保持する stdout ハンドルには効かない。そのため「出力先を差し替える」
//! この方式を採る。

use std::sync::atomic::{AtomicBool, Ordering};

static QUIET_STDOUT: AtomicBool = AtomicBool::new(false);

/// stdout を塞ぐ（MCP モード開始時に呼ぶ）。
pub fn silence_stdout() {
    QUIET_STDOUT.store(true, Ordering::Relaxed);
}

/// stdout 抑止中かどうか。
pub fn quiet() -> bool {
    QUIET_STDOUT.load(Ordering::Relaxed)
}

/// 進捗表示用マクロ。
///
/// 通常は `println!` と同じだが、MCP モード（`silence_stdout()` 済み）では
/// stdout を汚さないよう stderr へ流す。
#[macro_export]
macro_rules! outln {
    () => {
        if $crate::out::quiet() { eprintln!() } else { println!() }
    };
    ($($arg:tt)*) => {
        if $crate::out::quiet() { eprintln!($($arg)*) } else { println!($($arg)*) }
    };
}
