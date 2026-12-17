use std::env;
use std::process::{exit, Command};

use psexec_rs::cli::{parse_command_line_args, print_help, print_usage, to_run_options, CliArgs};
use psexec_rs::error::EXIT_ARGS;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();

    if args.first().map(|a| a.as_str()) == Some("-service") {
        exit(psexec_rs::agent::service_main());
    }

    // 予約語（PsExec パースの前に処理する）
    if args.first().map(|a| a.as_str()) == Some("cred") {
        exit(psexec_rs::cred::main(&args[1..]));
    }
    if args.first().map(|a| a.as_str()) == Some("mcp") {
        let code = psexec_rs::mcp::main(&args[1..]);
        psexec_rs::terminal::restore();
        exit(code);
    }

    if args.len() == 1 && args[0] == "--version" {
        psexec_rs::terminal::out_line(&format!(
            "{} {}",
            env!("CARGO_PKG_NAME"),
            env!("CARGO_PKG_VERSION")
        ));
        exit(0);
    }

    if args.len() == 1 && (args[0] == "/?" || args[0] == "--help" || args[0] == "-?") {
        print_help();
        exit(0);
    }

    if args.is_empty() {
        print_usage();
        exit(EXIT_ARGS);
    }

    let cli = match parse_command_line_args(&args) {
        Ok(c) => c,
        Err(e) => {
            psexec_rs::terminal::err_line(&format!("{}", e));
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
    let code = if remote { run_remote(cli) } else { run_local(cli) };
    exit_restored(code);
}

/// VT を元に戻してから終了する（`terminal::init` 後の終了経路）。
fn exit_restored(code: i32) -> ! {
    psexec_rs::terminal::restore();
    exit(code)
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

    match cmd.status() {
        Ok(s) => s.code().unwrap_or(psexec_rs::error::EXIT_INTERNAL),
        Err(e) => {
            psexec_rs::log_error!("failed to start '{}': {}", opts.settings.app, e);
            psexec_rs::error::EXIT_LOCAL_SPAWN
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
