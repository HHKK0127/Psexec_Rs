// SPDX-License-Identifier: MIT OR Apache-2.0
//! クライアント側の実行手順。
//!
//! 責務ごとにサブモジュールへ分割する:
//! - `enumerate`: ドメイン内のコンピュータ列挙（`\\*`）
//! - `sweep`: 残骸（古い転送ファイル・孤児サービス/exe・known.txt）の掃除
//! - `relay`: 子 stdio の中継・Ctrl-C・後始末ガード・トレース
//! - `run`: 実行エントリ（`run` / `dry_run` / `runAll` 用の捕捉実行）
//! - `run_host`: 1 ホスト実行の本体

use std::sync::atomic::{AtomicBool, AtomicIsize};

mod enumerate;
mod relay;
mod run;
mod run_host;
mod sweep;

#[cfg_attr(not(feature = "mcp"), allow(unused_imports))]
pub(crate) use enumerate::{enumerate_domain_hosts, HostEnum, HostEnumError};
#[cfg_attr(not(feature = "mcp"), allow(unused_imports))]
pub(crate) use relay::{install_ctrl_handler, was_interrupted};
pub use run::{dry_run, run};
#[cfg_attr(not(feature = "mcp"), allow(unused_imports))]
pub(crate) use run::{prompt_password, run_host_captured};

static CTRL_HANDLE: AtomicIsize = AtomicIsize::new(0);
/// Ctrl-C を受けた。複数ホストの残りを打ち切るために使う。
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// 並列実行でホストごとの出力を溜める（混在を防ぐため完了時に一括で出す）。
#[derive(Default)]
pub(super) struct Capture {
    pub(super) out: Vec<u8>,
    pub(super) err: Vec<u8>,
    /// 出力上限（`CAPTURE_LIMIT`）で読み捨てが発生したか。
    pub(super) out_truncated: bool,
    pub(super) err_truncated: bool,
}

/// ストリームあたりの取り込み上限。超えたら読み捨てて末尾に注記を付ける。
/// MCP 側の出力上限（`crate::mcp`）も同じ値を使う。
pub(crate) const CAPTURE_LIMIT: usize = 4 * 1024 * 1024;

/// capture 用バッファに足す。上限を超えたら読み捨て、捨てた量を `dropped` に足す。
pub(super) fn capture_append(buf: &mut Vec<u8>, dropped: &mut usize, full: &mut bool, data: &[u8]) {
    if *full {
        *dropped += data.len();
        return;
    }
    if buf.len() + data.len() <= CAPTURE_LIMIT {
        buf.extend_from_slice(data);
    } else {
        let room = CAPTURE_LIMIT - buf.len();
        buf.extend_from_slice(&data[..room]);
        *dropped += data.len() - room;
        *full = true;
    }
}

/// 打ち切った分の注記を末尾に付ける。
pub(super) fn capture_finish(buf: &mut Vec<u8>, dropped: usize) {
    if dropped > 0 {
        buf.extend_from_slice(format!("\n[... truncated {} bytes]", dropped).as_bytes());
    }
}

pub(super) fn rand_suffix() -> String {
    format!("{:08x}", rand::random::<u32>())
}

/// ローカルパスの安定ハッシュ（`-c` のリモート名に使う。再実行で同名を使い回す）。
pub(super) fn fnv8(s: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{:08x}", h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_append_truncates_and_notes_dropped_bytes() {
        let mut buf = vec![b'a'; CAPTURE_LIMIT - 2];
        let mut dropped = 0;
        let mut full = false;
        capture_append(&mut buf, &mut dropped, &mut full, &[b'b'; 10]);
        assert!(full);
        assert_eq!(buf.len(), CAPTURE_LIMIT);
        assert_eq!(&buf[CAPTURE_LIMIT - 2..], b"bb");
        assert_eq!(dropped, 8);
        // 既に打ち切り済みならバッファは伸びず、捨てた量だけ増える。
        capture_append(&mut buf, &mut dropped, &mut full, &[b'c'; 5]);
        assert_eq!(buf.len(), CAPTURE_LIMIT);
        assert_eq!(dropped, 13);
        capture_finish(&mut buf, dropped);
        assert!(buf.ends_with(b"\n[... truncated 13 bytes]"));
    }

    #[test]
    fn capture_finish_without_drop_leaves_buffer_unchanged() {
        let mut buf = b"hello".to_vec();
        capture_finish(&mut buf, 0);
        assert_eq!(buf, b"hello");
    }

    #[test]
    fn fnv8_is_stable_and_distinguishes_inputs() {
        assert_eq!(fnv8("C:\\Windows\\cmd.exe"), fnv8("C:\\Windows\\cmd.exe"));
        assert_ne!(fnv8("C:\\a"), fnv8("C:\\b"));
        assert_eq!(fnv8("x").len(), 8);
    }
}
