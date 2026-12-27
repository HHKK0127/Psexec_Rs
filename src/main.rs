use std::env;
use std::fs::{File, OpenOptions};
use std::os::windows::io::AsRawHandle;
use std::process::{exit, Command, Stdio};

use psexec_rs::cli::{
    parse_command_line_args, print_help, print_usage, to_run_options, CliArgs, RunOptions,
};
use psexec_rs::error::EXIT_ARGS;

fn main() {
    let args: Vec<String> = env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();

    if args.first().map(|a| a.as_str()) == Some("-service") {
        exit(psexec_rs::agent::service_main());
    }

    // 予約語（PsExec パースの前に処理する）
    if args.first().map(|a| a.as_str()) == Some("cred") {
        init_early_terminal();
        exit(psexec_rs::cred::main(&args[1..]));
    }
    if let Some(idx) = mcp_subcommand_index(&args) {
        #[cfg(feature = "mcp")]
        {
            let mut mcp_args = Vec::with_capacity(args.len().saturating_sub(1));
            mcp_args.extend_from_slice(&args[..idx]);
            mcp_args.extend_from_slice(&args[idx + 1..]);
            let code = psexec_rs::mcp::main(&mcp_args);
            psexec_rs::terminal::restore();
            exit(code);
        }
        #[cfg(not(feature = "mcp"))]
        {
            let _ = idx;
            init_early_terminal();
            psexec_rs::terminal::err_line(
                "MCP / Code Mode はこのビルドで無効です（feature `mcp` を有効にしてビルドしてください）",
            );
            exit(EXIT_ARGS);
        }
    }

    if args.len() == 1 && args[0] == "--version" {
        init_early_terminal();
        psexec_rs::terminal::out_line(&format!(
            "{} {}",
            env!("CARGO_PKG_NAME"),
            env!("CARGO_PKG_VERSION")
        ));
        exit(0);
    }

    if args.len() == 1 && (args[0] == "/?" || args[0] == "--help" || args[0] == "-?") {
        init_early_terminal();
        print_help();
        exit(0);
    }

    if args.is_empty() {
        init_early_terminal();
        print_usage();
        exit(EXIT_ARGS);
    }

    let cli = match parse_command_line_args(&args) {
        Ok(c) => c,
        Err(e) => {
            init_early_terminal();
            psexec_rs::terminal::err_line(&e);
            print_usage();
            exit(EXIT_ARGS);
        }
    };

    psexec_rs::terminal::init(psexec_rs::terminal::Terminal::resolve(
        cli.hyperlink,
        cli.console_encoding,
        matches!(cli.encoding, psexec_rs::encoding::EncMode::Raw),
        psexec_rs::diag::stderr_is_tty(),
        false, // CLI のローカル出力に色は無い（-h と log だけ）
    ));

    if cli.show_help {
        print_help();
        exit_restored(0);
    }
    if cli.show_usage {
        print_usage();
        exit_restored(EXIT_ARGS);
    }
    psexec_rs::log::init(&cli.log);

    let remote = !cli.computer_list.is_empty();
    // 接続やサービス作成の前に昇格を確認する。非昇格だと -4 まで進んでから
    // 失敗して原因が分かりにくい。cred / mcp は上の予約語で先に処理される。
    // --dry-run は接続しないので対象外（v0.3.0-5 で追加時に除外する）。
    let needs_admin = remote || cli.use_system_account || cli.interactive;
    if needs_admin && !cli.dry_run && !psexec_rs::win::is_admin() {
        psexec_rs::log_error!("[!] {}", psexec_rs::error::ELEVATION_MSG);
        exit_restored(psexec_rs::error::EXIT_NOT_ELEVATED);
    }
    let code = if remote {
        run_remote(cli)
    } else {
        run_local(cli)
    };
    exit_restored(code);
}

/// 先頭のグローバルオプションを読み飛ばし、最初の非オプションが `mcp` なら
/// その位置を返す（`psexec_rs --encoding cp932 mcp ...` を許可するため）。
fn mcp_subcommand_index(args: &[String]) -> Option<usize> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "mcp" {
            return Some(i);
        }
        if !a.starts_with('-') {
            return None;
        }
        if a.contains('=') {
            i += 1;
            continue;
        }
        let takes_value = psexec_rs::cli::option_takes_value(a)
            || matches!(
                a,
                "--color"
                    | "--width"
                    | "--context-lines"
                    | "--render-errors"
                    | "--allow-host"
                    | "--mcp-js-time-limit"
                    | "--mcp-time-limit"
                    | "--mcp-mem-limit"
                    | "--mcp-stack-size"
                    | "--mcp-max-logs"
                    | "--mcp-max-log-bytes"
                    | "--mcp-max-logs-total"
                    | "--mcp-max-body"
                    | "--mcp-max-code"
                    | "--mcp-max-response"
            );
        i += if takes_value { 2 } else { 1 };
    }
    None
}

/// CLI オプションを解釈する前の出力（help / usage / parse error / cred）向けの端末初期化。
/// コンソールのコードページに合わせて書き出す（未初期化の UTF-8 既定で CP932 化けするのを防ぐ）。
fn init_early_terminal() {
    psexec_rs::terminal::init(psexec_rs::terminal::Terminal::resolve(
        psexec_rs::terminal::HyperlinkMode::Auto,
        psexec_rs::terminal::ConsoleEncMode::Auto,
        false,
        psexec_rs::diag::stderr_is_tty(),
        false,
    ));
}

/// VT を元に戻してから終了する（`terminal::init` 後の終了経路）。
fn exit_restored(code: i32) -> ! {
    psexec_rs::terminal::restore();
    exit(code)
}

struct LocalRedirects {
    stdin: Option<File>,
    stdout: Option<File>,
    stderr: Option<File>,
}

/// ローカル実行の子プロセスを子孫ごと終了させる（タイムアウト時用）。
fn kill_local_process_tree(pid: u32) {
    let taskkill = std::env::var_os("SystemRoot")
        .map(|r| {
            std::path::PathBuf::from(r)
                .join("System32")
                .join("taskkill.exe")
        })
        .filter(|p| p.exists())
        .unwrap_or_else(|| std::path::PathBuf::from("taskkill"));
    let _ = Command::new(taskkill)
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// ローカル実行のリダイレクト先を開く。出力は全パスを開き終えるまで切り詰めない。
fn open_local_redirects(opts: &RunOptions) -> Result<LocalRedirects, String> {
    let paths = [
        opts.redirect_stdin.as_deref(),
        opts.redirect_stdout.as_deref(),
        opts.redirect_stderr.as_deref(),
    ];
    for i in 0..paths.len() {
        for j in (i + 1)..paths.len() {
            if let (Some(a), Some(b)) = (paths[i], paths[j]) {
                if a.eq_ignore_ascii_case(b) {
                    return Err("-stdin/-stdout/-stderr に同じファイルは指定できません".into());
                }
            }
        }
    }
    let stdin = match paths[0] {
        Some(p) => Some(File::open(p).map_err(|e| format!("-stdin {}: {}", p, e))?),
        None => None,
    };
    let stdout = match paths[1] {
        Some(p) => Some(
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(p)
                .map_err(|e| format!("-stdout {}: {}", p, e))?,
        ),
        None => None,
    };
    let stderr = match paths[2] {
        Some(p) => Some(
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(p)
                .map_err(|e| format!("-stderr {}: {}", p, e))?,
        ),
        None => None,
    };
    let mut stdout = stdout;
    let mut stderr = stderr;
    if let Some(f) = stdout.as_mut() {
        f.set_len(0)
            .map_err(|e| format!("-stdout {}: {}", paths[1].unwrap_or(""), e))?;
    }
    if let Some(f) = stderr.as_mut() {
        f.set_len(0)
            .map_err(|e| format!("-stderr {}: {}", paths[2].unwrap_or(""), e))?;
    }
    Ok(LocalRedirects {
        stdin,
        stdout,
        stderr,
    })
}

/// ローカル実行。コンピュータ名を省略した場合の既定。
fn run_local(cli: CliArgs) -> i32 {
    let opts = to_run_options(cli);
    for w in &opts.warnings {
        psexec_rs::log_warn!("[!] {}", w);
    }

    // --dry-run はローカルでも実行しない。
    if opts.dry_run {
        return psexec_rs::client::dry_run(&opts);
    }

    let mut cmd = Command::new(&opts.settings.app);
    cmd.args(&opts.app_args);
    if !opts.settings.working_dir.is_empty() {
        cmd.current_dir(&opts.settings.working_dir);
    }
    for (k, v) in &opts.settings.environment {
        cmd.env(k, v);
    }
    let redirects = match open_local_redirects(&opts) {
        Ok(files) => files,
        Err(e) => {
            psexec_rs::log_error!("[!] {}", e);
            return EXIT_ARGS;
        }
    };
    if let Some(f) = redirects.stdin {
        cmd.stdin(Stdio::from(f));
    }
    if let Some(f) = redirects.stdout {
        cmd.stdout(Stdio::from(f));
    }
    if let Some(f) = redirects.stderr {
        cmd.stderr(Stdio::from(f));
    }

    if opts.settings.dont_wait {
        return match cmd.spawn() {
            Ok(_child) => 0,
            Err(e) => {
                psexec_rs::log_error!("failed to start '{}': {}", opts.settings.app, e);
                psexec_rs::error::EXIT_LOCAL_SPAWN
            }
        };
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            psexec_rs::log_error!("failed to start '{}': {}", opts.settings.app, e);
            return psexec_rs::error::EXIT_LOCAL_SPAWN;
        }
    };
    let timeout_secs = opts.settings.timeout_secs;
    if timeout_secs > 0 {
        let ms = timeout_secs.saturating_mul(1000);
        let r = unsafe {
            windows_sys::Win32::System::Threading::WaitForSingleObject(
                child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE,
                ms,
            )
        };
        if r == windows_sys::Win32::Foundation::WAIT_TIMEOUT {
            kill_local_process_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
            psexec_rs::log_warn!(
                "[!] ローカル実行がタイムアウトしました（{} 秒）",
                timeout_secs
            );
            return psexec_rs::error::EXIT_TIMEOUT;
        }
    }
    match child.wait() {
        Ok(s) => s.code().unwrap_or(psexec_rs::error::EXIT_INTERNAL),
        Err(e) => {
            psexec_rs::log_error!("failed to wait for '{}': {}", opts.settings.app, e);
            psexec_rs::error::EXIT_INTERNAL
        }
    }
}

/// リモート実行。クライアント側フローへ委譲する。
fn run_remote(cli: CliArgs) -> i32 {
    let opts = to_run_options(cli);
    for w in &opts.warnings {
        psexec_rs::log_warn!("[!] {}", w);
    }
    psexec_rs::client::run(&opts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn parse_args(items: &[&str]) -> CliArgs {
        let args: Vec<String> = items.iter().map(|s| s.to_string()).collect();
        parse_command_line_args(&args).unwrap()
    }

    #[test]
    fn local_detached_returns_without_waiting() {
        let cli = parse_args(&["-d", "cmd", "/c", "ping -n 4 127.0.0.1 >nul"]);
        let start = Instant::now();
        let code = run_local(cli);
        assert_eq!(code, 0);
        assert!(
            start.elapsed() < Duration::from_millis(1500),
            "local -d waited: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn local_detached_applies_redirect() {
        let path = std::env::temp_dir().join(format!(
            "psexec_local_d_redirect_{}_{}.txt",
            std::process::id(),
            rand::random::<u64>()
        ));
        let _ = std::fs::remove_file(&path);
        let path_s = path.to_string_lossy().into_owned();
        let cli = parse_args(&["-d", "-stdout", &path_s, "cmd", "/c", "echo", "hi"]);
        let code = run_local(cli);
        assert_eq!(code, 0);
        let mut content = String::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(s) = std::fs::read_to_string(&path) {
                if s.contains("hi") {
                    content = s;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_file(&path);
        assert!(
            content.contains("hi"),
            "redirect output missing: {content:?}"
        );
    }

    #[test]
    fn local_ignored_flags_are_warned() {
        let cli = parse_args(&["-s", "-a", "1", "-t", "2", "cmd", "/c", "echo", "x"]);
        let opts = to_run_options(cli);
        assert!(opts.warnings.iter().any(|w| w.contains("-s")));
        assert!(opts.warnings.iter().any(|w| w.contains("-a")));
        // -t はローカルでも実装済みなので「無視」警告を出さない。
        assert!(!opts.warnings.iter().any(|w| w.contains("-t")));
    }

    #[test]
    fn local_timeout_returns_exit_timeout() {
        let cli = parse_args(&["-t", "1", "cmd", "/c", "ping", "-n", "6", "127.0.0.1"]);
        let start = Instant::now();
        let code = run_local(cli);
        assert_eq!(code, psexec_rs::error::EXIT_TIMEOUT);
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "local timeout waited too long: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn local_redirect_open_failure_keeps_existing_stdout() {
        let dir = std::env::temp_dir().join(format!(
            "psexec_local_redirect_preflight_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.txt");
        std::fs::write(&out, b"keep").unwrap();
        let bad = dir.join("missing_subdir").join("err.txt");
        let out_s = out.to_string_lossy().into_owned();
        let bad_s = bad.to_string_lossy().into_owned();
        let cli = parse_args(&[
            "-stdout", &out_s, "-stderr", &bad_s, "cmd", "/c", "echo", "hi",
        ]);
        let code = run_local(cli);
        let content = std::fs::read(&out).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(code, EXIT_ARGS);
        assert_eq!(content, b"keep", "既存の stdout ファイルが切り詰められた");
    }
}
