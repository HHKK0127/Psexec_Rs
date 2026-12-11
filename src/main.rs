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
        exit(psexec_rs::mcp::main(&args[1..]));
    }

    if args.len() == 1 && args[0] == "--version" {
        println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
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
            eprintln!("{}", e);
            print_usage();
            exit(EXIT_ARGS);
        }
    };

    if cli.show_help {
        print_help();
        exit(0);
    }
    if cli.show_usage {
        print_usage();
        exit(EXIT_ARGS);
    }

    let remote = !cli.computer_list.is_empty();
    let code = if remote { run_remote(cli) } else { run_local(cli) };
    exit(code);
}

/// ローカル実行。コンピュータ名を省略した場合の既定。
fn run_local(cli: CliArgs) -> i32 {
    let opts = to_run_options(cli);
    for w in &opts.warnings {
        eprintln!("[!] {}", w);
    }

    let mut cmd = Command::new(&opts.settings.app);
    cmd.args(&opts.app_args);
    if !opts.settings.working_dir.is_empty() {
        cmd.current_dir(&opts.settings.working_dir);
    }

    match cmd.status() {
        Ok(s) => s.code().unwrap_or(psexec_rs::error::EXIT_INTERNAL),
        Err(e) => {
            eprintln!("failed to start '{}': {}", opts.settings.app, e);
            psexec_rs::error::EXIT_LOCAL_SPAWN
        }
    }
}

/// リモート実行。クライアント側フローへ委譲する。
fn run_remote(cli: CliArgs) -> i32 {
    let opts = to_run_options(cli);
    for w in &opts.warnings {
        eprintln!("[!] {}", w);
    }
    psexec_rs::client::run(&opts)
}
