// SPDX-License-Identifier: MIT OR Apache-2.0
//! 出力の文字コード変換（クライアント側）。
//!
//! サービスの `GetOEMCP()` を `STARTED` で受け取り、`--encoding` に従って
//! 子の stdout / stderr を UTF-8 へ変換する。既定は `auto`。
//! 読み取りはチャンク単位なので、マルチバイトが境界で割れる。`Decoder` が
//! 未完の末尾バイト（最大1バイト）を持ち越して組み立てる。

use windows_sys::Win32::Globalization::{MultiByteToWideChar, WideCharToMultiByte, CP_UTF8};

/// `--encoding` の値。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncMode {
    Auto,
    Utf8,
    Cp932,
    Raw,
}

impl Default for EncMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl EncMode {
    /// CLI の文字列を解釈する。不明なら `None`（呼び出し側で `-2`）。
    /// `sjis` は `cp932` の別名。
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "utf8" | "utf-8" => Some(Self::Utf8),
            "cp932" | "sjis" | "shift_jis" | "shift-jis" => Some(Self::Cp932),
            "raw" => Some(Self::Raw),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Utf8 => "utf8",
            Self::Cp932 => "cp932",
            Self::Raw => "raw",
        }
    }
}

/// 変換元のコードページを決める。`None` は変換しない（素通し）。
///
/// `auto` は OEM コードページが 932 のときだけ CP932 として変換する。
/// 65001 や ASCII 互換の単バイト（1252 / 437 など）は変換しない。
pub fn resolve_cp(mode: EncMode, oem_cp: u32) -> Option<u32> {
    match mode {
        EncMode::Raw | EncMode::Utf8 => None,
        EncMode::Cp932 => Some(932),
        EncMode::Auto => {
            if oem_cp == 932 {
                Some(932)
            } else {
                None
            }
        }
    }
}

/// バイト列を `cp` から UTF-8 へ変換する。変換に失敗したら元のバイト列を返す。
pub fn to_utf8(bytes: &[u8], cp: u32) -> Vec<u8> {
    if bytes.is_empty() {
        return Vec::new();
    }
    unsafe {
        let n = MultiByteToWideChar(
            cp,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            std::ptr::null_mut(),
            0,
        );
        if n <= 0 {
            return bytes.to_vec();
        }
        let mut wide = vec![0u16; n as usize];
        let n2 = MultiByteToWideChar(
            cp,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            n,
        );
        if n2 <= 0 {
            return bytes.to_vec();
        }
        let m = WideCharToMultiByte(
            CP_UTF8,
            0,
            wide.as_ptr(),
            n2,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        if m <= 0 {
            return bytes.to_vec();
        }
        let mut out = vec![0u8; m as usize];
        let m2 = WideCharToMultiByte(
            CP_UTF8,
            0,
            wide.as_ptr(),
            n2,
            out.as_mut_ptr(),
            m,
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        if m2 <= 0 {
            return bytes.to_vec();
        }
        out.truncate(m2 as usize);
        out
    }
}

/// CP932 の先行バイト（後続バイトが続く）。
fn is_cp932_lead(b: u8) -> bool {
    (0x81..=0x9F).contains(&b) || (0xE0..=0xFC).contains(&b)
}

/// 未完の末尾バイトを除いた、変換してよい先頭部分の長さ。
fn complete_prefix(buf: &[u8]) -> usize {
    let mut i = 0;
    while i < buf.len() {
        if is_cp932_lead(buf[i]) {
            if i + 1 < buf.len() {
                i += 2;
            } else {
                break;
            }
        } else {
            i += 1;
        }
    }
    i
}

/// チャンクをまたいでマルチバイトを組み立てる変換器。
pub struct Decoder {
    cp: Option<u32>,
    pending: Vec<u8>,
}

impl Decoder {
    pub fn new(cp: Option<u32>) -> Self {
        Self { cp, pending: Vec::new() }
    }

    /// チャンクを受け取り、変換済みの UTF-8 を `out` に足す。
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) {
        let Some(cp) = self.cp else {
            out.extend_from_slice(chunk);
            return;
        };
        if chunk.is_empty() {
            return;
        }
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(chunk);
        let cut = complete_prefix(&buf);
        if cut > 0 {
            out.extend_from_slice(&to_utf8(&buf[..cut], cp));
        }
        self.pending = buf[cut..].to_vec();
    }

    /// ストリーム終端。持ち越した未完バイトがあれば、そのまま変換を試みる。
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        if let Some(cp) = self.cp {
            if !self.pending.is_empty() {
                let b = std::mem::take(&mut self.pending);
                out.extend_from_slice(&to_utf8(&b, cp));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_modes() {
        assert_eq!(EncMode::parse("auto"), Some(EncMode::Auto));
        assert_eq!(EncMode::parse("UTF8"), Some(EncMode::Utf8));
        assert_eq!(EncMode::parse("sjis"), Some(EncMode::Cp932));
        assert_eq!(EncMode::parse("cp932"), Some(EncMode::Cp932));
        assert_eq!(EncMode::parse("raw"), Some(EncMode::Raw));
        assert_eq!(EncMode::parse("bogus"), None);
    }

    #[test]
    fn resolve_auto_only_for_932() {
        assert_eq!(resolve_cp(EncMode::Auto, 932), Some(932));
        assert_eq!(resolve_cp(EncMode::Auto, 65001), None);
        assert_eq!(resolve_cp(EncMode::Auto, 1252), None);
        assert_eq!(resolve_cp(EncMode::Raw, 932), None);
        assert_eq!(resolve_cp(EncMode::Cp932, 437), Some(932));
    }

    #[test]
    fn passthrough_when_no_cp() {
        let mut d = Decoder::new(None);
        let mut out = Vec::new();
        d.push(&[0x93, 0xFA], &mut out);
        d.finish(&mut out);
        assert_eq!(out, vec![0x93, 0xFA]);
    }

    #[test]
    fn cp932_split_across_chunks() {
        // "日本語" = 93 FA 96 7B 8C EA（CP932）
        let mut d = Decoder::new(Some(932));
        let mut out = Vec::new();
        d.push(&[0x93], &mut out);
        assert!(out.is_empty(), "lead byte must be held over");
        d.push(&[0xFA, 0x96, 0x7B, 0x8C], &mut out);
        d.push(&[0xEA], &mut out);
        d.finish(&mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "日本語");
    }

    #[test]
    fn cp932_byte_at_a_time() {
        let bytes = [0x93u8, 0xFA, 0x96, 0x7B, 0x8C, 0xEA];
        let mut d = Decoder::new(Some(932));
        let mut out = Vec::new();
        for b in bytes {
            d.push(&[b], &mut out);
        }
        d.finish(&mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "日本語");
    }

    #[test]
    fn cp932_ascii_passthrough() {
        let mut d = Decoder::new(Some(932));
        let mut out = Vec::new();
        d.push(b"hello", &mut out);
        d.finish(&mut out);
        assert_eq!(out, b"hello");
    }
}
