// SPDX-License-Identifier: MIT OR Apache-2.0
use super::help::{format_help_option, format_help_options, HELP_OPTIONS, MCP_HELP_OPTIONS};
use super::options::parse_processors;
use super::*;

#[test]
fn test_parse_basic() {
    let args = vec!["\\\\server".to_string(), "cmd".to_string()];

    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["server"]);
    assert_eq!(cli.app, "cmd");
}

#[test]
fn test_parse_system_account() {
    let args = vec![
        "\\\\server".to_string(),
        "-s".to_string(),
        "cmd".to_string(),
    ];

    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.use_system_account);
}

#[test]
fn test_parse_interactive() {
    let args = vec![
        "\\\\server".to_string(),
        "-i".to_string(),
        "1".to_string(),
        "cmd".to_string(),
    ];

    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.interactive);
    assert_eq!(cli.session_id, Some(1));
}

#[test]
fn test_parse_copy_force() {
    let args = vec![
        "\\\\server".to_string(),
        "-c".to_string(),
        "-f".to_string(),
        "app.exe".to_string(),
    ];

    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.copy_files);
    assert!(cli.force_copy);
}

#[test]
fn test_parse_working_dir() {
    let args = vec![
        "\\\\server".to_string(),
        "-w".to_string(),
        "C:\\temp".to_string(),
        "cmd".to_string(),
    ];

    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.working_dir, Some("C:\\temp".to_string()));
}

#[test]
fn test_parse_priority() {
    let args = vec![
        "\\\\server".to_string(),
        "-high".to_string(),
        "cmd".to_string(),
    ];

    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.priority, ProcessPriority::High);
}

#[test]
fn test_parse_dont_wait() {
    let args = vec![
        "\\\\server".to_string(),
        "-d".to_string(),
        "notepad".to_string(),
    ];

    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.dont_wait);
}

#[test]
fn test_parse_timeout() {
    let args = vec![
        "\\\\server".to_string(),
        "-n".to_string(),
        "30".to_string(),
        "cmd".to_string(),
    ];

    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.timeout_seconds, Some(30));
}

#[test]
fn test_parse_multiple_computers() {
    let args = vec!["\\\\server1,server2,server3".to_string(), "cmd".to_string()];

    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["server1", "server2", "server3"]);
}

#[test]
fn test_parse_complex() {
    let args = vec![
        "\\\\server1,server2".to_string(),
        "-u".to_string(),
        "admin".to_string(),
        "-p".to_string(),
        "pass".to_string(),
        "-s".to_string(),
        "-i".to_string(),
        "0".to_string(),
        "-c".to_string(),
        "-f".to_string(),
        "-w".to_string(),
        "C:\\temp".to_string(),
        "-d".to_string(),
        "-high".to_string(),
        "app.exe".to_string(),
        "arg1".to_string(),
        "arg2".to_string(),
    ];

    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["server1", "server2"]);
    assert_eq!(cli.user, Some("admin".to_string()));
    assert_eq!(cli.password.as_ref().map(|p| p.as_str()), Some("pass"));
    assert!(cli.use_system_account);
    assert!(cli.interactive);
    assert_eq!(cli.session_id, Some(0));
    assert!(cli.copy_files);
    assert!(cli.force_copy);
    assert_eq!(cli.working_dir, Some("C:\\temp".to_string()));
    assert!(cli.dont_wait);
    assert_eq!(cli.priority, ProcessPriority::High);
    assert_eq!(cli.app, "app.exe");
    assert_eq!(cli.app_args, vec!["arg1", "arg2"]);
}

#[test]
fn test_parse_env_dash_e_is_noprofile() {
    let args = vec![
        "\\\\server".to_string(),
        "-e".to_string(),
        "cmd".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.no_profile);
    assert!(cli.environment.is_empty());
}

#[test]
fn test_parse_env_flag() {
    let args = vec![
        "\\\\server".to_string(),
        "-env".to_string(),
        "A=B".to_string(),
        "cmd".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.environment.get("A"), Some(&"B".to_string()));
    assert!(!cli.no_profile);
}

#[test]
fn test_parse_env_rejects_empty_name() {
    let args = args_of(&["\\\\server", "-env", "=B", "cmd"]);
    assert!(parse_command_line_args(&args).is_err());
}

#[test]
fn test_run_options_include_sorted_env() {
    let args = args_of(&["\\\\server", "-env", "B=2", "-env", "a=1", "cmd"]);
    let cli = parse_command_line_args(&args).unwrap();
    let opts = to_run_options(cli);
    assert_eq!(
        opts.settings.environment,
        vec![
            ("a".to_string(), "1".to_string()),
            ("B".to_string(), "2".to_string())
        ]
    );
    assert!(!opts.warnings.iter().any(|w| w.contains("-env")));
}

#[test]
fn test_redirect_options_are_passed_without_warning() {
    let args = args_of(&[
        "\\\\server",
        "-stdin",
        "C:\\in.txt",
        "-stdout",
        "C:\\out.txt",
        "-stderr",
        "C:\\err.txt",
        "cmd",
    ]);
    let cli = parse_command_line_args(&args).unwrap();
    let opts = to_run_options(cli);
    assert_eq!(opts.redirect_stdin.as_deref(), Some("C:\\in.txt"));
    assert_eq!(opts.redirect_stdout.as_deref(), Some("C:\\out.txt"));
    assert_eq!(opts.redirect_stderr.as_deref(), Some("C:\\err.txt"));
    assert!(!opts.warnings.iter().any(|w| w.contains("未実装")));
}

#[test]
fn test_redirect_with_detached_warns() {
    let args = args_of(&["\\\\server", "-d", "-stdout", "C:\\out.txt", "cmd"]);
    let cli = parse_command_line_args(&args).unwrap();
    let opts = to_run_options(cli);
    assert!(opts
        .warnings
        .iter()
        .any(|w| w.contains("-d") && w.contains("-stdout")));
}

#[test]
fn test_redirect_with_detached_local_has_no_warning() {
    let args = args_of(&["-d", "-stdout", "C:\\out.txt", "cmd"]);
    let cli = parse_command_line_args(&args).unwrap();
    let opts = to_run_options(cli);
    assert!(!opts
        .warnings
        .iter()
        .any(|w| w.contains("-d") && w.contains("-stdout")));
}

#[test]
fn test_parse_password_file() {
    let args = vec![
        "\\\\server".to_string(),
        "-p@".to_string(),
        "C:\\pw.txt".to_string(),
        "cmd".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.password_file, Some("C:\\pw.txt".to_string()));
    assert!(!cli.password_file_delete);
}

#[test]
fn test_parse_password_file_delete() {
    let args = vec![
        "\\\\server".to_string(),
        "-p@d".to_string(),
        "C:\\pw.txt".to_string(),
        "cmd".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.password_file, Some("C:\\pw.txt".to_string()));
    assert!(cli.password_file_delete);
}

#[test]
fn test_options_after_app_are_args() {
    let args = vec![
        "\\\\server".to_string(),
        "-s".to_string(),
        "cmd".to_string(),
        "/c".to_string(),
        "ping".to_string(),
        "-n".to_string(),
        "10".to_string(),
        "127.0.0.1".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.app, "cmd");
    assert_eq!(cli.app_args, vec!["/c", "ping", "-n", "10", "127.0.0.1"]);
    assert_eq!(cli.timeout_seconds, None);
}

#[test]
fn test_parse_affinity_one_based_and_ranges() {
    // 1始まり: `-a 1` は bit0、`-a 1-3` は bit0..2。
    assert_eq!(parse_processors("1").unwrap(), vec![1]);
    assert_eq!(parse_processors("2,3").unwrap(), vec![2, 3]);
    assert_eq!(parse_processors("1-3").unwrap(), vec![1, 2, 3]);
    assert_eq!(parse_processors("1,3-4").unwrap(), vec![1, 3, 4]);
    // 降順の範囲は昇順に正規化する
    assert_eq!(parse_processors("3-1").unwrap(), vec![1, 2, 3]);
    // 重複は許容（マスクに落ちると吸収される）
    assert_eq!(parse_processors("1,1,2").unwrap(), vec![1, 1, 2]);

    // マスク変換: `-a 1,3-4` -> 0b1101
    let mask = parse_processors("1,3-4")
        .unwrap()
        .iter()
        .fold(0usize, |m, &c| m | (1usize << (c - 1)));
    assert_eq!(mask, 0b1101);

    let args = vec![
        "\\\\server".to_string(),
        "-a".to_string(),
        "1,3-4".to_string(),
        "cmd".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.processors, Some(vec![1, 3, 4]));
}

#[test]
fn test_parse_affinity_invalid() {
    // 1始まりなので 0 は無効。空指定・空要素・非数値もエラー。
    assert!(parse_processors("0").is_err());
    assert!(parse_processors("").is_err());
    assert!(parse_processors("1,,2").is_err());
    assert!(parse_processors("1-0").is_err());
    assert!(parse_processors("0-2").is_err());
    assert!(parse_processors("x").is_err());
    assert!(parse_processors("1-").is_err());
    assert!(parse_processors("-1").is_err());

    let args = vec![
        "\\\\server".to_string(),
        "-a".to_string(),
        "0".to_string(),
        "cmd".to_string(),
    ];
    assert!(parse_command_line_args(&args).is_err());
}

#[test]
fn test_parse_service_name() {
    // -r はサービス名。既定の -sname も同じフィールドに入る。
    let args = vec![
        "\\\\server".to_string(),
        "-r".to_string(),
        "mysvc".to_string(),
        "cmd".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.service_name, Some("mysvc".to_string()));

    // 空・256 文字超・\ / を含む指定はエラー（-2）
    for bad in ["a\\b", "a/b", ""] {
        let args = vec![
            "\\\\server".to_string(),
            "-r".to_string(),
            bad.to_string(),
            "cmd".to_string(),
        ];
        assert!(
            parse_command_line_args(&args).is_err(),
            "should reject {bad:?}"
        );
    }
    let long = "x".repeat(257);
    let args = vec![
        "\\\\server".to_string(),
        "-r".to_string(),
        long,
        "cmd".to_string(),
    ];
    assert!(parse_command_line_args(&args).is_err());

    // -realtime は残る（-r はサービス名に転用）
    let args = vec![
        "\\\\server".to_string(),
        "-realtime".to_string(),
        "cmd".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.priority, ProcessPriority::Realtime);
}

#[test]
fn test_parse_elevate_h() {
    // -h は昇格（help ではない）。help は -? / /? / --help。
    let args = vec![
        "\\\\server".to_string(),
        "-h".to_string(),
        "cmd".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.elevate);
    assert!(!cli.show_help);

    let args = vec!["--help".to_string()];
    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.show_help);

    // -l は limited
    let args = vec![
        "\\\\server".to_string(),
        "-l".to_string(),
        "cmd".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.run_limited);
}

#[test]
fn test_parse_background_conflicts_with_priority() {
    // -background 単独は OK
    let args = vec![
        "\\\\server".to_string(),
        "-background".to_string(),
        "cmd".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.background);

    // 優先度との併用はエラー（-2）
    for p in ["-high", "-low", "-realtime", "-belownormal"] {
        let args = vec![
            "\\\\server".to_string(),
            "-background".to_string(),
            p.to_string(),
            "cmd".to_string(),
        ];
        assert!(parse_command_line_args(&args).is_err(), "should reject {p}");
    }
}

#[test]
fn test_parse_accepteula_ignored() {
    // -accepteula は解析して無視する（app として扱わない）。2 回でも壊れない。
    let args = vec![
        "\\\\server".to_string(),
        "-accepteula".to_string(),
        "-accepteula".to_string(),
        "cmd".to_string(),
        "/c".to_string(),
        "whoami".to_string(),
    ];
    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.accept_eula);
    assert_eq!(cli.app, "cmd");
    assert_eq!(cli.app_args, vec!["/c", "whoami"]);
}
fn args_of(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn test_parse_tail_host_after_options_and_command() {
    // -u u -p p -h -i cmd \\h: host is after every option and the command.
    let args = args_of(&["-u", "u", "-p", "p", "-h", "-i", "cmd", "\\\\h"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["h"]);
    assert_eq!(cli.app, "cmd");
    assert!(cli.app_args.is_empty());
    assert!(cli.elevate);
    assert!(cli.interactive);
    assert_eq!(cli.session_id, None);
    assert_eq!(cli.user.as_deref(), Some("u"));
    assert_eq!(cli.password.as_ref().map(|p| p.as_str()), Some("p"));
}

#[test]
fn test_parse_tail_host_with_command() {
    let args = args_of(&["\\\\h", "cmd", "/c", "dir"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["h"]);
    assert_eq!(cli.app, "cmd");
    assert_eq!(cli.app_args, vec!["/c", "dir"]);
}

#[test]
fn test_parse_tail_host_leaves_later_unc_as_arg() {
    let args = args_of(&["\\\\h", "cmd", "/c", "dir", "\\\\s\\share"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["h"]);
    assert_eq!(cli.app, "cmd");
    assert_eq!(cli.app_args, vec!["/c", "dir", "\\\\s\\share"]);
}

#[test]
fn test_parse_tail_host_i_numeric_consumes_session_only() {
    let args = args_of(&["-i", "3", "cmd", "\\\\h"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.session_id, Some(3));
    assert_eq!(cli.app, "cmd");
    assert_eq!(cli.computer_list, vec!["h"]);
}

#[test]
fn test_parse_tail_host_i_non_numeric_does_not_consume_command() {
    let args = args_of(&["-i", "cmd", "\\\\h"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.interactive);
    assert_eq!(cli.session_id, None);
    assert_eq!(cli.app, "cmd");
    assert_eq!(cli.computer_list, vec!["h"]);
}

#[test]
fn test_parse_tail_host_i_does_not_eat_host() {
    let args = args_of(&["-i", "\\\\h", "cmd"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["h"]);
    assert_eq!(cli.app, "cmd");
    assert!(cli.interactive);
    assert_eq!(cli.session_id, None);
}

#[test]
fn test_parse_remotepath_value_is_not_a_host() {
    let args = args_of(&["-remotepath", "\\\\s\\share\\psexec.exe", "\\\\h", "cmd"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["h"]);
    assert_eq!(cli.app, "cmd");
    assert_eq!(
        cli.remote_paexec_path.as_deref(),
        Some("\\\\s\\share\\psexec.exe")
    );
}

#[test]
fn test_parse_c_with_at_file_sets_copy_files() {
    let path = std::env::temp_dir().join(format!("psexec_rs_cli_hosts_{}.txt", std::process::id()));
    std::fs::write(&path, "h1\nh2\n").unwrap();
    let spec = format!("@{}", path.display());
    let args = vec!["-c".to_string(), spec, "app.exe".to_string()];
    let cli = parse_command_line_args(&args).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(cli.copy_files);
    assert_eq!(cli.computer_list, vec!["h1", "h2"]);
    assert_eq!(cli.app, "app.exe");
}

#[test]
fn test_parse_option_value_unc_is_not_host_for_copy() {
    let args = args_of(&["-c", "\\\\s\\share\\a.exe", "\\\\h"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["h"]);
    assert!(cli.copy_files);
    assert_eq!(cli.app, "\\\\s\\share\\a.exe");
}

#[test]
fn test_parse_option_value_unc_is_not_host_for_log_file() {
    let args = args_of(&["--log-file", "\\\\s\\share\\l.txt", "\\\\h", "cmd"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["h"]);
    assert_eq!(cli.app, "cmd");
    assert_eq!(cli.log.file.as_deref(), Some("\\\\s\\share\\l.txt"));
}

#[test]
fn test_parse_multiple_tail_and_leading_hosts() {
    let args = args_of(&["\\\\a", "\\\\b", "cmd"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["a", "b"]);
    assert_eq!(cli.app, "cmd");
}

#[test]
fn test_parse_no_host_is_local() {
    let args = args_of(&["cmd"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert!(cli.computer_list.is_empty());
    assert_eq!(cli.app, "cmd");
}

#[test]
fn test_parse_unknown_option_is_error() {
    let args = args_of(&["--bogus-option", "cmd"]);
    let err = parse_command_line_args(&args).unwrap_err();
    assert!(err.contains("unknown option: --bogus-option"), "err={err}");
}

#[test]
fn test_parse_unknown_option_with_host_is_error() {
    let args = args_of(&["\\\\h", "--bogus-option", "cmd"]);
    let err = parse_command_line_args(&args).unwrap_err();
    assert!(err.contains("unknown option: --bogus-option"), "err={err}");
}

#[test]
fn test_parse_single_dash_log_file_unc_not_host() {
    let args = args_of(&["-log-file", "\\\\s\\share\\l.txt", "\\\\h", "cmd"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["h"]);
    assert_eq!(cli.log.file.as_deref(), Some("\\\\s\\share\\l.txt"));
    assert_eq!(cli.app, "cmd");
}

#[test]
fn test_parse_single_dash_log_level_tail_host() {
    let args = args_of(&["-log-level", "debug", "\\\\h", "cmd", "/c", "echo", "hi"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["h"]);
    assert_eq!(cli.app, "cmd");
}

#[test]
fn test_parse_nobanner_is_noop() {
    let args = args_of(&["-nobanner", "cmd", "/c", "echo", "hi"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.app, "cmd");
    assert_eq!(cli.app_args, vec!["/c", "echo", "hi"]);
    assert!(cli.computer_list.is_empty());
}

#[test]
fn test_parse_nobanner_with_host() {
    let args = args_of(&["\\\\h", "-nobanner", "cmd", "/c", "echo", "hi"]);
    let cli = parse_command_line_args(&args).unwrap();
    assert_eq!(cli.computer_list, vec!["h"]);
    assert_eq!(cli.app, "cmd");
    assert_eq!(cli.app_args, vec!["/c", "echo", "hi"]);
}

#[test]
fn test_quote_windows_arg_plain_unchanged() {
    assert_eq!(quote_windows_arg("plain"), "plain");
    assert_eq!(
        quote_windows_arg("C:\\Windows\\System32"),
        "C:\\Windows\\System32"
    );
    assert_eq!(quote_windows_arg("-NoProfile"), "-NoProfile");
}

#[test]
fn test_quote_windows_arg_spaces_and_empty() {
    assert_eq!(quote_windows_arg(""), "\"\"");
    assert_eq!(
        quote_windows_arg("C:\\Program Files"),
        "\"C:\\Program Files\""
    );
    assert_eq!(quote_windows_arg("a\tb"), "\"a\tb\"");
    assert_eq!(quote_windows_arg("C:\\a b\\c"), "\"C:\\a b\\c\"");
}

#[test]
fn test_quote_windows_arg_quotes_and_backslashes() {
    // Embedded quote is escaped with a preceding backslash.
    assert_eq!(quote_windows_arg("a\"b"), "\"a\\\"b\"");
    // Backslashes before an embedded quote are doubled, plus one for the quote.
    assert_eq!(quote_windows_arg("a\\\"b"), "\"a\\\\\\\"b\"");
    // Trailing backslash before the closing quote is doubled.
    assert_eq!(
        quote_windows_arg("C:\\dir with space\\"),
        "\"C:\\dir with space\\\\\""
    );
}

#[test]
fn test_join_windows_args_preserves_space_args() {
    let args = vec![
        "/c".to_string(),
        "dir".to_string(),
        "C:\\Program Files".to_string(),
    ];
    assert_eq!(join_windows_args(&args), "/c dir \"C:\\Program Files\"");
}

#[test]
fn test_run_options_preserves_quoted_remote_args() {
    // cmd /c dir "C:\Program Files" must keep one argument with the space.
    let args = args_of(&["\\\\h", "cmd", "/c", "dir", "C:\\Program Files"]);
    let cli = parse_command_line_args(&args).unwrap();
    let opts = to_run_options(cli);
    assert_eq!(opts.settings.args, "/c dir \"C:\\Program Files\"");
    // Round-trip: the quoted tail parses back to the same logical arguments.
    assert_eq!(
        split_windows_args_for_test(&opts.settings.args),
        vec!["/c", "dir", "C:\\Program Files"]
    );

    let args = args_of(&["\\\\h", "powershell", "-File", "C:\\Program Files\\x.ps1"]);
    let cli = parse_command_line_args(&args).unwrap();
    let opts = to_run_options(cli);
    assert_eq!(opts.settings.args, "-File \"C:\\Program Files\\x.ps1\"");
}

/// Minimal CommandLineToArgvW-compatible splitter for round-trip checks in tests.
fn split_windows_args_for_test(cmdline: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut backslashes = 0usize;
    let mut had_token = false;
    for ch in cmdline.chars() {
        if ch == '\\' {
            backslashes += 1;
            continue;
        }
        if ch == '"' {
            if backslashes % 2 == 1 {
                cur.push_str(&"\\".repeat(backslashes / 2));
                cur.push('"');
            } else {
                cur.push_str(&"\\".repeat(backslashes / 2));
                in_quotes = !in_quotes;
            }
            backslashes = 0;
            had_token = true;
            continue;
        }
        cur.push_str(&"\\".repeat(backslashes));
        backslashes = 0;
        if !in_quotes && (ch == ' ' || ch == '\t') {
            if had_token || !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            had_token = false;
        } else {
            cur.push(ch);
            had_token = true;
        }
    }
    cur.push_str(&"\\".repeat(backslashes));
    if had_token || !cur.is_empty() {
        out.push(cur);
    }
    out
}
#[test]
fn help_options_match_parser_and_implementation_status() {
    let help = format_help_options().join("\n");
    assert!(
        help.contains("-e / -noprofile"),
        "missing -e/-noprofile help line"
    );
    assert!(help.contains("-env VAR=VALUE"), "missing -env help line");
    assert!(
        !help.contains("-e VAR=VALUE"),
        "old wrong -e env help line remains"
    );
    assert!(
        !help.contains("-realtime / -r"),
        "wrong -realtime/-r alias remains"
    );
    assert!(help.contains("-n seconds               Timeout for connection (default: 30)"));

    for opt in HELP_OPTIONS.iter().chain(MCP_HELP_OPTIONS.iter()) {
        assert!(
            help.contains(opt.usage),
            "help output missing usage {:?}",
            opt.usage
        );
        let lines = format_help_option(opt);
        let args = args_of(opt.probe);
        let cli = parse_command_line_args(&args).unwrap_or_else(|e| {
            panic!(
                "help option {:?} probe {:?} rejected: {e}",
                opt.usage, opt.probe
            )
        });
        let ro = to_run_options(cli);
        if let Some(flag) = opt.unimplemented {
            assert!(
                lines[0].contains("(未実装)"),
                "unimplemented option help line lacks (未実装): {:?}",
                lines[0]
            );
            let warned = ro
                .warnings
                .iter()
                .any(|w| w.contains(flag) && w.contains("未実装（無視されます）"));
            assert!(
                warned,
                "unimplemented option {:?} ({flag}) did not emit a warning; warnings={:?}",
                opt.usage, ro.warnings
            );
        } else {
            assert!(
                !lines[0].contains("(未実装)"),
                "implemented option help line marked (未実装): {:?}",
                lines[0]
            );
            assert!(
                !ro.warnings.iter().any(|w| w.contains("未実装")),
                "implemented option {:?} emitted 未実装 warning: {:?}",
                opt.usage,
                ro.warnings
            );
        }
    }
}

#[test]
fn invalid_host_characters_are_rejected() {
    for args in [
        args_of(&["\\\\host\\share", "cmd"]),
        args_of(&["\\\\host name", "cmd"]),
    ] {
        assert!(
            parse_command_line_args(&args).is_err(),
            "expected invalid host for {:?}",
            args
        );
    }
    let path = std::env::temp_dir().join(format!(
        "psexec_host_list_{}_{}.txt",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::write(&path, "okhost\nhost,other\n").unwrap();
    let args = args_of(&[&format!("@{}", path.display()), "cmd"]);
    assert!(parse_command_line_args(&args).is_err());
    let _ = std::fs::remove_file(&path);
}

#[cfg(not(feature = "mcp"))]
#[test]
fn no_default_help_hides_mcp_options() {
    let help = format_help_options().join("\n");
    assert!(
        !help.contains("mcp --") && !help.contains("MCP (psexec_rs mcp"),
        "MCP 無効ビルドのヘルプに MCP 項目が含まれている"
    );
}
