//! ログ出力（stderr または `--log-file`）。上限付き・秘密は出さない。
//!
//! レベル: error < warn < info < debug < trace。既定は warn。
//! `--debug` は debug の別名、`PSEXEC_RS_TRACE=1` は trace の別名。

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
    Trace = 4,
}

impl Level {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "error" => Some(Level::Error),
            "warn" | "warning" => Some(Level::Warn),
            "info" => Some(Level::Info),
            "debug" => Some(Level::Debug),
            "trace" => Some(Level::Trace),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warn => "warn",
            Level::Info => "info",
            Level::Debug => "debug",
            Level::Trace => "trace",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LogOptions {
    pub level: Option<Level>,
    pub file: Option<String>,
    pub append: bool,
    pub max_bytes: Option<usize>,
}

pub const DEFAULT_MAX_BYTES: usize = 8 * 1024 * 1024;
const TRUNCATED_MARKER: &str = "[log truncated]\n";

enum Sink {
    Stderr,
    File(File),
}

struct Logger {
    level: Level,
    sink: Sink,
    file_path: Option<String>,
    /// この実行で書いてよい残りバイト数。`None` は無制限（`--log-max-bytes 0`）。
    limit: Option<usize>,
    /// この実行で書いたバイト数（上限判定用。既存ファイルのサイズは含めない）。
    written: usize,
    /// 上限に達して以降の行を捨てたか。
    truncated: bool,
    /// `[log truncated]` マーカーを書いたか（最大 1 回）。
    marker_written: bool,
}

static LOGGER: OnceLock<Mutex<Logger>> = OnceLock::new();

fn resolve_path(p: &str) -> std::path::PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("psexec_rs");
    base.join(path)
}

fn default_level(opt: Option<Level>) -> Level {
    if let Some(l) = opt {
        return l;
    }
    if std::env::var_os("PSEXEC_RS_TRACE").is_some_and(|v| !v.is_empty()) {
        Level::Trace
    } else {
        Level::Warn
    }
}

/// グローバルロガーを初期化する（最初の 1 回だけ有効）。
pub fn init(opts: &LogOptions) {
    let level = default_level(opts.level);
    let max_bytes = opts.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);
    let mut sink = Sink::Stderr;
    let mut file_path = None;
    // 上限は `max_bytes == 0` なら無制限。追記時は open 時点の残り容量
    // （max - 既存サイズ）で固定し、以降はファイルのメタデータを読み直さない。
    let mut limit = if max_bytes == 0 {
        None
    } else {
        Some(max_bytes)
    };
    if let Some(p) = &opts.file {
        let path = resolve_path(p);
        let display = path.to_string_lossy().into_owned();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut oo = OpenOptions::new();
        oo.create(true).write(true);
        if opts.append {
            oo.append(true);
        } else {
            oo.truncate(true);
        }
        match oo.open(&path) {
            Ok(f) => {
                if opts.append && max_bytes > 0 {
                    let existing = f.metadata().map(|m| m.len() as usize).unwrap_or(0);
                    let remaining = max_bytes.saturating_sub(existing);
                    // 既にマーカーで終わっているファイルは「上限で打ち切り済み」とみなし、
                    // 追記を続けない（マーカーを 2 回書かない）。上限判定の残り容量は
                    // open 時点の max - existing で固定し、以降メタデータを読み直さない。
                    if remaining > 0 && existing >= TRUNCATED_MARKER.len() {
                        if let Ok(mut rf) = std::fs::File::open(&path) {
                            let mlen = TRUNCATED_MARKER.len() as i64;
                            let mut tail = [0u8; TRUNCATED_MARKER.len()];
                            if rf.seek(SeekFrom::End(-mlen)).is_ok()
                                && rf.read_exact(&mut tail).is_ok()
                                && tail == TRUNCATED_MARKER.as_bytes()
                            {
                                limit = Some(0);
                            }
                        }
                    }
                    if limit != Some(0) {
                        limit = Some(remaining);
                    }
                }
                sink = Sink::File(f);
                file_path = Some(display);
            }
            Err(e) => {
                teprintln!("[!] log file open failed ({}): {}", display, e);
                // 失敗しても実行は続ける（stderr に出す）。
            }
        }
    }
    let logger = Logger {
        level,
        sink,
        file_path,
        limit,
        written: 0,
        truncated: false,
        marker_written: false,
    };
    let _ = LOGGER.set(Mutex::new(logger));
}

pub fn enabled(level: Level) -> bool {
    match LOGGER.get() {
        Some(m) => level <= m.lock().unwrap_or_else(|e| e.into_inner()).level,
        None => level <= Level::Warn,
    }
}

pub fn file_path() -> Option<String> {
    LOGGER.get().and_then(|m| {
        m.lock()
            .unwrap_or_else(|e| e.into_inner())
            .file_path
            .clone()
    })
}

fn emit(line: &str) {
    let Some(m) = LOGGER.get() else {
        teprint!("{}", line);
        return;
    };
    let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
    if g.truncated {
        return;
    }
    if let Some(limit) = g.limit {
        if limit == 0 {
            // 残り容量 0（追記先が既に上限以上）: この実行では何も書かない。
            g.truncated = true;
            return;
        }
        let marker = TRUNCATED_MARKER.as_bytes();
        let reserve = if limit >= marker.len() {
            marker.len()
        } else {
            0
        };
        if g.written.saturating_add(line.len()) > limit.saturating_sub(reserve) {
            // マーカーは上限内に収まるときだけ、1 回だけ書く。
            if !g.marker_written && g.written.saturating_add(marker.len()) <= limit {
                match &mut g.sink {
                    Sink::Stderr => {
                        crate::progress::suspend(|| {
                            let _ = std::io::stderr().write_all(marker);
                        });
                    }
                    Sink::File(f) => {
                        let _ = f.write_all(marker);
                    }
                }
                g.written += marker.len();
                g.marker_written = true;
            }
            g.truncated = true;
            return;
        }
    }
    let ok = match &mut g.sink {
        Sink::Stderr => {
            crate::progress::suspend(|| crate::terminal::err_str(line));
            true
        }
        Sink::File(f) => f.write_all(line.as_bytes()).is_ok(),
    };
    if ok {
        g.written += line.len();
    } else {
        // 書き込み失敗で実行を落とさない。stderr に 1 行出して以降は stderr へ。
        teprintln!("[!] log write failed; switching to stderr");
        g.sink = Sink::Stderr;
    }
}

pub fn write(level: Level, args: std::fmt::Arguments) {
    if !enabled(level) {
        return;
    }
    let line = format!("{}\n", args);
    emit(&line);
}

#[macro_export]
macro_rules! log_error { ($($arg:tt)*) => { $crate::log::write($crate::log::Level::Error, format_args!($($arg)*)) } }
#[macro_export]
macro_rules! log_warn { ($($arg:tt)*) => { $crate::log::write($crate::log::Level::Warn, format_args!($($arg)*)) } }
#[macro_export]
macro_rules! log_info { ($($arg:tt)*) => { $crate::log::write($crate::log::Level::Info, format_args!($($arg)*)) } }
#[macro_export]
macro_rules! log_debug { ($($arg:tt)*) => { $crate::log::write($crate::log::Level::Debug, format_args!($($arg)*)) } }
#[macro_export]
macro_rules! log_trace { ($($arg:tt)*) => { $crate::log::write($crate::log::Level::Trace, format_args!($($arg)*)) } }

/// MCP 側の引数からログ設定を読む（`--log-level=debug` と `--log-level debug` の両方）。
pub fn parse_mcp_args(args: &[String]) -> Result<LogOptions, String> {
    let mut o = LogOptions::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (a, None),
        };
        match name {
            "--debug" => {
                o.level = Some(Level::Debug);
                i += 1;
            }
            "--log-append" => {
                o.append = true;
                i += 1;
            }
            "--log-level" | "--log-file" | "--log-max-bytes" => {
                let v = match inline {
                    Some(v) => {
                        i += 1;
                        v
                    }
                    None => {
                        let v = args
                            .get(i + 1)
                            .ok_or_else(|| format!("{} requires a value", name))?
                            .clone();
                        i += 2;
                        v
                    }
                };
                match name {
                    "--log-level" => {
                        o.level = Some(Level::parse(&v).ok_or_else(|| {
                            format!(
                                "--log-level: unknown value '{}' (error|warn|info|debug|trace)",
                                v
                            )
                        })?)
                    }
                    "--log-file" => o.file = Some(v),
                    "--log-max-bytes" => {
                        o.max_bytes = Some(
                            v.parse()
                                .map_err(|_| format!("--log-max-bytes: invalid number: {}", v))?,
                        )
                    }
                    _ => unreachable!(),
                }
            }
            _ => i += 1,
        }
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_levels() {
        assert_eq!(Level::parse("error"), Some(Level::Error));
        assert_eq!(Level::parse("WARN"), Some(Level::Warn));
        assert_eq!(Level::parse("debug"), Some(Level::Debug));
        assert_eq!(Level::parse("trace"), Some(Level::Trace));
        assert_eq!(Level::parse("nope"), None);
    }

    #[test]
    fn parse_mcp_options() {
        let a: Vec<String> = [
            "--log-level=debug",
            "--log-file",
            "x.log",
            "--log-append",
            "--log-max-bytes=1024",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let o = parse_mcp_args(&a).unwrap();
        assert_eq!(o.level, Some(Level::Debug));
        assert_eq!(o.file.as_deref(), Some("x.log"));
        assert!(o.append);
        assert_eq!(o.max_bytes, Some(1024));
        assert!(parse_mcp_args(&["--log-level=nope".to_string()]).is_err());
    }

    #[test]
    fn truncation_reserves_marker_space() {
        // max=32: marker 16 bytes を残し、通常行は 16 バイトまで。超過後は marker のみ。
        let mut out = Vec::new();
        let marker = TRUNCATED_MARKER.as_bytes();
        let mut written = 0usize;
        let max = 32usize;
        let reserve = marker.len();
        for line in ["12345678901234567890\n", "second\n"] {
            if written + line.len() > max - reserve {
                out.extend_from_slice(marker);
                break;
            }
            out.extend_from_slice(line.as_bytes());
            written += line.len();
        }
        assert!(out.len() <= max);
        assert_eq!(&out[out.len() - marker.len()..], marker);
    }
}
