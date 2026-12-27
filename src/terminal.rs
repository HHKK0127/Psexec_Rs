// SPDX-License-Identifier: MIT OR Apache-2.0
//! ローカル端末への書き出し（符号化・ハイパーリンク・能力検出）を 1 か所にまとめる。
//!
//! - `--console-encoding`（#052）: **自分が端末へ書く**符号化。子の復号（`--encoding`）とは別物。
//!   `--encoding raw` のときは二重変換を避けるため `Raw`（素通し）に固定する。
//! - `--hyperlink`（#058）: メッセージ中の http(s) URL を OSC 8 のリンクにする。
//!   対象は stderr のエラー枠だけで、子出力や JSON には入れない。
//!
//! 書き出しは `out_line` / `err_line` 等を経由する。`--console-encoding` が `utf8` 以外のときは
//! 表示幅（unicode-width）ではなく CP で符号化した `Vec<u8>` を直接書く（anstream は `&str` しか
//! 受けないため）。

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use windows_sys::Win32::Globalization::{WideCharToMultiByte, WC_NO_BEST_FIT_CHARS};

use crate::encoding::{utf8_expected_len, utf8_prefix_valid, Decoder, EncMode};

/// `--hyperlink` の値。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyperlinkMode {
    Auto,
    Always,
    Never,
}

impl HyperlinkMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(Self::Auto),
            "always" => Some(Self::Always),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Never => "never",
        }
    }
}

/// `--console-encoding` の値。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleEncMode {
    Auto,
    Utf8,
    Cp932,
    Raw,
}

impl ConsoleEncMode {
    /// 不明なら `None`（呼び出し側で `-2`）。`sjis` は `cp932` の別名。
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

/// 解決済みの書き出し符号化。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleEnc {
    Utf8,
    Cp932,
    Raw,
}

/// 端末への書き出し設定（不変）。
#[derive(Debug, Clone, Copy)]
pub struct Terminal {
    pub hyperlink: bool,
    /// 色が有効か（VT を有効化するかの判定に使う）。
    pub color_enabled: bool,
    pub console_enc: ConsoleEnc,
}

impl Terminal {
    pub fn resolve(
        mode: HyperlinkMode,
        enc: ConsoleEncMode,
        child_enc_is_raw: bool,
        is_tty: bool,
        color_enabled: bool,
    ) -> Self {
        // `--encoding raw` は復号していないバイトの再出力なので、`--console-encoding` を無視する。
        let console_enc = if child_enc_is_raw {
            ConsoleEnc::Raw
        } else {
            resolve_console_enc(enc, is_tty)
        };
        Self {
            hyperlink: resolve_hyperlink(mode, is_tty),
            color_enabled,
            console_enc,
        }
    }

    /// メッセージ中の http(s) URL を OSC 8 でリンクにする。無効時はそのまま返す。
    pub fn linkify(&self, text: &str) -> String {
        if !self.hyperlink {
            return text.to_string();
        }
        linkify_urls(text)
    }
}

/// ローカルパスを `file://` URL にする（`--eval` の枠のパス欄用）。
/// 除外は unreserved（`A-Za-z0-9-._~`）と `/` `:` のみで、それ以外は `%XX`。
/// Windows の `\` は `/` に直し、先頭を `file:///C:/...` の形にする。
pub fn file_url(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let p = path.replace('\\', "/");
    let p = p.trim_start_matches('/');
    let mut out = String::from("file:///");
    for ch in p.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_' | '~' | '/' | ':') {
            out.push(ch);
        } else {
            let mut buf = [0u8; 4];
            for b in ch.encode_utf8(&mut buf).as_bytes() {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    Some(out)
}

/// `console_enc` でラベルを表示できるか（CP932 で表現できない文字があれば false）。
pub fn label_representable(s: &str) -> bool {
    match current().console_enc {
        ConsoleEnc::Cp932 => !cp932_unmappable(s),
        ConsoleEnc::Utf8 | ConsoleEnc::Raw => true,
    }
}

/// CP932 に変換できない文字を含むか。
fn cp932_unmappable(s: &str) -> bool {
    let wide: Vec<u16> = s.encode_utf16().collect();
    if wide.is_empty() {
        return false;
    }
    let mut used: i32 = 0;
    let n = unsafe {
        WideCharToMultiByte(
            932,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            &mut used,
        )
    };
    n <= 0 || used != 0
}

/// 符号化の解決。`auto` はコンソールなら `GetConsoleOutputCP`（65001→utf8 / 932→cp932 /
/// それ以外→raw）、リダイレクト（非 TTY）なら utf8。
fn resolve_console_enc(mode: ConsoleEncMode, is_tty: bool) -> ConsoleEnc {
    match mode {
        ConsoleEncMode::Utf8 => ConsoleEnc::Utf8,
        ConsoleEncMode::Cp932 => ConsoleEnc::Cp932,
        ConsoleEncMode::Raw => ConsoleEnc::Raw,
        ConsoleEncMode::Auto => {
            if !is_tty {
                return ConsoleEnc::Utf8;
            }
            match console_output_cp() {
                65001 => ConsoleEnc::Utf8,
                932 => ConsoleEnc::Cp932,
                _ => ConsoleEnc::Raw,
            }
        }
    }
}

/// 優先順位: 明示フラグ > NO_HYPERLINK(非空) > FORCE_HYPERLINK(非空かつ0以外) > TTY と能力。
/// `--hyperlink=auto` は環境変数を素通りさせる（`--color=auto` と同じ扱い）。
fn resolve_hyperlink(mode: HyperlinkMode, is_tty: bool) -> bool {
    match mode {
        HyperlinkMode::Always => true,
        HyperlinkMode::Never => false,
        HyperlinkMode::Auto => {
            if env_nonempty("NO_HYPERLINK") {
                return false;
            }
            if env_nonempty_nonzero("FORCE_HYPERLINK") {
                return true;
            }
            is_tty && hyperlink_capable()
        }
    }
}

fn env_nonempty(name: &str) -> bool {
    matches!(std::env::var_os(name), Some(v) if !v.is_empty())
}

fn env_nonempty_nonzero(name: &str) -> bool {
    matches!(std::env::var_os(name), Some(v) if !v.is_empty() && v != "0")
}

/// OSC 8 対応とみなす端末か。`WT_SESSION`（Windows Terminal / VS Code）か、
/// 既知の `TERM_PROGRAM` / `KITTY_WINDOW_ID` / `VTE_VERSION` で判定する。
/// conhost（`WT_SESSION` なし）は非対応として扱う（ビルド依存でクリックも保証されない）。
fn hyperlink_capable() -> bool {
    if std::env::var_os("WT_SESSION").is_some() {
        return true;
    }
    if std::env::var_os("KITTY_WINDOW_ID").is_some() {
        return true;
    }
    if let Some(v) = std::env::var_os("VTE_VERSION") {
        if v.to_string_lossy()
            .parse::<u32>()
            .map(|n| n >= 5000)
            .unwrap_or(false)
        {
            return true;
        }
    }
    if let Some(tp) = std::env::var_os("TERM_PROGRAM") {
        let tp = tp.to_string_lossy().to_ascii_lowercase();
        // Apple_Terminal は OSC 8 非対応。既知の対応端末だけ true。
        return matches!(
            tp.as_str(),
            "iterm.app" | "wezterm" | "vscode" | "hyper" | "ghostty" | "kitty"
        );
    }
    false
}

fn console_output_cp() -> u32 {
    unsafe { windows_sys::Win32::System::Console::GetConsoleOutputCP() }
}

/// メッセージ中の http:// / https:// を OSC 8 で囲む。URL は ASCII のみ。
fn linkify_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &text[i..];
        let scheme = if rest.starts_with("https://") {
            Some("https://")
        } else if rest.starts_with("http://") {
            Some("http://")
        } else {
            None
        };
        let Some(scheme) = scheme else {
            // 次の文字境界まで進める
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        };
        // URL 本体（空白まで）。末尾の句読点は URL に含めない。
        let mut end = i + scheme.len();
        while end < bytes.len() {
            let c = bytes[end];
            if c.is_ascii_whitespace() || c == b'`' || c == b'"' || c == b'<' || c == b'>' {
                break;
            }
            end += 1;
        }
        while end > i + scheme.len() {
            let c = bytes[end - 1];
            if matches!(c, b'.' | b',' | b')' | b']' | b'}' | b';' | b':') {
                end -= 1;
            } else {
                break;
            }
        }
        let url = &text[i..end];
        if url.is_ascii() {
            out.push_str("\x1b]8;;");
            out.push_str(url);
            out.push_str("\x1b\\");
            out.push_str(url);
            out.push_str("\x1b]8;;\x1b\\");
        } else {
            out.push_str(url);
        }
        i = end;
    }
    out
}

// ---- グローバルな Terminal ----

static TERMINAL: OnceLock<Terminal> = OnceLock::new();
static WARNED_CP932: AtomicBool = AtomicBool::new(false);

/// 起動時に 1 回だけ設定する。未設定なら既定（utf8・リンクなし）を使う。
pub fn init(t: Terminal) {
    let _ = TERMINAL.set(t);
    // 色かリンクのどちらかが有効なら VT を有効化する（OSC 8 も VT シーケンス）。
    if t.color_enabled || t.hyperlink {
        enable_vt();
    }
}

pub fn current() -> Terminal {
    *TERMINAL.get_or_init(|| Terminal {
        hyperlink: false,
        color_enabled: false,
        console_enc: ConsoleEnc::Utf8,
    })
}

/// 有効化したコンソールモード（handle, 元のモード）。終了時に戻す。
static VT_STATE: OnceLock<std::sync::Mutex<Vec<(isize, u32)>>> = OnceLock::new();

/// VT モードを有効化して元のモードを記録する（TTY の進捗バー表示前にも呼ぶ）。
///
/// `console` crate（indicatif 経由）が `colors_enabled_stderr()` の初期化で
/// `SetConsoleMode(ENABLE_VIRTUAL_TERMINAL_PROCESSING)` を直接呼び、元のモードを
/// 戻さないことがある。`--color=never` で `terminal::init` が VT を触らない場合でも
/// バーを出す前にここで元のモードを記録しておき、終了時に `restore()` で戻す。
pub(crate) fn ensure_vt() {
    enable_vt();
}

/// Windows のコンソールで ANSI/OSC を解釈させる（anstream 経由でない書き出しのため）。
/// 元のモードを保存し、`restore()` で戻す。
fn enable_vt() {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    let state = VT_STATE.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    if !g.is_empty() {
        return; // 既に有効化済み
    }
    for h in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        unsafe {
            let handle = GetStdHandle(h);
            if handle.is_null() {
                continue;
            }
            let mut mode: u32 = 0;
            if GetConsoleMode(handle, &mut mode) != 0
                && (mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING) == 0
                && SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
            {
                g.push((handle as isize, mode));
            }
        }
    }
}

/// `enable_vt` で変えたコンソールモードを元に戻す。終了経路で呼ぶ。
pub fn restore() {
    let Some(state) = VT_STATE.get() else {
        return;
    };
    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
    for (h, mode) in g.drain(..) {
        unsafe {
            let _ = windows_sys::Win32::System::Console::SetConsoleMode(h as _, mode);
        }
    }
}

/// 表現できない文字は `?` に落ちる。握り潰さず 1 回だけ警告する。
/// 警告は端末メッセージと同じ符号化（`ConsoleEnc`）で書く。
fn warn_unmappable() {
    if !WARNED_CP932.swap(true, Ordering::Relaxed) {
        let msg = "[!] 出力に符号化できない文字があり、'?' に置き換えました\n";
        let bytes = match current().console_enc {
            ConsoleEnc::Cp932 => encode_cp932(msg),
            ConsoleEnc::Utf8 | ConsoleEnc::Raw => msg.as_bytes().to_vec(),
        };
        let _ = std::io::stderr().write_all(&bytes);
    }
}

fn encode_cp932(s: &str) -> Vec<u8> {
    encode_to_cp(s, 932)
}

/// UTF-8 文字列を指定コードページへ符号化する。表現できない文字は `?` に落とす。
fn encode_to_cp(s: &str, cp: u32) -> Vec<u8> {
    if cp == 65001 {
        return s.as_bytes().to_vec();
    }
    let wide: Vec<u16> = s.encode_utf16().collect();
    if wide.is_empty() {
        return Vec::new();
    }
    let mut used_default: i32 = 0;
    let n = unsafe {
        WideCharToMultiByte(
            cp,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            &mut used_default,
        )
    };
    if n <= 0 {
        return s.as_bytes().to_vec();
    }
    let mut buf = vec![0u8; n as usize];
    let mut used2: i32 = 0;
    let n2 = unsafe {
        WideCharToMultiByte(
            cp,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            buf.as_mut_ptr(),
            n,
            std::ptr::null(),
            &mut used2,
        )
    };
    if n2 <= 0 {
        return s.as_bytes().to_vec();
    }
    if used_default != 0 || used2 != 0 {
        warn_unmappable();
    }
    buf
}

fn write_enc<W: Write>(w: &mut W, s: &str) {
    match current().console_enc {
        ConsoleEnc::Utf8 | ConsoleEnc::Raw => {
            let _ = w.write_all(s.as_bytes());
        }
        ConsoleEnc::Cp932 => {
            let b = encode_cp932(s);
            let _ = w.write_all(&b);
        }
    }
}

pub fn out_str(s: &str) {
    let mut o = std::io::stdout().lock();
    write_enc(&mut o, s);
    let _ = o.flush();
}

pub fn out_line(s: &str) {
    let mut o = std::io::stdout().lock();
    write_enc(&mut o, s);
    let _ = o.write_all(b"\n");
    let _ = o.flush();
}

pub fn err_str(s: &str) {
    let mut e = std::io::stderr().lock();
    write_enc(&mut e, s);
    let _ = e.flush();
}

pub fn err_line(s: &str) {
    let mut e = std::io::stderr().lock();
    write_enc(&mut e, s);
    let _ = e.write_all(b"\n");
    let _ = e.flush();
}

/// 符号化を経由せずそのまま書く（`--encoding raw` の子出力など、既にバイト列のもの）。
pub fn out_bytes(b: &[u8]) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(b);
    let _ = o.flush();
}

pub fn err_bytes(b: &[u8]) {
    let mut e = std::io::stderr().lock();
    let _ = e.write_all(b);
    let _ = e.flush();
}

enum ChildPlan {
    Passthrough,
    Decode { dec_mode: EncMode, out_cp: u32 },
    AutoConsole { out_cp: u32 },
}

/// 子出力の解決結果。
fn resolve_child_plan(mode: EncMode, console_cp: u32) -> ChildPlan {
    let out_cp = if console_cp == 0 { 65001 } else { console_cp };
    match mode {
        EncMode::Raw => ChildPlan::Passthrough,
        EncMode::Auto => {
            if console_cp != 0 && console_cp != 65001 {
                // コンソール CP が UTF-8 以外: ASCII は素通ししつつ、最初の非 ASCII で
                // strict UTF-8 検証を行う（UTF-8 ならコンソール CP へ再符号化、不正なら素通し）。
                ChildPlan::AutoConsole { out_cp }
            } else {
                // 65001（またはコンソール無し）のときは現行どおり UTF-8 を sniff する。
                ChildPlan::Decode {
                    dec_mode: EncMode::Auto,
                    out_cp,
                }
            }
        }
        EncMode::Utf8 => {
            if out_cp == 65001 {
                ChildPlan::Passthrough
            } else {
                ChildPlan::Decode {
                    dec_mode: EncMode::Utf8,
                    out_cp,
                }
            }
        }
        EncMode::Cp932 => {
            if out_cp == 932 {
                ChildPlan::Passthrough
            } else {
                ChildPlan::Decode {
                    dec_mode: EncMode::Cp932,
                    out_cp,
                }
            }
        }
    }
}

fn emit_utf8(utf8: &[u8], out_cp: u32, out: &mut Vec<u8>) {
    if utf8.is_empty() {
        return;
    }
    if out_cp == 65001 {
        out.extend_from_slice(utf8);
    } else {
        out.extend_from_slice(&encode_to_cp(&String::from_utf8_lossy(utf8), out_cp));
    }
}

/// 復号済みの `&str` を出力 CP で書く（lossy を挟まない）。
fn emit_str(s: &str, out_cp: u32, out: &mut Vec<u8>) {
    if s.is_empty() {
        return;
    }
    if out_cp == 65001 {
        out.extend_from_slice(s.as_bytes());
    } else {
        out.extend_from_slice(&encode_to_cp(s, out_cp));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AutoConsoleState {
    Undecided,
    Utf8,
    Passthrough,
}

/// コンソール CP が UTF-8 以外のときの `auto` 判定。
///
/// ASCII は判定保留のまま素通しし、最初の非 ASCII で strict UTF-8 検証を始める。
/// 最初のマルチバイトが妥当なら UTF-8 で確定し、以降は妥当な UTF-8 の間だけ
/// コンソール CP に再符号化する。最初の不正バイト以降は生バイトの素通しへ落とす
/// （CP932 コンソールならそのまま正しく表示できる）。判定はストリーム単位。
struct AutoConsole {
    out_cp: u32,
    state: AutoConsoleState,
    /// 未完成の UTF-8 尾部（次チャンクへ持ち越す）。
    pending: Vec<u8>,
    /// 未判定のまま見たバイト数（64KB で素通しに確定する）。
    seen: usize,
    at_start: bool,
    bom_buf: Vec<u8>,
}

impl AutoConsole {
    fn new(out_cp: u32) -> Self {
        Self {
            out_cp,
            state: AutoConsoleState::Undecided,
            pending: Vec::new(),
            seen: 0,
            at_start: true,
            bom_buf: Vec::new(),
        }
    }

    fn push(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        let mut i = 0;
        while i < bytes.len() {
            match self.state {
                AutoConsoleState::Utf8 => {
                    self.feed_utf8(&bytes[i..], out);
                    return;
                }
                AutoConsoleState::Passthrough => {
                    out.extend_from_slice(&bytes[i..]);
                    return;
                }
                AutoConsoleState::Undecided => {}
            }
            let b = bytes[i];
            i += 1;
            if self.at_start {
                if self.bom_buf.is_empty() && b != 0xEF {
                    self.at_start = false;
                    self.feed_undecided(b, out);
                    continue;
                }
                self.bom_buf.push(b);
                if self.bom_buf.len() == 3 {
                    self.at_start = false;
                    let bom = std::mem::take(&mut self.bom_buf);
                    if bom != [0xEF, 0xBB, 0xBF] {
                        for x in bom {
                            self.feed_byte(x, out);
                        }
                    }
                }
                continue;
            }
            self.feed_undecided(b, out);
        }
    }

    fn finish(&mut self, out: &mut Vec<u8>) {
        if self.at_start && !self.bom_buf.is_empty() {
            self.at_start = false;
            let bom = std::mem::take(&mut self.bom_buf);
            for x in bom {
                self.feed_byte(x, out);
            }
        }
        match self.state {
            AutoConsoleState::Utf8 => {
                // 未完の尾部だけはこれ以上待てないので lossy で吐く。
                let tail = std::mem::take(&mut self.pending);
                emit_utf8(&tail, self.out_cp, out);
            }
            AutoConsoleState::Undecided => {
                if !self.pending.is_empty() {
                    let held = std::mem::take(&mut self.pending);
                    out.extend_from_slice(&held);
                }
                self.state = AutoConsoleState::Passthrough;
            }
            AutoConsoleState::Passthrough => {}
        }
    }

    fn state_name(&self) -> &'static str {
        match self.state {
            AutoConsoleState::Undecided => "undecided",
            AutoConsoleState::Utf8 => "utf8",
            AutoConsoleState::Passthrough => "raw",
        }
    }

    fn feed_byte(&mut self, b: u8, out: &mut Vec<u8>) {
        match self.state {
            AutoConsoleState::Passthrough => out.push(b),
            AutoConsoleState::Utf8 => self.feed_utf8(&[b], out),
            AutoConsoleState::Undecided => self.feed_undecided(b, out),
        }
    }

    /// Utf8 状態。妥当な接頭辞だけ変換し、最初の不正バイトで素通しへ落とす。
    fn feed_utf8(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(bytes);
        match std::str::from_utf8(&buf) {
            Ok(s) => emit_str(s, self.out_cp, out),
            Err(e) => {
                let good = e.valid_up_to();
                if good > 0 {
                    let s = std::str::from_utf8(&buf[..good]).expect("valid_up_to は妥当な接頭辞");
                    emit_str(s, self.out_cp, out);
                }
                match e.error_len() {
                    // 未完: 次チャンクへ持ち越す。
                    None => self.pending.extend_from_slice(&buf[good..]),
                    // 不正: 以降は生バイトを素通しする。
                    Some(_) => {
                        self.state = AutoConsoleState::Passthrough;
                        out.extend_from_slice(&buf[good..]);
                    }
                }
            }
        }
    }

    fn feed_undecided(&mut self, b: u8, out: &mut Vec<u8>) {
        self.seen = self.seen.saturating_add(1);
        if self.pending.is_empty() {
            if b < 0x80 {
                out.push(b);
            } else if utf8_expected_len(b) == 0 {
                self.state = AutoConsoleState::Passthrough;
                out.push(b);
            } else {
                self.pending.push(b);
            }
        } else {
            self.pending.push(b);
            if !utf8_prefix_valid(&self.pending) {
                let held = std::mem::take(&mut self.pending);
                self.state = AutoConsoleState::Passthrough;
                out.extend_from_slice(&held);
            } else if self.pending.len() == utf8_expected_len(self.pending[0]) {
                let complete = std::mem::take(&mut self.pending);
                self.state = AutoConsoleState::Utf8;
                emit_utf8(&complete, self.out_cp, out);
            }
        }
        // 判定できないまま 64KB を超えたら、その時点の結果（ASCII 素通し）で確定する。
        if self.state == AutoConsoleState::Undecided
            && self.pending.is_empty()
            && self.seen >= 64 * 1024
        {
            self.state = AutoConsoleState::Passthrough;
        }
    }
}

/// 子出力の変換だけを行う（書き出し先なし）。並列実行のホスト別バッファにも使う。
pub struct ChildEncoder {
    out_cp: u32,
    decoder: Option<Decoder>,
    auto_console: Option<AutoConsole>,
}

impl ChildEncoder {
    /// ストリーム開始時に一度だけ解決する（途中で切り替えない）。
    /// `mode` は `--encoding`、`oem_cp` はサービスの OEM CP（復号の補助）。
    /// 非 TTY（リダイレクト）では出力 CP を UTF-8 に固定し、自分自身の
    /// メッセージ側（非 TTY は UTF-8）と混在しないようにする。
    pub fn new(mode: EncMode, oem_cp: u32, is_tty: bool) -> Self {
        // 非 TTY の自動判定だけ UTF-8 に固定し、明示モード（--encoding cp932 等）は
        // 従来どおりコンソール CP を使う。
        let cp = if !is_tty && mode == EncMode::Auto {
            65001
        } else {
            console_output_cp()
        };
        Self::with_console_cp(mode, cp, oem_cp)
    }

    /// コンソール CP を明示して解決する（テスト用）。
    pub fn with_console_cp(mode: EncMode, console_cp: u32, oem_cp: u32) -> Self {
        match resolve_child_plan(mode, console_cp) {
            ChildPlan::Passthrough => Self {
                out_cp: 0,
                decoder: None,
                auto_console: None,
            },
            ChildPlan::Decode { dec_mode, out_cp } => Self {
                out_cp,
                decoder: Some(Decoder::new_fixed(dec_mode, oem_cp)),
                auto_console: None,
            },
            ChildPlan::AutoConsole { out_cp } => Self {
                out_cp,
                decoder: None,
                auto_console: Some(AutoConsole::new(out_cp)),
            },
        }
    }

    /// 子の生バイトを受け取り、必要なら復号・再符号化して `out` に足す。
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(auto) = self.auto_console.as_mut() {
            auto.push(bytes, out);
            return;
        }
        let Some(dec) = self.decoder.as_mut() else {
            out.extend_from_slice(bytes);
            return;
        };
        let mut conv = Vec::new();
        dec.push(bytes, &mut conv);
        emit_utf8(&conv, self.out_cp, out);
    }

    /// ストリーム終端。復号の保留分を吐き出す。
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        if let Some(auto) = self.auto_console.as_mut() {
            auto.finish(out);
            return;
        }
        let Some(dec) = self.decoder.as_mut() else {
            return;
        };
        let mut conv = Vec::new();
        dec.finish(&mut conv);
        emit_utf8(&conv, self.out_cp, out);
    }

    /// 判定状態（デバッグログ用）。
    pub fn state_name(&self) -> &'static str {
        if let Some(auto) = self.auto_console.as_ref() {
            return auto.state_name();
        }
        match self.decoder.as_ref() {
            Some(d) => d.state_name(),
            None => "raw",
        }
    }
}

/// 子出力の書き出し先。子の生バイトを `--encoding` の解決結果で復号し、
/// コンソール出力 CP で符号化して書く（枠の VT 処理は通さない）。
pub struct ChildWriter {
    handle: isize,
    enc: ChildEncoder,
}

impl ChildWriter {
    pub fn new(handle: isize, mode: EncMode, oem_cp: u32, is_tty: bool) -> Self {
        Self {
            handle,
            enc: ChildEncoder::new(mode, oem_cp, is_tty),
        }
    }

    /// 子の生バイトを受け取り、必要なら復号・再符号化して書く。
    pub fn write(&mut self, bytes: &[u8]) {
        let mut out = Vec::new();
        self.enc.push(bytes, &mut out);
        write_raw_handle(self.handle, &out);
    }

    /// ストリーム終端。復号の保留分を吐き出す。
    pub fn finish(&mut self) {
        let mut out = Vec::new();
        self.enc.finish(&mut out);
        write_raw_handle(self.handle, &out);
    }

    /// 判定状態（デバッグログ用）。
    pub fn state_name(&self) -> &'static str {
        self.enc.state_name()
    }
}

fn write_raw_handle(handle: isize, mut bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let h = handle as windows_sys::Win32::Foundation::HANDLE;
    while !bytes.is_empty() {
        match crate::pipes::write_raw(h, bytes) {
            Ok(0) | Err(_) => break,
            Ok(n) if n > bytes.len() => break,
            Ok(n) => bytes = &bytes[n..],
        }
    }
}

/// 復号済みの子出力（UTF-8）をコンソール出力 CP に符号化して返す。
pub(crate) fn encode_decoded_for_console(bytes: &[u8]) -> Vec<u8> {
    let cp = console_output_cp();
    let out_cp = if cp == 0 { 65001 } else { cp };
    if out_cp == 65001 {
        bytes.to_vec()
    } else {
        encode_to_cp(&String::from_utf8_lossy(bytes), out_cp)
    }
}

/// psexec_rs 自身のメッセージ（UTF-8）を、通常の stderr 書き出しと同じ
/// `--console-encoding` の解決結果で符号化する。並列実行の capture 経路でも
/// 非 TTY・明示 console-encoding を通常経路と一致させるために使う。
pub(crate) fn encode_local_text(bytes: &[u8]) -> Vec<u8> {
    encode_local_text_with(bytes, current().console_enc)
}

fn encode_local_text_with(bytes: &[u8], enc: ConsoleEnc) -> Vec<u8> {
    match enc {
        ConsoleEnc::Utf8 | ConsoleEnc::Raw => bytes.to_vec(),
        ConsoleEnc::Cp932 => encode_cp932(&String::from_utf8_lossy(bytes)),
    }
}

/// 復号済みの子出力（UTF-8）をコンソール出力 CP で符号化して stdout へ書く。
/// 枠の VT 処理・ハイパーリンクは通さない。`--encoding raw` の素通しは呼び出し側で `out_bytes`。
pub fn write_child(bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let out = encode_decoded_for_console(bytes);
    let h = crate::win::std_handle(windows_sys::Win32::System::Console::STD_OUTPUT_HANDLE) as isize;
    write_raw_handle(h, &out);
}

/// `write_child` の stderr 版。
pub fn write_child_err(bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let out = encode_decoded_for_console(bytes);
    let h = crate::win::std_handle(windows_sys::Win32::System::Console::STD_ERROR_HANDLE) as isize;
    write_raw_handle(h, &out);
}

/// テスト用: ストリーム全体を一度に変換して返す（`ChildEncoder` と同じ解決）。
pub fn convert_child_for_test(mode: EncMode, console_cp: u32, input: &[u8]) -> Vec<u8> {
    let mut enc = ChildEncoder::with_console_cp(mode, console_cp, 932);
    let mut out = Vec::new();
    enc.push(input, &mut out);
    enc.finish(&mut out);
    out
}

/// テスト用に解決だけを行う（グローバルを触らない）。
pub fn resolve_for_test(
    mode: HyperlinkMode,
    enc: ConsoleEncMode,
    child_raw: bool,
    is_tty: bool,
    color_enabled: bool,
) -> Terminal {
    Terminal::resolve(mode, enc, child_raw, is_tty, color_enabled)
}

macro_rules! tprintln {
    () => {{ $crate::terminal::out_line("") }};
    ($($arg:tt)*) => {{ $crate::terminal::out_line(&format!($($arg)*)) }};
}

#[allow(unused_macros)]
macro_rules! tprint {
    () => {{ $crate::terminal::out_str("") }};
    ($($arg:tt)*) => {{ $crate::terminal::out_str(&format!($($arg)*)) }};
}

macro_rules! teprintln {
    () => {{ $crate::terminal::err_line("") }};
    ($($arg:tt)*) => {{ $crate::terminal::err_line(&format!($($arg)*)) }};
}

macro_rules! teprint {
    () => {{ $crate::terminal::err_str("") }};
    ($($arg:tt)*) => {{ $crate::terminal::err_str(&format!($($arg)*)) }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_enc_modes() {
        assert_eq!(ConsoleEncMode::parse("cp932"), Some(ConsoleEncMode::Cp932));
        assert_eq!(ConsoleEncMode::parse("SJIS"), Some(ConsoleEncMode::Cp932));
        assert_eq!(ConsoleEncMode::parse("utf8"), Some(ConsoleEncMode::Utf8));
        assert_eq!(ConsoleEncMode::parse("nope"), None);
    }

    #[test]
    fn raw_child_encoding_forces_raw_console() {
        let t = resolve_for_test(
            HyperlinkMode::Auto,
            ConsoleEncMode::Cp932,
            true,
            false,
            false,
        );
        assert_eq!(t.console_enc, ConsoleEnc::Raw);
    }

    #[test]
    fn non_tty_auto_is_utf8() {
        let t = resolve_for_test(
            HyperlinkMode::Auto,
            ConsoleEncMode::Auto,
            false,
            false,
            false,
        );
        assert_eq!(t.console_enc, ConsoleEnc::Utf8);
    }

    #[test]
    fn explicit_hyperlink_wins() {
        let t = resolve_for_test(
            HyperlinkMode::Always,
            ConsoleEncMode::Utf8,
            false,
            false,
            false,
        );
        assert!(t.hyperlink);
        let t = resolve_for_test(
            HyperlinkMode::Never,
            ConsoleEncMode::Utf8,
            false,
            true,
            false,
        );
        assert!(!t.hyperlink);
    }

    #[test]
    fn linkify_wraps_http_only() {
        let t = Terminal {
            hyperlink: true,
            color_enabled: false,
            console_enc: ConsoleEnc::Utf8,
        };
        let s = t.linkify("see https://example.com/a for docs");
        assert!(s.contains("\x1b]8;;https://example.com/a\x1b\\"));
        // 非対応（hyperlink=false）はそのまま
        let t2 = Terminal {
            hyperlink: false,
            color_enabled: false,
            console_enc: ConsoleEnc::Utf8,
        };
        assert_eq!(
            t2.linkify("see https://example.com"),
            "see https://example.com"
        );
    }

    #[test]
    fn linkify_trims_trailing_punctuation() {
        let t = Terminal {
            hyperlink: true,
            color_enabled: false,
            console_enc: ConsoleEnc::Utf8,
        };
        let s = t.linkify("(see https://example.com/x).");
        assert!(s.contains("\x1b]8;;https://example.com/x\x1b\\"));
        assert!(s.ends_with(")."));
    }

    #[test]
    fn cp932_roundtrip_basic() {
        let b = encode_cp932("テスト");
        assert_eq!(b, vec![0x83, 0x65, 0x83, 0x58, 0x83, 0x67]);
    }

    #[test]
    fn child_auto_cp932_utf8_is_converted() {
        let utf8 = "日本語テスト".as_bytes();
        let out = convert_child_for_test(EncMode::Auto, 932, utf8);
        assert_eq!(out, encode_cp932("日本語テスト"));
    }

    #[test]
    fn child_auto_cp932_ascii_only_passthrough() {
        let input = b"hello\r\nworld";
        let out = convert_child_for_test(EncMode::Auto, 932, input);
        assert_eq!(out, input);
    }

    #[test]
    fn child_auto_cp932_utf8_split_across_chunks() {
        let utf8 = "あ".as_bytes(); // E3 81 82
        let mut enc = ChildEncoder::with_console_cp(EncMode::Auto, 932, 932);
        let mut out = Vec::new();
        enc.push(&utf8[..2], &mut out);
        assert!(out.is_empty(), "incomplete sequence must be held");
        assert_eq!(enc.state_name(), "undecided");
        enc.push(&utf8[2..], &mut out);
        assert_eq!(enc.state_name(), "utf8");
        enc.finish(&mut out);
        assert_eq!(out, encode_cp932("あ"));
    }

    #[test]
    fn child_auto_cp932_ascii_then_invalid_passthrough() {
        let mut enc = ChildEncoder::with_console_cp(EncMode::Auto, 932, 932);
        let mut out = Vec::new();
        enc.push(b"abc", &mut out);
        enc.push(&[0x93, 0xFA], &mut out); // CP932 日
        enc.finish(&mut out);
        assert_eq!(out, b"abc\x93\xFA");
        assert_eq!(enc.state_name(), "raw");
    }

    #[test]
    fn child_auto_cp932_undecided_over_64kb_settles() {
        let input = vec![b'a'; 64 * 1024 + 1];
        let mut enc = ChildEncoder::with_console_cp(EncMode::Auto, 932, 932);
        let mut out = Vec::new();
        enc.push(&input, &mut out);
        assert_eq!(enc.state_name(), "raw");
        enc.finish(&mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn child_auto_cp932_utf8_bom_is_stripped() {
        let mut input = vec![0xEF, 0xBB, 0xBF];
        input.extend_from_slice("日本語".as_bytes());
        let out = convert_child_for_test(EncMode::Auto, 932, &input);
        assert_eq!(out, encode_cp932("日本語"));
    }

    #[test]
    fn child_auto_cp932_passthrough() {
        let cp932 = encode_cp932("日本語テスト");
        let out = convert_child_for_test(EncMode::Auto, 932, &cp932);
        assert_eq!(out, cp932);
    }

    #[test]
    fn child_utf8_to_cp932() {
        let utf8 = "日本語テスト".as_bytes();
        let out = convert_child_for_test(EncMode::Utf8, 932, utf8);
        assert_eq!(out, encode_cp932("日本語テスト"));
    }

    #[test]
    fn child_raw_passthrough() {
        let input = [0x00u8, 0x93, 0xFA, 0xFF, 0xE6];
        let out = convert_child_for_test(EncMode::Raw, 932, &input);
        assert_eq!(out, input);
    }

    #[test]
    fn child_auto_utf8_console_sniffs_cp932() {
        let cp932 = encode_cp932("日本語テスト");
        let out = convert_child_for_test(EncMode::Auto, 65001, &cp932);
        assert_eq!(out, "日本語テスト".as_bytes());
    }

    #[test]
    fn child_cp932_to_utf8_console() {
        let cp932 = encode_cp932("日本語テスト");
        let out = convert_child_for_test(EncMode::Cp932, 65001, &cp932);
        assert_eq!(out, "日本語テスト".as_bytes());
    }

    #[test]
    fn child_no_console_defaults_to_utf8() {
        let cp932 = encode_cp932("日本語テスト");
        let out = convert_child_for_test(EncMode::Auto, 0, &cp932);
        assert_eq!(out, "日本語テスト".as_bytes());
    }

    #[test]
    fn local_text_encoding_respects_console_mode() {
        let utf8 = "日本語".as_bytes();
        assert_eq!(encode_local_text_with(utf8, ConsoleEnc::Utf8), utf8);
        assert_eq!(encode_local_text_with(utf8, ConsoleEnc::Raw), utf8);
        assert_eq!(
            encode_local_text_with(utf8, ConsoleEnc::Cp932),
            encode_cp932("日本語")
        );
    }

    #[test]
    fn file_url_percent_encodes() {
        assert_eq!(
            file_url("C:\\Temp\\a b.js").as_deref(),
            Some("file:///C:/Temp/a%20b.js")
        );
        assert_eq!(
            file_url("C:\\Temp\\x#y.js").as_deref(),
            Some("file:///C:/Temp/x%23y.js")
        );
        assert_eq!(file_url("").as_deref(), None);
    }
}
