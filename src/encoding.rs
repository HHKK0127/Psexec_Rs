// SPDX-License-Identifier: MIT OR Apache-2.0
//! 出力の文字コード自動判定（クライアント側、ストリーム単位）。
//!
//! stdout と stderr は別々の `Decoder` で判定する。`GetOEMCP` は補助に使うだけで、
//! 「子が実際に使った符号化」の代わりにはしない（winget のように CP932 ではなく
//! UTF-8 を吐くツールがあるため）。
//!
//! 判定は状態機械で行う。
//! - `Undecided`: ASCII は即座に素通し。最初の非 ASCII バイトで判定する
//!   （妥当な UTF-8 の先頭バイトなら `Utf8`、そうでなければ `Cp932`）
//! - `Utf8`: 検証しながら素通し。不正シーケンスで `Cp932`（OEM CP が 932 でなければ `Raw`）へ切替
//! - `Cp932`: 先行バイトを1バイト持ち越して `MultiByteToWideChar(932)` → UTF-8
//! - `Raw`: 素通し
//!
//! 先頭の `EF BB BF`（UTF-8 BOM）は剥がす（`Raw` を除く）。

use windows_sys::Win32::Globalization::{MultiByteToWideChar, WideCharToMultiByte, CP_UTF8};

/// `--encoding` の値。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncMode {
    #[default]
    Auto,
    Utf8,
    Cp932,
    Raw,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Undecided,
    Utf8,
    Cp932,
    Raw,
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

/// CP932 の後続バイト。
fn is_cp932_trail(b: u8) -> bool {
    (0x40..=0x7E).contains(&b) || (0x80..=0xFC).contains(&b)
}

/// 妥当な UTF-8 の先頭バイトか。
fn is_valid_utf8_lead(b: u8) -> bool {
    (0xC2..=0xF4).contains(&b)
}

/// UTF-8 の先頭バイトから見た期待バイト数。不正なら 0。
pub(crate) fn utf8_expected_len(lead: u8) -> usize {
    if lead < 0x80 {
        1
    } else if (0xC2..=0xDF).contains(&lead) {
        2
    } else if (0xE0..=0xEF).contains(&lead) {
        3
    } else if (0xF0..=0xF4).contains(&lead) {
        4
    } else {
        0
    }
}

/// `bytes` が妥当な UTF-8 の接頭辞か（未完でも、そこまでが妥当なら true）。
pub(crate) fn utf8_prefix_valid(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            i += 1;
            continue;
        }
        let len = utf8_expected_len(b);
        if len == 0 {
            return false;
        }
        let avail = bytes.len() - i;
        let take = len.min(avail);
        for k in 1..take {
            let c = bytes[i + k];
            let ok = match (b, k) {
                (0xE0, 1) => (0xA0..=0xBF).contains(&c),
                (0xED, 1) => (0x80..=0x9F).contains(&c),
                (0xF0, 1) => (0x90..=0xBF).contains(&c),
                (0xF4, 1) => (0x80..=0x8F).contains(&c),
                _ => (0x80..=0xBF).contains(&c),
            };
            if !ok {
                return false;
            }
        }
        if avail < len {
            return true;
        }
        i += len;
    }
    true
}

/// チャンクをまたいで符号化を判定・変換する。
pub struct Decoder {
    state: State,
    /// 未完の末尾バイト（Cp932 の先行バイト、Utf8 の未完シーケンス）。
    pending: Vec<u8>,
    /// `Undecided` で見たバイト数（64KB で `Raw` に落とす）。
    seen: usize,
    /// 補助に使う OEM コードページ。`Utf8` 検証失敗時の分岐にだけ使う。
    oem_cp: u32,
    /// 先頭の BOM 判定用。
    at_start: bool,
    bom_buf: Vec<u8>,
    /// 途中で符号化を切り替えない（B-2: ストリームごとに固定）。
    fixed: bool,
}

impl Decoder {
    pub fn new(mode: EncMode, oem_cp: u32) -> Self {
        let state = match mode {
            EncMode::Auto => State::Undecided,
            EncMode::Utf8 => State::Utf8,
            EncMode::Cp932 => State::Cp932,
            EncMode::Raw => State::Raw,
        };
        Self {
            state,
            pending: Vec::new(),
            seen: 0,
            oem_cp,
            at_start: true,
            bom_buf: Vec::new(),
            fixed: false,
        }
    }

    /// 一度決まった符号化を途中で切り替えない Decoder。
    /// `Auto` は最初の非 ASCII 文字の UTF-8 シーケンスを検証して `Utf8` / `Cp932` を決め、以降は維持する。
    pub fn new_fixed(mode: EncMode, oem_cp: u32) -> Self {
        let mut d = Self::new(mode, oem_cp);
        d.fixed = true;
        d
    }

    /// 現在の判定状態（テスト用）。
    pub fn state_name(&self) -> &'static str {
        match self.state {
            State::Undecided => "undecided",
            State::Utf8 => "utf8",
            State::Cp932 => "cp932",
            State::Raw => "raw",
        }
    }

    /// チャンクを受け取り、変換済みの UTF-8 を `out` に足す。
    pub fn push(&mut self, chunk: &[u8], out: &mut Vec<u8>) {
        for &b in chunk {
            self.feed(b, out);
        }
    }

    /// ストリーム終端。持ち越したバイトを（あれば）そのまま出す。
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        if self.at_start && !self.bom_buf.is_empty() {
            self.at_start = false;
            let bytes = std::mem::take(&mut self.bom_buf);
            for x in bytes {
                self.feed_now(x, out);
            }
        }
        if self.state == State::Undecided && !self.pending.is_empty() {
            // ストリーム終端まで UTF-8 シーケンスが完成しなかった。CP932 として流す。
            let held = std::mem::take(&mut self.pending);
            self.state = State::Cp932;
            for x in held {
                self.feed_now(x, out);
            }
        }
        match self.state {
            State::Cp932 => {
                if let Some(b) = self.pending.pop() {
                    out.extend_from_slice(&to_utf8(&[b], 932));
                }
            }
            State::Utf8 => {
                if !self.pending.is_empty() {
                    out.extend_from_slice(&self.pending);
                    self.pending.clear();
                }
            }
            State::Undecided | State::Raw => {}
        }
    }

    /// 先頭 BOM を剥がしてから状態機械へ渡す（`Raw` は生バイトを保持する）。
    fn feed(&mut self, b: u8, out: &mut Vec<u8>) {
        if self.state == State::Raw {
            out.push(b);
            return;
        }
        if self.at_start {
            // 先頭が 0xEF でなければ BOM ではない。
            if self.bom_buf.is_empty() && b != 0xEF {
                self.at_start = false;
                self.feed_now(b, out);
                return;
            }
            self.bom_buf.push(b);
            if self.bom_buf.len() < 3 {
                return;
            }
            self.at_start = false;
            let bytes = std::mem::take(&mut self.bom_buf);
            if bytes != [0xEF, 0xBB, 0xBF] {
                for x in bytes {
                    self.feed_now(x, out);
                }
            }
            return;
        }
        self.feed_now(b, out);
    }

    fn feed_now(&mut self, b: u8, out: &mut Vec<u8>) {
        match self.state {
            State::Raw => out.push(b),
            State::Cp932 => {
                if let Some(lead) = self.pending.pop() {
                    if is_cp932_trail(b) {
                        out.extend_from_slice(&to_utf8(&[lead, b], 932));
                    } else {
                        // 先行バイトの後に後続が来なかった。先行だけ出して b をやり直す。
                        out.extend_from_slice(&to_utf8(&[lead], 932));
                        self.feed_now(b, out);
                    }
                } else if is_cp932_lead(b) {
                    self.pending.push(b);
                } else {
                    out.extend_from_slice(&to_utf8(&[b], 932));
                }
            }
            State::Utf8 => {
                self.pending.push(b);
                let lead = self.pending[0];
                let len = utf8_expected_len(lead);
                if len == 0 || !utf8_prefix_valid(&self.pending) {
                    if self.fixed {
                        // 固定判定: ストリーム途中で Cp932 へ切り替えず、保留分をそのまま出す。
                        out.extend_from_slice(&self.pending);
                        self.pending.clear();
                    } else {
                        // 不正: 保留分と以降を Cp932（OEM CP が 932 でなければ Raw）へ切り替える。
                        let target = if self.oem_cp == 932 {
                            State::Cp932
                        } else {
                            State::Raw
                        };
                        self.switch_to(target, out);
                    }
                } else if self.pending.len() == len {
                    out.extend_from_slice(&self.pending);
                    self.pending.clear();
                }
            }
            State::Undecided => {
                self.seen += 1;
                if self.pending.is_empty() {
                    if b < 0x80 {
                        out.push(b);
                    } else if is_valid_utf8_lead(b) {
                        // CP932 の先行バイト（0xE0..0xEF）や半角カナ（0xC2..0xDF）は
                        // UTF-8 の先頭バイトと重なる。最初の UTF-8 シーケンスが完成する
                        // まで確定を遅らせ、不正なら CP932 としてやり直す。
                        self.pending.push(b);
                    } else {
                        self.state = State::Cp932;
                        self.feed_now(b, out);
                    }
                } else {
                    self.pending.push(b);
                    let lead = self.pending[0];
                    let len = utf8_expected_len(lead);
                    if !utf8_prefix_valid(&self.pending) {
                        let held = std::mem::take(&mut self.pending);
                        self.state = State::Cp932;
                        for x in held {
                            self.feed_now(x, out);
                        }
                    } else if self.pending.len() == len {
                        out.extend_from_slice(&self.pending);
                        self.pending.clear();
                        self.state = State::Utf8;
                    }
                }
                if self.state == State::Undecided
                    && self.pending.is_empty()
                    && self.seen >= 64 * 1024
                {
                    self.state = State::Raw;
                }
            }
        }
    }

    /// 状態を切り替え、保留分を新しい状態でやり直す。
    fn switch_to(&mut self, target: State, out: &mut Vec<u8>) {
        let held = std::mem::take(&mut self.pending);
        self.state = target;
        for x in held {
            self.feed_now(x, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(mode: EncMode, oem: u32) -> Decoder {
        Decoder::new(mode, oem)
    }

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
    fn ascii_is_immediate_in_undecided() {
        let mut d = dec(EncMode::Auto, 932);
        let mut out = Vec::new();
        d.push(b"hello", &mut out);
        // finish を待たずに出ていること
        assert_eq!(out, b"hello");
        assert_eq!(d.state_name(), "undecided");
    }

    #[test]
    fn undecided_cp932_on_first_non_ascii() {
        let mut d = dec(EncMode::Auto, 932);
        let mut out = Vec::new();
        d.push(&[0x41, 0x93, 0xFA], &mut out); // 'A' + 日(CP932)
        d.finish(&mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "A日");
        assert_eq!(d.state_name(), "cp932");
    }

    #[test]
    fn undecided_utf8_on_valid_lead() {
        let mut d = dec(EncMode::Auto, 932);
        let mut out = Vec::new();
        d.push("あ".as_bytes(), &mut out);
        d.finish(&mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "あ");
        assert_eq!(d.state_name(), "utf8");
    }

    #[test]
    fn utf8_then_switch_to_cp932() {
        let mut d = dec(EncMode::Auto, 932);
        let mut out = Vec::new();
        d.push("あ".as_bytes(), &mut out);
        d.push(&[0x93, 0xFA], &mut out); // 日(CP932) は UTF-8 検証で弾かれる
        d.finish(&mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "あ日");
        assert_eq!(d.state_name(), "cp932");
    }

    #[test]
    fn utf8_invalid_without_oem932_goes_raw() {
        let mut d = dec(EncMode::Auto, 1252);
        let mut out = Vec::new();
        d.push("あ".as_bytes(), &mut out);
        d.push(&[0x93, 0xFA], &mut out);
        d.finish(&mut out);
        // Raw に落ちるので素通し（あ の後は 0x93 0xFA がそのまま）
        let mut expect = "あ".as_bytes().to_vec();
        expect.extend_from_slice(&[0x93, 0xFA]);
        assert_eq!(out, expect);
        assert_eq!(d.state_name(), "raw");
    }

    #[test]
    fn cp932_split_across_chunks() {
        // "日本語" = 93 FA 96 7B 8C EA
        let mut d = dec(EncMode::Auto, 932);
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
        let mut d = dec(EncMode::Auto, 932);
        let mut out = Vec::new();
        for b in bytes {
            d.push(&[b], &mut out);
        }
        d.finish(&mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "日本語");
    }

    #[test]
    fn bom_is_stripped() {
        let mut d = dec(EncMode::Auto, 932);
        let mut out = Vec::new();
        d.push(&[0xEF, 0xBB, 0xBF, 0x41], &mut out);
        d.finish(&mut out);
        assert_eq!(out, b"A");
    }

    #[test]
    fn fixed_auto_does_not_switch_midstream() {
        let mut d = Decoder::new_fixed(EncMode::Auto, 932);
        let mut out = Vec::new();
        d.push("あ".as_bytes(), &mut out);
        d.push(&[0x93, 0xFA], &mut out);
        d.finish(&mut out);
        assert_eq!(d.state_name(), "utf8");
        let mut expect = "あ".as_bytes().to_vec();
        expect.extend_from_slice(&[0x93, 0xFA]);
        assert_eq!(out, expect);
    }

    #[test]
    fn fixed_auto_cp932_lead_not_misdetected_as_utf8() {
        let cases: &[&[u8]] = &[&[0xE0, 0x40], &[0xEF, 0x81, 0x40], &[0xC2, 0x40]];
        for bytes in cases {
            let mut d = Decoder::new_fixed(EncMode::Auto, 932);
            let mut out = Vec::new();
            d.push(bytes, &mut out);
            d.finish(&mut out);
            assert_eq!(d.state_name(), "cp932", "bytes={:02X?}", bytes);
            assert_eq!(out, to_utf8(bytes, 932), "bytes={:02X?}", bytes);
        }
    }

    #[test]
    fn fixed_auto_cp932_lead_split_across_chunks() {
        let mut d = Decoder::new_fixed(EncMode::Auto, 932);
        let mut out = Vec::new();
        d.push(&[0xE0], &mut out);
        assert!(out.is_empty(), "UTF-8 candidate must be held over");
        assert_eq!(d.state_name(), "undecided");
        d.push(&[0x40], &mut out);
        d.finish(&mut out);
        assert_eq!(d.state_name(), "cp932");
        assert_eq!(out, to_utf8(&[0xE0, 0x40], 932));
    }

    #[test]
    fn fixed_auto_incomplete_lead_at_eof_is_flushed_as_cp932() {
        let mut d = Decoder::new_fixed(EncMode::Auto, 932);
        let mut out = Vec::new();
        d.push(&[0xE0], &mut out);
        d.finish(&mut out);
        assert_eq!(d.state_name(), "cp932");
        assert_eq!(out, to_utf8(&[0xE0], 932));
    }

    #[test]
    fn forced_raw_passthrough() {
        let mut d = dec(EncMode::Raw, 932);
        let mut out = Vec::new();
        d.push(&[0x00, 0x93, 0xFA, 0xFF], &mut out);
        d.finish(&mut out);
        assert_eq!(out, vec![0x00, 0x93, 0xFA, 0xFF]);
    }

    #[test]
    fn forced_raw_preserves_utf8_bom() {
        let mut d = dec(EncMode::Raw, 932);
        let mut out = Vec::new();
        d.push(&[0xEF, 0xBB, 0xBF, b'a'], &mut out);
        d.finish(&mut out);
        assert_eq!(out, vec![0xEF, 0xBB, 0xBF, b'a']);
    }

    #[test]
    fn forced_cp932_mojibakes_utf8() {
        // UTF-8 の「あ」(E3 81 82) を CP932 として解釈すると別文字になる
        let mut d = dec(EncMode::Cp932, 932);
        let mut out = Vec::new();
        d.push("あ".as_bytes(), &mut out);
        d.finish(&mut out);
        assert_ne!(out, "あ".as_bytes().to_vec());
    }

    #[test]
    fn forced_utf8_passthrough() {
        let mut d = dec(EncMode::Utf8, 932);
        let mut out = Vec::new();
        d.push("あ".as_bytes(), &mut out);
        d.finish(&mut out);
        assert_eq!(out, "あ".as_bytes().to_vec());
    }

    #[test]
    fn stdout_and_stderr_are_independent() {
        let mut a = dec(EncMode::Auto, 932);
        let mut b = dec(EncMode::Auto, 932);
        let (mut oa, mut ob) = (Vec::new(), Vec::new());
        a.push(&[0x93, 0xFA], &mut oa); // CP932
        b.push("あ".as_bytes(), &mut ob); // UTF-8
        a.finish(&mut oa);
        b.finish(&mut ob);
        assert_eq!(String::from_utf8(oa).unwrap(), "日");
        assert_eq!(String::from_utf8(ob).unwrap(), "あ");
        assert_eq!(a.state_name(), "cp932");
        assert_eq!(b.state_name(), "utf8");
    }
}
