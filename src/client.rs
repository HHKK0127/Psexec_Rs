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
