// SPDX-License-Identifier: MIT OR Apache-2.0
use super::options::{parse_processors, read_computer_list};
use super::{takes_value, CliArgs, ProcessPriority};
use crate::encoding::EncMode;

struct PreScan {
    args: Vec<String>,
    hosts: Option<Vec<String>>,
    /// Positions in `args` that were consumed as an option value (aligned
    /// with `args`). Such tokens must not be reclassified as `\\host`.
    protected: Vec<bool>,
}

/// Pre-scan for the first unconsumed token that starts with `\\` (PsExec
/// allows the host both before options and after the command). Only the
/// first one is extracted; subsequent `\\` tokens stay for the main loop.
fn prescan_tail_host(args: &[String]) -> PreScan {
    let mut consumed = vec![false; args.len()];
    let mut host_idx: Option<usize> = None;
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-i" {
            consumed[i] = true;
            // `-i` takes an optional numeric session id. Do not eat a
            // following `\\host` (or the command) when it is not numeric.
            if i + 1 < args.len() && args[i + 1].parse::<i32>().is_ok() {
                consumed[i + 1] = true;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if takes_value(a) {
            consumed[i] = true;
            if i + 1 < args.len() {
                consumed[i + 1] = true;
            }
            i += 2;
            continue;
        }
        if a.starts_with("\\\\") && a != "\\\\" && a != "\\\\*" {
            host_idx = Some(i);
            break;
        }
        i += 1;
    }

    if let Some(idx) = host_idx {
        let hosts: Vec<String> = args[idx][2..].split(',').map(|s| s.to_string()).collect();
        let mut out = Vec::with_capacity(args.len() - 1);
        let mut prot = Vec::with_capacity(args.len() - 1);
        for (j, a) in args.iter().enumerate() {
            if j == idx {
                continue;
            }
            out.push(a.clone());
            prot.push(consumed[j]);
        }
        PreScan {
            args: out,
            hosts: Some(hosts),
            protected: prot,
        }
    } else {
        PreScan {
            args: args.to_vec(),
            hosts: None,
            protected: consumed,
        }
    }
}

/// Parse command line arguments with error handling
pub fn parse_command_line_args(args: &[String]) -> Result<CliArgs, String> {
    let pre = prescan_tail_host(args);
    let args_owned = pre.args;
    let args: &[String] = &args_owned;
    let protected = pre.protected;
    let mut cli = CliArgs::new();
    if let Some(hosts) = pre.hosts {
        cli.computer_list = hosts;
    }
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];

        // アプリ確定後はすべてアプリの引数として扱う（PsExec 互換）。
        // 例: `cmd /c ping -n 10 host` の `-n 10` をオプションとして食わない。
        if !cli.app.is_empty() {
            cli.app_args.push(arg.clone());
            i += 1;
            continue;
        }

        match arg.as_str() {
            // Help options（-h は昇格に転用。help は -? / /? / --help）
            "-?" | "/?" | "--help" => {
                cli.show_help = true;
                return Ok(cli);
            }

            // Service mode (legacy)
            "-service" => {
                cli.app = "-service".to_string();
                return Ok(cli);
            }

            // Computer list (\\computer or bare hostname as first positional).
            // A tail host is extracted by prescan_tail_host; this arm keeps
            // handling later `\\` tokens (second and subsequent hosts) and
            // `\\*`. A token that is an option value is never a host.
            arg if arg.starts_with("\\\\") && !protected.get(i).copied().unwrap_or(false) => {
                let computers: Vec<String> = arg[2..].split(',').map(|s| s.to_string()).collect();
                if computers.len() == 1 && computers[0] == "*" {
                    if !cli.computer_list.is_empty() {
                        teprintln!("[!] \\\\* が優先されます（他のホスト指定は無視）");
                    }
                    cli.star_hosts = true;
                    cli.computer_list = computers;
                } else if cli.computer_list.is_empty() {
                    cli.computer_list = computers;
                } else {
                    cli.computer_list.extend(computers);
                }
            }

            // File with computer list
            "-c" if i + 1 < args.len() && args[i + 1].starts_with('@') => {
                cli.copy_files = true;
                i += 1;
                let file_path = &args[i][1..];
                cli.computer_list = read_computer_list(file_path)?;
            }

            // Authentication
            "--profile" | "-profile" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                cli.profile = Some(args[i].clone());
            }

            "--dry-run" | "-dry-run" | "-whatif" => {
                cli.dry_run = true;
            }

            "--log-level" | "-log-level" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                cli.log.level = Some(crate::log::Level::parse(&args[i]).ok_or_else(|| {
                    format!(
                        "--log-level: unknown value '{}' (error|warn|info|debug|trace)",
                        args[i]
                    )
                })?);
            }
            "--debug" | "-debug" => {
                cli.log.level = Some(crate::log::Level::Debug);
            }
            "--log-file" | "-log-file" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                cli.log.file = Some(args[i].clone());
            }
            "--log-append" | "-log-append" => {
                cli.log.append = true;
            }
            "--log-max-bytes" | "-log-max-bytes" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                cli.log.max_bytes = Some(
                    args[i]
                        .parse::<usize>()
                        .map_err(|_| format!("--log-max-bytes: invalid number: {}", args[i]))?,
                );
            }
            arg if arg.starts_with("--log-level=") && cli.app.is_empty() => {
                let v = &arg["--log-level=".len()..];
                cli.log.level = Some(crate::log::Level::parse(v).ok_or_else(|| {
                    format!(
                        "--log-level: unknown value '{}' (error|warn|info|debug|trace)",
                        v
                    )
                })?);
            }
            arg if arg.starts_with("--log-file=") && cli.app.is_empty() => {
                cli.log.file = Some(arg["--log-file=".len()..].to_string());
            }
            arg if arg.starts_with("--log-max-bytes=") && cli.app.is_empty() => {
                let v = &arg["--log-max-bytes=".len()..];
                cli.log.max_bytes = Some(
                    v.parse::<usize>()
                        .map_err(|_| format!("--log-max-bytes: invalid number: {}", v))?,
                );
            }

            "--parallel" | "-parallel" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                match args[i].parse::<u32>() {
                    Ok(n) if n >= 1 => cli.parallel = n,
                    _ => return Err(format!("--parallel: invalid value '{}' (1..=16)", args[i])),
                }
            }

            "--encoding" | "-encoding" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                match EncMode::parse(&args[i]) {
                    Some(m) => cli.encoding = m,
                    None => {
                        return Err(format!(
                            "--encoding: unknown value '{}' (auto|utf8|cp932|sjis|raw)",
                            args[i]
                        ))
                    }
                }
            }

            "--hyperlink" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                match crate::terminal::HyperlinkMode::parse(&args[i]) {
                    Some(m) => cli.hyperlink = m,
                    None => {
                        return Err(format!(
                            "--hyperlink: unknown value '{}' (auto|always|never)",
                            args[i]
                        ))
                    }
                }
            }

            "--console-encoding" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                match crate::terminal::ConsoleEncMode::parse(&args[i]) {
                    Some(m) => cli.console_encoding = m,
                    None => {
                        return Err(format!(
                            "--console-encoding: unknown value '{}' (auto|utf8|cp932|raw)",
                            args[i]
                        ))
                    }
                }
            }

            "-u" | "-user" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                cli.user = Some(args[i].clone());
            }

            "-p" | "-pass" | "-password" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                cli.password = Some(zeroize::Zeroizing::new(args[i].clone()));
            }

            "-p@" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a path", arg));
                }
                i += 1;
                cli.password_file = Some(args[i].clone());
            }

            "-p@d" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a path", arg));
                }
                i += 1;
                cli.password_file_delete = true;
                cli.password_file = Some(args[i].clone());
            }

            "-ntlm" => {
                cli.use_ntlm = true;
            }

            "-k" | "-kerberos" => {
                cli.use_kerberos = true;
            }

            // System account
            "-s" | "-system" => {
                cli.use_system_account = true;
            }

            // Interactive mode
            "-i" => {
                cli.interactive = true;
                if i + 1 < args.len() {
                    if let Ok(session) = args[i + 1].parse::<i32>() {
                        cli.session_id = Some(session);
                        i += 1;
                    }
                }
            }

            // Run limited (low integrity)
            "-l" | "-limited" => {
                cli.run_limited = true;
            }

            // No profile loading（PsExec の -e はプロファイル非ロード）
            "-e" | "-noprofile" | "-np" => {
                cli.no_profile = true;
            }

            // File copy options
            "-c" | "-copy" => {
                cli.copy_files = true;

                if i + 1 < args.len() {
                    match args[i + 1].as_str() {
                        "-f" | "-force" => {
                            cli.force_copy = true;
                            i += 1;
                        }
                        "-v" | "-verify" => {
                            cli.version_check_copy = true;
                            i += 1;
                        }
                        _ => {}
                    }
                }
            }

            "-csrc" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a path", arg));
                }
                i += 1;
                cli.copy_to = Some(args[i].clone());
            }

            // Working directory
            "-w" | "-workingdir" | "-workingdirectory" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a path", arg));
                }
                i += 1;
                cli.working_dir = Some(args[i].clone());
            }

            // Environment variables
            "-env" | "-environment" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a value", arg));
                }
                i += 1;
                let env_str = &args[i];
                if let Some(eq_pos) = env_str.find('=') {
                    let key = env_str[..eq_pos].to_string();
                    if key.is_empty() {
                        return Err(format!("Environment variable name is empty: {}", env_str));
                    }
                    let value = env_str[eq_pos + 1..].to_string();
                    cli.environment.insert(key, value);
                } else {
                    return Err(format!(
                        "Environment variable must be VAR=VALUE: {}",
                        env_str
                    ));
                }
            }

            // Don't wait
            "-d" | "-nowait" | "-dontwait" => {
                cli.dont_wait = true;
            }

            // Timeout
            "-n" | "-timeout" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires seconds", arg));
                }
                i += 1;
                let secs: u32 = args[i].parse().map_err(|_| "Invalid timeout")?;
                if secs == 0 {
                    return Err("-n requires a positive value".to_string());
                }
                cli.timeout_seconds = Some(secs);
            }

            // Terminate after
            "-t" | "-terminate" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires seconds", arg));
                }
                i += 1;
                cli.terminate_after = Some(args[i].parse().map_err(|_| "Invalid terminate")?);
            }

            // Kill if hung
            "-killhung" => {
                cli.kill_if_hung = true;
            }

            // Priority options
            "-realtime" => {
                cli.priority = ProcessPriority::Realtime;
            }
            "-high" => {
                cli.priority = ProcessPriority::High;
            }
            "-abovenormal" | "-an" => {
                cli.priority = ProcessPriority::AboveNormal;
            }
            "-belownormal" | "-bn" => {
                cli.priority = ProcessPriority::BelowNormal;
            }
            "-low" | "-idle" => {
                cli.priority = ProcessPriority::Idle;
            }

            // Processor affinity
            "-a" | "-affinity" | "-processors" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires list", arg));
                }
                i += 1;
                cli.processors = Some(parse_processors(&args[i])?);
            }

            // Console options
            "-x" | "-console" => {
                cli.console = true;
            }
            "-h" | "-elevated" | "-elevate" => {
                cli.elevate = true;
            }

            // EULA / banner suppression (no-op, PsExec compatible)
            "-accepteula" | "-nobanner" => {
                cli.accept_eula = true;
            }

            // Remote Psexec_rs
            "-rpath" | "-remotepath" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a path", arg));
                }
                i += 1;
                cli.remote_paexec_path = Some(args[i].clone());
            }
            "-r" | "-sname" | "-servicename" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a name", arg));
                }
                i += 1;
                let name = &args[i];
                if name.is_empty() || name.len() > 256 || name.contains('\\') || name.contains('/')
                {
                    return Err(format!(
                        "-r: 無効なサービス名 '{}'（空・256 文字超・\\ または / を含む）",
                        name
                    ));
                }
                cli.service_name = Some(name.clone());
            }
            "-sdname" | "-servicedisplayname" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a name", arg));
                }
                i += 1;
                cli.service_display_name = Some(args[i].clone());
            }

            // I/O Redirection
            "-stdin" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a file", arg));
                }
                i += 1;
                cli.redirect_stdin = Some(args[i].clone());
            }
            "-stdout" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a file", arg));
                }
                i += 1;
                cli.redirect_stdout = Some(args[i].clone());
            }
            "-stderr" => {
                if i + 1 >= args.len() {
                    return Err(format!("{} requires a file", arg));
                }
                i += 1;
                cli.redirect_stderr = Some(args[i].clone());
            }

            // Background
            "-background" | "-bg" => {
                cli.background = true;
            }

            // Unknown option before app is set: do not fall through to the app name.
            arg if arg.starts_with('-') || arg.starts_with('/') => {
                return Err(format!("unknown option: {}", arg));
            }

            // Application and arguments
            _ => {
                if arg.starts_with('@')
                    && cli.app.is_empty()
                    && (cli.computer_list.is_empty() || cli.star_hosts)
                {
                    if cli.star_hosts {
                        teprintln!("[!] \\\\* が優先されます（@file は無視）");
                    } else {
                        cli.computer_list = read_computer_list(&arg[1..])?;
                    }
                } else if cli.app.is_empty() {
                    cli.app = arg.clone();
                } else {
                    cli.app_args.push(arg.clone());
                }
            }
        }

        i += 1;
    }

    if cli.star_hosts {
        if cli.computer_list.len() != 1 || cli.computer_list[0] != "*" {
            teprintln!("[!] \\\\* が優先されます（他のホスト指定は無視）");
        }
        cli.computer_list = vec!["*".to_string()];
    }

    // Validate host name characters (after comma splitting / leading \\ removal).
    for h in &cli.computer_list {
        if h != "*" && !crate::share::valid_host_name(h) {
            return Err(format!(
                "invalid host '{}': allowed characters are ASCII alphanumerics, '-', '.', '_', ':'",
                h
            ));
        }
    }

    // Validate required arguments
    if cli.app.is_empty() && !cli.show_help {
        return Err("No command specified".to_string());
    }

    // -x は SYSTEM 前提で Winlogon デスクトップに出す。-s は自動付与しない。
    if cli.console && !cli.use_system_account {
        return Err("-x requires -s".to_string());
    }

    // --profile は -u と併用必須（Credential Manager のパスワードを誰に使うか決める）
    if cli.profile.is_some() && cli.user.is_none() {
        return Err("--profile requires -u".to_string());
    }

    // -background は優先度指定と併用できない（PROCESS_MODE_BACKGROUND が優先度を兼ねる）。
    if cli.background && cli.priority != ProcessPriority::Normal {
        return Err("-background は優先度指定（-low / -high など）と併用できません".to_string());
    }

    Ok(cli)
}
