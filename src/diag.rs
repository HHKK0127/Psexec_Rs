//! 診断のローカル描画（CLI stderr の枠と MCP の助け）。
//!
//! - 色ポリシーは `--color` / `--no-color` と環境変数（NO_COLOR / CLICOLOR /
//!   CLICOLOR_FORCE）から `ColorChoice` を決める。VT 有効化は anstream に任せる。
//! - 罫線は `--ascii` で ASCII、既定は Unicode。幅は `--width`（既定は stderr の
//!   端末幅、取得できなければ 120、最小 40）。
//! - キャレットは表示幅（unicode-width）で位置を決める。全角文字の下に来る。
//! - JSON の `source_line` / `caret` / `message` には ANSI を入れない。

use std::io::IsTerminal;

use annotate_snippets::renderer::DecorStyle;
use annotate_snippets::{AnnotationKind, Group, Level, Renderer, Snippet};
use anstream::ColorChoice;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::jsengine::JsError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderErrors {
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderOptions {
    pub color: ColorMode,
    pub ascii: bool,
    pub width: Option<usize>,
    pub context_lines: usize,
    pub render_errors: RenderErrors,
    pub hyperlink: crate::terminal::HyperlinkMode,
    pub console_enc: crate::terminal::ConsoleEncMode,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            color: ColorMode::Auto,
            ascii: false,
            width: None,
            context_lines: 1,
            render_errors: RenderErrors::Auto,
            hyperlink: crate::terminal::HyperlinkMode::Auto,
            console_enc: crate::terminal::ConsoleEncMode::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RenderConfig {
    pub color: ColorChoice,
    pub color_enabled: bool,
    pub decor: DecorStyle,
    pub width: usize,
    pub context_lines: usize,
    pub render_errors: bool,
}

impl RenderConfig {
    pub fn resolve(opts: &RenderOptions, stderr_is_tty: bool, stderr_width: Option<usize>) -> Self {
        let color = resolve_color(opts.color, stderr_is_tty);
        let width = opts
            .width
            .unwrap_or_else(|| stderr_width.unwrap_or(120))
            .max(40);
        let decor = if opts.ascii {
            DecorStyle::Ascii
        } else {
            DecorStyle::Unicode
        };
        let render_errors = match opts.render_errors {
            RenderErrors::Always => true,
            RenderErrors::Never => false,
            RenderErrors::Auto => stderr_is_tty,
        };
        Self {
            color,
            color_enabled: color != ColorChoice::Never,
            decor,
            width,
            context_lines: opts.context_lines,
            render_errors,
        }
    }
}

/// 色決定に使う環境のスナップショット（単体テストで優先順位を固定するため分離）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ColorEnv {
    /// NO_COLOR が非空（空文字は未設定扱い）。
    no_color: bool,
    /// CLICOLOR_FORCE / FORCE_COLOR のどちらかが非空かつ "0" 以外。
    force_color: bool,
    /// CLICOLOR=0。
    clicolor_off: bool,
    tty: bool,
}

fn nonempty_nonzero(v: Option<&std::ffi::OsStr>) -> bool {
    matches!(v, Some(v) if !v.is_empty() && v != "0")
}

fn env_nonempty_nonzero(name: &str) -> bool {
    nonempty_nonzero(std::env::var_os(name).as_deref())
}

fn color_env(stderr_is_tty: bool) -> ColorEnv {
    ColorEnv {
        no_color: anstyle_query::no_color(),
        force_color: env_nonempty_nonzero("CLICOLOR_FORCE") || env_nonempty_nonzero("FORCE_COLOR"),
        clicolor_off: anstyle_query::clicolor() == Some(false),
        tty: stderr_is_tty,
    }
}

/// 優先順位: 明示フラグ > NO_COLOR(非空) > CLICOLOR_FORCE/FORCE_COLOR(非空かつ0以外)
/// > CLICOLOR=0 > TTY と端末能力。
///
/// `Always` / `Never`（`--no-color` を含む）だけが環境変数を無視して上書きする。
/// `Auto` は未指定の既定値と同じ経路に落ち、環境変数と TTY の判定を通す
/// （`--color=auto` の明示と未指定を区別しない）。
fn resolve_color_with(mode: ColorMode, env: ColorEnv) -> ColorChoice {
    match mode {
        ColorMode::Always => ColorChoice::Always,
        ColorMode::Never => ColorChoice::Never,
        ColorMode::Auto => {
            if env.no_color {
                ColorChoice::Never
            } else if env.force_color {
                ColorChoice::Always
            } else if env.clicolor_off {
                ColorChoice::Never
            } else if env.tty {
                ColorChoice::Auto
            } else {
                ColorChoice::Never
            }
        }
    }
}

fn resolve_color(mode: ColorMode, stderr_is_tty: bool) -> ColorChoice {
    resolve_color_with(mode, color_env(stderr_is_tty))
}

/// `--color=auto|always|never` 等を読む。それ以外の引数は無視する。
pub fn parse_render_options(args: &[String]) -> Result<RenderOptions, String> {
    let mut o = RenderOptions::default();
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--no-color" {
            o.color = ColorMode::Never;
            i += 1;
            continue;
        }
        if a == "--ascii" {
            o.ascii = true;
            i += 1;
            continue;
        }
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (a, None),
        };
        let takes_value = matches!(
            name,
            "--color"
                | "--width"
                | "--context-lines"
                | "--render-errors"
                | "--hyperlink"
                | "--console-encoding"
        );
        if !takes_value {
            i += 1;
            continue;
        }
        let value = match inline {
            Some(v) => {
                i += 1;
                v.to_string()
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
            "--color" => {
                o.color = match value.as_str() {
                    "auto" => ColorMode::Auto,
                    "always" => ColorMode::Always,
                    "never" => ColorMode::Never,
                    other => {
                        return Err(format!(
                            "--color: invalid value '{}' (auto|always|never)",
                            other
                        ))
                    }
                }
            }
            "--width" => {
                let n: usize = value
                    .parse()
                    .map_err(|_| format!("--width: invalid number: {}", value))?;
                if n == 0 {
                    return Err("--width: must be > 0".into());
                }
                o.width = Some(n);
            }
            "--context-lines" => {
                let n: usize = value
                    .parse()
                    .map_err(|_| format!("--context-lines: invalid number: {}", value))?;
                o.context_lines = n;
            }
            "--render-errors" => {
                o.render_errors = match value.as_str() {
                    "auto" => RenderErrors::Auto,
                    "always" => RenderErrors::Always,
                    "never" => RenderErrors::Never,
                    other => {
                        return Err(format!(
                            "--render-errors: invalid value '{}' (auto|always|never)",
                            other
                        ))
                    }
                }
            }
            "--hyperlink" => {
                o.hyperlink = crate::terminal::HyperlinkMode::parse(&value).ok_or_else(|| {
                    format!("--hyperlink: invalid value '{}' (auto|always|never)", value)
                })?;
            }
            "--console-encoding" => {
                o.console_enc =
                    crate::terminal::ConsoleEncMode::parse(&value).ok_or_else(|| {
                        format!(
                            "--console-encoding: invalid value '{}' (auto|utf8|cp932|raw)",
                            value
                        )
                    })?;
            }
            _ => unreachable!(),
        }
    }
    Ok(o)
}

/// 表示幅で切り詰める。切ったら末尾に `…` を付ける（幅 1 として数える）。
pub fn clip_display(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max_width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let budget = max_width.saturating_sub(1); // 末尾の … の分
    for ch in s.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(1);
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

/// 指定 char 位置（0 始まり）のバイト境界と、その文字のバイト長を返す。
fn char_span(line: &str, char_idx: usize) -> (usize, usize) {
    if let Some((b, ch)) = line.char_indices().nth(char_idx) {
        (b, ch.len_utf8())
    } else {
        (line.len(), 0)
    }
}

fn caret_char_index(caret: Option<&str>) -> usize {
    caret
        .and_then(|c| c.chars().position(|ch| ch == '^'))
        .unwrap_or(0)
}

/// MCP の `codeFrame`: ASCII ガター付きの 1 行フレーム（ANSI 無し）。
/// 全体を Markdown のコードフェンスで囲む。3 連以上のバッククォートを含む場合は
/// 5 個のフェンスに切り替える。
pub fn code_frame(source_line: &str, caret: Option<&str>, line: Option<u32>) -> String {
    const MAX_WIDTH: usize = 120;
    let line_no = line.unwrap_or(1);
    let w = line_no.to_string().len();
    let gutter = format!("{:>w$} | ", line_no);
    let inner_avail = MAX_WIDTH.saturating_sub(w + 3).max(1);
    let displayed = clip_display(source_line, inner_avail);
    // JSON の caret は表示幅ぶんの空白 + `^`（全角は 2 桁）。
    let mut caret_col = caret_char_index(caret);
    if caret_col >= inner_avail {
        caret_col = inner_avail.saturating_sub(1);
    }
    let blank_gutter = format!("{:>w$} |", "");
    let caret_line = format!("{:>w$} | {}^", "", " ".repeat(caret_col), w = w);
    let body = format!("{blank_gutter}\n{gutter}{displayed}\n{caret_line}");
    let fence = if has_triple_backticks(&body) {
        "`````"
    } else {
        "```"
    };
    format!("{fence}\n{body}\n{fence}")
}

fn has_triple_backticks(s: &str) -> bool {
    let mut run = 0usize;
    for ch in s.chars() {
        if ch == '`' {
            run += 1;
            if run >= 3 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

/// MCP の `codeFrameAnsi`: annotate-snippets の styled レンダラで描く。
fn char_at_display_col(s: &str, target: usize) -> (usize, usize) {
    let mut used = 0usize;
    for (b, ch) in s.char_indices() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(1);
        if used + w > target {
            return (b, ch.len_utf8());
        }
        used += w;
    }
    (s.len(), 0)
}

pub fn code_frame_ansi(err: &JsError) -> Option<String> {
    let source_line = err.source_line.as_deref()?;
    let line_no = err.line.unwrap_or(1) as usize;
    let target_col = caret_char_index(err.caret.as_deref());
    let (b, len) = char_at_display_col(source_line, target_col);
    let end = if len == 0 { b } else { b + len };
    let span = b..end.min(source_line.len()).max(b);
    let snippet = Snippet::source(source_line)
        .path("script")
        .line_start(line_no)
        .fold(false)
        .annotation(AnnotationKind::Primary.span(span));
    let group = Group::with_level(Level::ERROR).element(snippet);
    let renderer = Renderer::styled()
        .term_width(120)
        .decor_style(DecorStyle::Unicode);
    Some(renderer.render(&[group]))
}

/// CLI（`psexec_rs mcp` の stderr）に出す枠。タイトル行は出さず、`message` は
/// 別行に素で出す。前後の空行は呼び出し側で付ける。
pub fn render_cli_frame(script: &str, err: &JsError, cfg: &RenderConfig, path: &str) -> String {
    let msg = crate::terminal::current().linkify(&clip_display(&err.message, cfg.width));
    let mut out = String::new();
    out.push_str(&msg);
    out.push('\n');
    let Some(line) = err.line else {
        return out.trim_end().to_string();
    };
    let line = line as usize;
    let lines: Vec<&str> = script
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    if line == 0 || line > lines.len() {
        return out.trim_end().to_string();
    }
    let ctx = cfg.context_lines;
    let start = line.saturating_sub(ctx).max(1);
    let end = (line + ctx).min(lines.len());
    let slice = &lines[start - 1..end];
    let source = slice.join("\n");

    // エラー位置（1 始まりの列）を、スニペット内のバイト位置へ。
    let line_text = lines[line - 1];
    let col0 = err.column.unwrap_or(1).saturating_sub(1) as usize;
    let (line_byte, char_len) = char_span(line_text, col0);
    let before: usize = slice[..line - start]
        .iter()
        .map(|l| l.len() + 1)
        .sum::<usize>();
    let start_b = (before + line_byte).min(source.len());
    let end_b = (start_b + char_len.max(1)).min(source.len());
    let span = start_b..end_b.max(start_b + 0);

    let snippet = Snippet::source(&source)
        .path(path)
        .line_start(start)
        .fold(false)
        .annotation(AnnotationKind::Primary.span(span));
    let group = Group::with_level(Level::ERROR).element(snippet);
    let mut renderer = if cfg.color_enabled {
        Renderer::styled()
    } else {
        Renderer::plain()
    };
    renderer = renderer.term_width(cfg.width).decor_style(cfg.decor);
    let frame = renderer.render(&[group]);
    out.push_str(&link_header_path(frame.trim_end_matches('\n'), path));
    out
}

/// 枠のヘッダ行（`--> <path>:<line>:<col>`）のパスだけを OSC 8 にする。
/// `--hyperlink` 無効・`script`・`file://` にできないパス・CP932 で表せないパスはそのまま。
fn link_header_path(frame: &str, path: &str) -> String {
    if path.is_empty() || path == "script" || !crate::terminal::current().hyperlink {
        return frame.to_string();
    }
    // 絶対パスだけリンクにする（`stdin` などは対象外）。
    let is_abs = path.starts_with('/') || (path.len() >= 2 && path.as_bytes()[1] == b':');
    if !is_abs {
        return frame.to_string();
    }
    if !crate::terminal::label_representable(path) {
        return frame.to_string();
    }
    let Some(url) = crate::terminal::file_url(path) else {
        return frame.to_string();
    };
    let linked = format!("\x1b]8;;{}\x1b\\{}\x1b]8;;\x1b\\", url, path);
    // ヘッダは「path:行:列」の形。`path:` の直後の 1 箇所だけ置換する
    // （デコレーションが ASCII/Unicode のどちらでも効く）。
    let mut search = 0;
    while let Some(rel) = frame[search..].find(path) {
        let abs = search + rel;
        if frame[abs + path.len()..].starts_with(':') {
            let mut out = String::with_capacity(frame.len() + linked.len());
            out.push_str(&frame[..abs]);
            out.push_str(&linked);
            out.push_str(&frame[abs + path.len()..]);
            return out;
        }
        search = abs + path.len();
    }
    frame.to_string()
}

/// ステータスや終了コードを変えず、stderr が TTY かだけを返す。
pub fn stderr_is_tty() -> bool {
    std::io::stderr().is_terminal()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_options_defaults_and_forms() {
        let o = parse_render_options(&[]).unwrap();
        assert_eq!(o.color, ColorMode::Auto);
        assert!(!o.ascii);
        assert_eq!(o.width, None);
        assert_eq!(o.context_lines, 1);
        assert_eq!(o.render_errors, RenderErrors::Auto);

        let args: Vec<String> = [
            "--color=always",
            "--ascii",
            "--width",
            "40",
            "--context-lines=0",
            "--render-errors=never",
            "--no-color",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let o = parse_render_options(&args).unwrap();
        assert_eq!(o.color, ColorMode::Never);
        assert!(o.ascii);
        assert_eq!(o.width, Some(40));
        assert_eq!(o.context_lines, 0);
        assert_eq!(o.render_errors, RenderErrors::Never);

        assert!(parse_render_options(&["--color=bogus".to_string()]).is_err());
        assert!(parse_render_options(&["--width=abc".to_string()]).is_err());
        assert!(parse_render_options(&["--width=0".to_string()]).is_err());
    }

    #[test]
    fn color_priority_order_is_fixed() {
        let never = ColorChoice::Never;
        let always = ColorChoice::Always;
        let auto = ColorChoice::Auto;
        // 1. 明示フラグは環境変数より優先
        let env = ColorEnv {
            no_color: true,
            force_color: true,
            clicolor_off: true,
            tty: true,
        };
        assert_eq!(resolve_color_with(ColorMode::Always, env), always);
        assert_eq!(resolve_color_with(ColorMode::Never, env), never);
        // 2. NO_COLOR（非空）は FORCE より優先
        let env = ColorEnv {
            no_color: true,
            force_color: true,
            clicolor_off: false,
            tty: true,
        };
        assert_eq!(resolve_color_with(ColorMode::Auto, env), never);
        // 3. FORCE_COLOR / CLICOLOR_FORCE は非 TTY でも有効
        let env = ColorEnv {
            force_color: true,
            tty: false,
            ..ColorEnv::default()
        };
        assert_eq!(resolve_color_with(ColorMode::Auto, env), always);
        // 4. CLICOLOR=0 は TTY でも無効
        let env = ColorEnv {
            clicolor_off: true,
            tty: true,
            ..ColorEnv::default()
        };
        assert_eq!(resolve_color_with(ColorMode::Auto, env), never);
        // 5. NO_COLOR=""（未設定扱い）＋ TTY + auto は色あり（Auto）
        let env = ColorEnv {
            no_color: false,
            tty: true,
            ..ColorEnv::default()
        };
        assert_eq!(resolve_color_with(ColorMode::Auto, env), auto);
        // 非 TTY + auto は無効
        let env = ColorEnv::default();
        assert_eq!(resolve_color_with(ColorMode::Auto, env), never);
    }

    #[test]
    fn auto_no_color_tty_is_never() {
        let env = ColorEnv {
            no_color: true,
            tty: true,
            ..ColorEnv::default()
        };
        assert_eq!(resolve_color_with(ColorMode::Auto, env), ColorChoice::Never);
    }

    #[test]
    fn auto_clicolor_force_non_tty_is_always() {
        let env = ColorEnv {
            force_color: true,
            tty: false,
            ..ColorEnv::default()
        };
        assert_eq!(
            resolve_color_with(ColorMode::Auto, env),
            ColorChoice::Always
        );
    }

    #[test]
    fn auto_empty_no_color_with_force_color_is_always() {
        // NO_COLOR="" は未設定扱い（no_color=false）、FORCE_COLOR=1 が効く。
        let env = ColorEnv {
            force_color: true,
            tty: false,
            ..ColorEnv::default()
        };
        assert_eq!(
            resolve_color_with(ColorMode::Auto, env),
            ColorChoice::Always
        );
    }

    #[test]
    fn always_no_color_is_always() {
        let env = ColorEnv {
            no_color: true,
            tty: true,
            ..ColorEnv::default()
        };
        assert_eq!(
            resolve_color_with(ColorMode::Always, env),
            ColorChoice::Always
        );
    }

    #[test]
    fn explicit_auto_is_same_as_default() {
        let o = parse_render_options(&[]).unwrap();
        assert_eq!(o.color, ColorMode::Auto);
        let o2 = parse_render_options(&["--color=auto".to_string()]).unwrap();
        assert_eq!(o2.color, o.color);
        let env = ColorEnv {
            no_color: true,
            force_color: true,
            clicolor_off: true,
            tty: true,
        };
        assert_eq!(
            resolve_color_with(o.color, env),
            resolve_color_with(o2.color, env)
        );
    }

    #[test]
    fn force_color_env_parsing() {
        use std::ffi::OsStr;
        assert!(!nonempty_nonzero(None));
        assert!(!nonempty_nonzero(Some(OsStr::new(""))));
        assert!(!nonempty_nonzero(Some(OsStr::new("0"))));
        assert!(nonempty_nonzero(Some(OsStr::new("1"))));
        assert!(nonempty_nonzero(Some(OsStr::new("yes"))));
    }

    #[test]
    fn width_clamps_to_at_least_40() {
        let o = RenderOptions {
            width: Some(10),
            ..RenderOptions::default()
        };
        let c = RenderConfig::resolve(&o, false, None);
        assert_eq!(c.width, 40);
        let o = RenderOptions::default();
        let c = RenderConfig::resolve(&o, false, Some(100));
        assert_eq!(c.width, 100);
        let c = RenderConfig::resolve(&o, false, None);
        assert_eq!(c.width, 120);
    }

    #[test]
    fn display_width_clip_counts_fullwidth_as_two() {
        assert_eq!(UnicodeWidthStr::width("日本"), 4);
        let s = clip_display("日本語", 4);
        assert_eq!(s, "日…"); // 日(2) + …(1) = 3 <= 4, 本(2) は入らない
        assert!(UnicodeWidthStr::width(s.as_str()) <= 4);
    }

    #[test]
    fn code_frame_aligns_fullwidth_caret() {
        // 「日本語」の 3 文字目（語）にキャレット。表示幅は 日=2 本=2 なので 4。
        let frame = code_frame("日本語", Some("    ^"), Some(3));
        let lines: Vec<&str> = frame.lines().collect();
        // fence, blank gutter, line, caret, fence
        assert!(lines[0].starts_with("```"));
        let caret_line = lines[3];
        let pos = caret_line.find('^').unwrap();
        let width_before = UnicodeWidthStr::width(&caret_line[..pos]);
        let code_start = lines[2].find('日').unwrap();
        let expected = UnicodeWidthStr::width(&lines[2][..code_start]) + 4;
        assert_eq!(width_before, expected);
    }

    #[test]
    fn code_frame_switches_fence_on_backticks() {
        let f = code_frame("let x = ```a```;", Some("        ^"), Some(1));
        assert!(f.starts_with("`````\n"));
        assert!(f.ends_with("\n`````"));
        let f = code_frame("let x = `a`;", Some("        ^"), Some(1));
        assert!(f.starts_with("```\n"));
    }

    #[test]
    fn code_frame_within_120_display_width() {
        let long = "a".repeat(300);
        let frame = code_frame(&long, Some("^"), Some(12));
        for l in frame.lines() {
            assert!(
                UnicodeWidthStr::width(l) <= 120,
                "width={} line={}",
                UnicodeWidthStr::width(l),
                l
            );
        }
    }

    #[test]
    fn cli_frame_fullwidth_caret_aligns() {
        let script = "let 日本 = ;";
        let err = JsError {
            code: "syntax".into(),
            name: Some("SyntaxError".into()),
            message: "unexpected token".into(),
            line: Some(1),
            column: Some(10),
            stack: None,
            source_line: Some("let 日本 = ;".into()),
            caret: Some("           ^".into()),
            value: None,
            logs: vec![],
            log_levels: vec![],
            logs_truncated: false,
            logs_dropped: 0,
        };
        let cfg = RenderConfig::resolve(
            &RenderOptions {
                color: ColorMode::Never,
                ascii: true,
                width: Some(80),
                ..RenderOptions::default()
            },
            false,
            None,
        );
        let out = render_cli_frame(script, &err, &cfg, "script");
        let lines: Vec<&str> = out.lines().collect();
        // message, header, gutter, code, caret
        let code_line = lines.iter().find(|l| l.contains("let 日本 = ;")).unwrap();
        let caret_line = lines.iter().find(|l| l.contains('^')).unwrap();
        assert_eq!(
            UnicodeWidthStr::width(*code_line),
            UnicodeWidthStr::width(*caret_line)
        );
        assert!(lines[1].contains("--> script:1:10"));
    }

    #[test]
    fn cli_frame_has_no_escape_when_color_never() {
        let script = "let a = 1;\nlet b = ;";
        let err = JsError {
            code: "syntax".into(),
            name: Some("SyntaxError".into()),
            message: "unexpected token".into(),
            line: Some(2),
            column: Some(9),
            stack: None,
            source_line: Some("let b = ;".into()),
            caret: Some("        ^".into()),
            value: None,
            logs: vec![],
            log_levels: vec![],
            logs_truncated: false,
            logs_dropped: 0,
        };
        let cfg = RenderConfig::resolve(
            &RenderOptions {
                color: ColorMode::Never,
                ascii: true,
                width: Some(40),
                ..RenderOptions::default()
            },
            false,
            None,
        );
        let out = render_cli_frame(script, &err, &cfg, "script");
        assert!(!out.contains('\x1b'));
        assert!(out.starts_with("unexpected token\n"));
        for line in out.lines() {
            assert!(
                UnicodeWidthStr::width(line) <= 40,
                "line too wide: {:?}",
                line
            );
        }
        assert!(out.contains('|'));
    }
}
