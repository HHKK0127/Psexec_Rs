use std::env;
use psexec_rs::cli::parse_command_line;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();

    // Service mode (must be handled before anything else)
    if args.len() == 2 && args[1] == "-service" {
        return run_service_mode();
    }

    // No arguments -> usage
    if args.len() == 1 {
        psexec_rs::cli::print_usage();
        return Ok(());
    }

    // PsExec-compatible syntax
    let cli = parse_command_line();

    if cli.show_usage || cli.show_help {
        psexec_rs::cli::print_usage();
        return Ok(());
    }

    if cli.computer_list.is_empty() {
        eprintln!("Error: No computers specified");
        psexec_rs::cli::print_usage();
        return Err("Missing computers".into());
    }

    if cli.app.is_empty() {
        eprintln!("Error: No command specified");
        psexec_rs::cli::print_usage();
        return Err("Missing command".into());
    }

    // TODO(M0-3): クライアントフローへ接続する
    println!("target : {}", cli.computer_list.join(","));
    println!("command: {} {}", cli.app, cli.app_args.join(" "));

    Ok(())
}

/// Service mode: Run as Windows service
fn run_service_mode() -> Result<(), Box<dyn std::error::Error>> {
    println!("Service mode not yet implemented");
    Ok(())
}
