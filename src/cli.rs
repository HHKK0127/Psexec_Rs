//! Command-line interface for Psexec_rs
//! PsExec-compatible syntax parser (no clap).

use std::collections::HashMap;

use crate::encoding::EncMode;
use crate::settings::Settings;

/// Parsed command line arguments (PsExec-compatible)
#[derive(Debug, Clone)]
pub struct CliArgs {
    // Target specification
    pub computer_list: Vec<String>,
    /// `\\*` が指定された（全ホスト列挙）。`@file` より優先する。
    pub star_hosts: bool,
    pub app: String,
    pub app_args: Vec<String>,

    // Authentication
    pub user: Option<String>,
    pub password: Option<String>,
    pub password_file: Option<String>, // -p@ <path>
    pub password_file_delete: bool,    // -p@d
    pub profile: Option<String>,       // --profile <name>（Credential Manager）
    pub use_ntlm: bool,
    pub use_kerberos: bool,

    // Process execution options
    pub use_system_account: bool, // -s
    pub interactive: bool,        // -i
    pub session_id: Option<i32>,  // -i <session>
    pub run_limited: bool,        // -l
    pub no_profile: bool,         // -noprofile

    // File copy options
    pub copy_files: bool,         // -c
    pub force_copy: bool,         // -f
    pub version_check_copy: bool, // -v
    pub copy_to: Option<String>,  // -csrc <path>

    // Working environment
    pub working_dir: Option<String>,          // -w
    pub environment: HashMap<String, String>, // -e

    // Process control
    pub dont_wait: bool,              // -d
    pub timeout_seconds: Option<u32>, // -n <seconds>
    pub terminate_after: Option<u32>, // -t <seconds>
    pub kill_if_hung: bool,           // -h

    // Process priority
    pub priority: ProcessPriority, // -low, -belownormal, etc.

    // Processor affinity
    pub processors: Option<Vec<u16>>, // -a <processors>

    // Console/display options
    pub console: bool, // -x
    pub elevate: bool, // -elevated

    // Output encoding (client-side)
    pub encoding: EncMode, // --encoding auto|utf8|cp932|raw
    pub hyperlink: crate::terminal::HyperlinkMode, // --hyperlink auto|always|never
    pub console_encoding: crate::terminal::ConsoleEncMode, // --console-encoding auto|utf8|cp932|raw
    pub log: crate::log::LogOptions, // --log-level / --log-file 等
    pub dry_run: bool,     // --dry-run
    pub parallel: u32,     // --parallel N

    // EULA acceptance
    pub accept_eula: bool, // -accepteula

    // Remote Psexec_rs options
    pub remote_paexec_path: Option<String>,   // -rpath
    pub service_name: Option<String>,         // -sname
    pub service_display_name: Option<String>, // -sdname

    // Input/output redirection
    pub redirect_stdin: Option<String>,  // -stdin
    pub redirect_stdout: Option<String>, // -stdout
    pub redirect_stderr: Option<String>, // -stderr

    // Background mode
    pub background: bool, // -background

    // Help
    pub show_help: bool,  // -?, /?, -h, --help
    pub show_usage: bool, // Legacy compatibility
}

/// Process priority levels
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProcessPriority {
    Realtime,    // -realtime
    High,        // -high
    AboveNormal, // -abovenormal
    #[default]
    Normal, // default
    BelowNormal, // -belownormal
    Idle,        // -low, -idle
}

impl CliArgs {
    /// Create empty CliArgs with defaults
    pub fn new() -> Self {
        Self {
            computer_list: Vec::new(),
            star_hosts: false,
            app: String::new(),
            app_args: Vec::new(),
            user: None,
            password: None,
            password_file: None,
            password_file_delete: false,
            profile: None,
            use_ntlm: false,
            use_kerberos: false,
            use_system_account: false,
            interactive: false,
            session_id: None,
            run_limited: false,
            no_profile: false,
            copy_files: false,
            force_copy: false,
            version_check_copy: false,
            copy_to: None,
            working_dir: None,
            environment: HashMap::new(),
            dont_wait: false,
            timeout_seconds: None,
            terminate_after: None,
            kill_if_hung: false,
            priority: ProcessPriority::Normal,
            processors: None,
            console: false,
            elevate: false,
            encoding: EncMode::Auto,
            hyperlink: crate::terminal::HyperlinkMode::Auto,
            console_encoding: crate::terminal::ConsoleEncMode::Auto,
            log: crate::log::LogOptions::default(),
            dry_run: false,
            parallel: 1,
            accept_eula: false,
            remote_paexec_path: None,
            service_name: None,
            service_display_name: None,
            redirect_stdin: None,
            redirect_stdout: None,
            redirect_stderr: None,
            background: false,
            show_help: false,
            show_usage: false,
        }
    }
}

impl Default for CliArgs {
    fn default() -> Self {
        Self::new()
    }
}

/// 次のトークンを値として消費するオプションか（サブコマンド検出にも使う）。
pub fn option_takes_value(opt: &str) -> bool {
    takes_value(opt)
}

/// Options whose next token is a value consumed during the pre-scan for a
/// trailing `\\host` (not an app argument or host).
fn takes_value(opt: &str) -> bool {
    matches!(
        opt,
        "-u" | "-p" | "-w" | "-c" | "-t" | "-n" | "-a" | "-r" | "-g"
            | "--log-file" | "--log-level" | "--log-max-bytes"
            | "-log-file" | "-log-level" | "-log-max-bytes"
            | "--eval" | "--console-encoding" | "--mcp-max-code"
            // Existing CLI aliases that also consume one value.
            | "-user" | "-pass" | "-password" | "-p@" | "-p@d"
            | "-workingdir" | "-workingdirectory" | "-copy" | "-csrc"
            | "-terminate" | "-timeout" | "-affinity" | "-processors"
            | "-sname" | "-servicename" | "-rpath" | "-remotepath" | "-sdname" | "-servicedisplayname"
            | "-env" | "-environment" | "-stdin" | "-stdout" | "-stderr"
            | "-profile" | "--profile" | "-encoding" | "--encoding" | "--hyperlink"
            | "-parallel" | "--parallel"
    )
}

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
                cli.password = Some(args[i].clone());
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

pub struct RunOptions {
    pub hosts: Vec<String>,
    pub app_args: Vec<String>,
    pub settings: Settings,
    pub user: Option<String>,
    pub password: Option<String>,
    pub profile: Option<String>,
    pub password_file: Option<String>,
    pub password_file_delete: bool,
    pub connect_timeout_secs: u32,
    /// `-n` が指定されたときだけ Some。TCP 445 の事前プローブに使う。
    pub probe_timeout: Option<u32>,
    pub copy_source: Option<String>,
    pub copy_force: bool,
    pub copy_version: bool,
    pub service_name_override: Option<String>,
    pub use_system_account: bool,
    /// 出力の文字コード変換モード（`--encoding`）。既定 `auto`。
    pub encoding: EncMode,
    /// `--dry-run`: 接続せず解決結果だけ出す。
    pub dry_run: bool,
    /// `--parallel N`: 同時実行するホスト数（1〜16）。
    pub parallel: u32,
    pub warnings: Vec<String>,
}

fn priority_class(p: &ProcessPriority) -> u32 {
    match p {
        ProcessPriority::Realtime => 0x100,
        ProcessPriority::High => 0x80,
        ProcessPriority::AboveNormal => 0x8000,
        ProcessPriority::Normal => 0x20,
        ProcessPriority::BelowNormal => 0x4000,
        ProcessPriority::Idle => 0x40,
    }
}

/// `-a` の指定を CPU 番号の一覧に展開する。1始まり。範囲 `a-b` とカンマ併用可。
/// 降順の範囲（`3-1`）は昇順に正規化する。0 は無効（1始まりのため）。
fn parse_processors(spec: &str) -> Result<Vec<u16>, String> {
    let mut out = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err("Invalid processor list".to_string());
        }
        let (lo, hi) = match part.split_once('-') {
            Some((a, b)) => {
                let a: u16 = a
                    .trim()
                    .parse()
                    .map_err(|_| format!("Invalid processor: {}", part))?;
                let b: u16 = b
                    .trim()
                    .parse()
                    .map_err(|_| format!("Invalid processor: {}", part))?;
                (a.min(b), a.max(b))
            }
            None => {
                let v: u16 = part
                    .parse()
                    .map_err(|_| format!("Invalid processor: {}", part))?;
                (v, v)
            }
        };
        for c in lo..=hi {
            if c == 0 {
                return Err("Processor numbers start at 1".to_string());
            }
            out.push(c);
        }
    }
    if out.is_empty() {
        return Err("Invalid processor list".to_string());
    }
    Ok(out)
}

/// このマシンの論理 CPU 数（`-a` の事前警告用）。
fn local_cpu_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

fn warn_unimplemented(w: &mut Vec<String>, flag: &str) {
    w.push(format!("{}: 未実装（無視されます）", flag));
}

pub fn to_run_options(cli: CliArgs) -> RunOptions {
    let mut w = Vec::new();

    if cli.use_kerberos {
        w.push(
            "-k / -kerberos: 未実装（無視されます）。現在のログオンセッションを使用します"
                .to_string(),
        );
    }
    if cli.use_ntlm {
        warn_unimplemented(&mut w, "-ntlm");
    }
    if !cli.environment.is_empty() {
        warn_unimplemented(&mut w, "-env");
    }
    if cli.redirect_stdin.is_some() {
        warn_unimplemented(&mut w, "-stdin");
    }
    if cli.redirect_stdout.is_some() {
        warn_unimplemented(&mut w, "-stdout");
    }
    if cli.redirect_stderr.is_some() {
        warn_unimplemented(&mut w, "-stderr");
    }
    if cli.kill_if_hung {
        warn_unimplemented(&mut w, "-killhung");
    }
    if cli.remote_paexec_path.is_some() {
        warn_unimplemented(&mut w, "-rpath");
    }
    if cli.service_display_name.is_some() {
        warn_unimplemented(&mut w, "-sdname");
    }

    // --parallel は 16 でクランプする。
    let mut parallel = cli.parallel;
    if parallel > 16 {
        w.push(format!(
            "--parallel: {} は上限の 16 にクランプします",
            parallel
        ));
        parallel = 16;
    }
    if cli.console && !cli.interactive {
        w.push(
            "-x: -i を併用しない場合、セッション 0 の Winlogon デスクトップに出るため画面には表示されません"
                .to_string(),
        );
    }

    let mut mask: usize = 0;
    if let Some(cpus) = &cli.processors {
        let local = local_cpu_count();
        let mut max_cpu: u16 = 0;
        for &c in cpus {
            if c > 64 {
                // 1 プロセスグループは 64 CPU まで。マスクに載せられないので無視する。
                w.push(format!("-a: プロセッサ {} を無視（1〜64 のみ対応）", c));
                continue;
            }
            mask |= 1usize << (c - 1);
            max_cpu = max_cpu.max(c);
        }
        // 異種構成（ターゲットの CPU 数がローカルより少ない等）を許すためエラーにはしない。
        if max_cpu as usize > local {
            w.push(format!(
                "-a: プロセッサ {} はこのマシンの CPU 数（{}）を超えています。警告のみで続行します",
                max_cpu, local
            ));
        }
    }

    let session_id = match (cli.interactive, cli.session_id) {
        (true, Some(n)) if n >= 0 => n as u32,
        (true, _) => u32::MAX, // コンソールセッション
        (false, _) => 0,
    };

    let copy_files = if cli.copy_files {
        vec![cli.app.clone()]
    } else {
        Vec::new()
    };

    let settings = Settings {
        app: cli.app.clone(),
        args: join_windows_args(&cli.app_args),
        working_dir: cli.working_dir.unwrap_or_default(),
        priority_class: priority_class(&cli.priority),
        affinity_mask: mask,
        session_id,
        interactive: cli.interactive,
        dont_wait: cli.dont_wait,
        detach: cli.dont_wait,
        timeout_secs: cli.terminate_after.unwrap_or(0),
        run_elevated: cli.elevate,
        run_limited: cli.run_limited,
        no_profile: cli.no_profile,
        run_as_system: cli.use_system_account,
        show_on_winlogon: cli.console,
        background: cli.background,
        copy_files,
    };

    RunOptions {
        hosts: cli.computer_list,
        app_args: cli.app_args.clone(),
        settings,
        user: cli.user,
        password: cli.password,
        profile: cli.profile,
        password_file: cli.password_file,
        password_file_delete: cli.password_file_delete,
        connect_timeout_secs: cli.timeout_seconds.unwrap_or(30),
        probe_timeout: cli.timeout_seconds,
        copy_source: cli.copy_to,
        copy_force: cli.force_copy,
        copy_version: cli.version_check_copy,
        service_name_override: cli.service_name,
        use_system_account: cli.use_system_account,
        encoding: cli.encoding,
        dry_run: cli.dry_run,
        parallel,
        warnings: w,
    }
}

/// Read computer list from file
fn read_computer_list(path: &str) -> Result<Vec<String>, String> {
    std::fs::read_to_string(path)
        .map_err(|e| format!("Cannot read computer list file: {}", e))?
        .lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| Ok(line.strip_prefix("\\\\").unwrap_or(&line).to_string()))
        .collect()
}

/// Quote one argument for a Windows command line (CommandLineToArgvW / MSVC
/// CRT rules). Arguments without spaces, tabs, or quotes are returned as-is.
pub fn quote_windows_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty() || arg.chars().any(|c| c == ' ' || c == '\t' || c == '"');
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                // Backslashes before a quote must be doubled, plus one escapes the quote.
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    // Backslashes before the closing quote must be doubled so the quote is not escaped.
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Join argv into a command-line tail. Each element is preserved as one argument.
pub fn join_windows_args(args: &[String]) -> String {
    args.iter()
        .map(|a| quote_windows_arg(a))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn print_usage() {
    tprintln!();
    tprintln!("Psexec_rs - Execute programs on remote systems");
    tprintln!("Usage: psexec_rs [\\\\computer[,computer2[,...]] | @file]");
    tprintln!("                [-u user [-p password] | -s] [-i [session]]");
    tprintln!("                [-c [-f | -v]] [-d] [-w directory] [-high | -low | etc.]");
    tprintln!("                [-a processors] [-n timeout] program [arguments]");
    tprintln!();
    tprintln!("Type: psexec_rs -? for detailed help");
    tprintln!();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelpSection {
    General,
    ProcessExecution,
    FileCopy,
    WorkingEnvironment,
    ProcessControl,
    Priority,
    ProcessorAffinity,
    Console,
    Service,
    IoRedirection,
    Other,
    Mcp,
}

const HELP_SECTIONS: &[(HelpSection, &str)] = &[
    (HelpSection::General, "Options:"),
    (HelpSection::ProcessExecution, "Process Execution:"),
    (HelpSection::FileCopy, "File Copy:"),
    (HelpSection::WorkingEnvironment, "Working Environment:"),
    (HelpSection::ProcessControl, "Process Control:"),
    (HelpSection::Priority, "Priority:"),
    (HelpSection::ProcessorAffinity, "Processor Affinity:"),
    (HelpSection::Console, "Console:"),
    (HelpSection::Service, "Service:"),
    (HelpSection::IoRedirection, "I/O Redirection:"),
    (HelpSection::Other, "Other:"),
    (HelpSection::Mcp, "MCP (psexec_rs mcp ...):"),
];

struct HelpOption {
    section: HelpSection,
    /// Usage shown in the left column of `--help` (aligned to 25 chars).
    usage: &'static str,
    /// Description printed in the right column. `\n` creates aligned continuation lines.
    description: &'static str,
    /// None = implemented. Some(flag) = unimplemented; `--help` appends (未実装)
    /// and the runtime must emit a warning containing `flag` + 未実装（無視されます）.
    unimplemented: Option<&'static str>,
    /// Representative argv (without the program name) used by unit tests to
    /// verify that every `--help` entry is accepted by the parser and classified.
    #[cfg_attr(not(test), allow(dead_code))]
    probe: &'static [&'static str],
}

const HELP_OPTIONS: &[HelpOption] = &[
    HelpOption { section: HelpSection::General, usage: "-? /? --help", description: "Show this help", unimplemented: None, probe: &["--help"] },
    HelpOption { section: HelpSection::General, usage: "-u user", description: "Username for authentication", unimplemented: None, probe: &["-u", "user", "cmd"] },
    HelpOption { section: HelpSection::General, usage: "-p password", description: "Password for authentication", unimplemented: None, probe: &["-p", "pw", "cmd"] },
    HelpOption { section: HelpSection::General, usage: "--profile name", description: "Password from Credential Manager (psexec_rs/<name>, requires -u)", unimplemented: None, probe: &["-u", "user", "--profile", "prof", "cmd"] },
    HelpOption { section: HelpSection::General, usage: "--encoding mode", description: "Child output decoding: auto|utf8|cp932|sjis|raw (default auto)\nNot local output encoding; see --console-encoding", unimplemented: None, probe: &["--encoding", "utf8", "cmd"] },
    HelpOption { section: HelpSection::General, usage: "--console-encoding mode", description: "psexec_rs local output encoding: auto|utf8|cp932|raw (default auto)\nNot child output decoding; see --encoding", unimplemented: None, probe: &["--console-encoding", "utf8", "cmd"] },
    HelpOption { section: HelpSection::General, usage: "--hyperlink mode", description: "OSC 8 links for http(s) URLs: auto|always|never (default auto)", unimplemented: None, probe: &["--hyperlink", "never", "cmd"] },
    HelpOption { section: HelpSection::General, usage: "--dry-run", description: "Resolve and print the plan without connecting", unimplemented: None, probe: &["--dry-run", "cmd"] },
    HelpOption { section: HelpSection::General, usage: "--parallel N", description: "Run up to N hosts concurrently (1..=16, default 1)", unimplemented: None, probe: &["--parallel", "2", "cmd"] },
    HelpOption { section: HelpSection::General, usage: "-ntlm", description: "Use NTLM authentication", unimplemented: Some("-ntlm"), probe: &["-ntlm", "cmd"] },
    HelpOption { section: HelpSection::General, usage: "-k / -kerberos", description: "Use Kerberos authentication", unimplemented: Some("-k / -kerberos"), probe: &["-k", "cmd"] },

    HelpOption { section: HelpSection::ProcessExecution, usage: "-s", description: "Run as SYSTEM account (with -i: SYSTEM in the target session)", unimplemented: None, probe: &["-s", "cmd"] },
    HelpOption { section: HelpSection::ProcessExecution, usage: "-i [session]", description: "Run interactively (optionally specify session ID)", unimplemented: None, probe: &["-i", "cmd"] },
    HelpOption { section: HelpSection::ProcessExecution, usage: "-l", description: "Run with limited privileges (low integrity)", unimplemented: None, probe: &["-l", "cmd"] },
    HelpOption { section: HelpSection::ProcessExecution, usage: "-e / -noprofile", description: "Do not load user profile", unimplemented: None, probe: &["-e", "cmd"] },

    HelpOption { section: HelpSection::FileCopy, usage: "-c [-f|-v]", description: "Copy program to remote and execute\n-f: Force copy (overwrite existing)\n-v: Copy only if newer or different version", unimplemented: None, probe: &["-c", "cmd"] },
    HelpOption { section: HelpSection::FileCopy, usage: "-csrc path", description: "Copy from this local path", unimplemented: None, probe: &["-csrc", "C:\\app.exe", "cmd"] },

    HelpOption { section: HelpSection::WorkingEnvironment, usage: "-w directory", description: "Set working directory", unimplemented: None, probe: &["-w", "C:\\Temp", "cmd"] },
    HelpOption { section: HelpSection::WorkingEnvironment, usage: "-env VAR=VALUE", description: "Set environment variable", unimplemented: Some("-env"), probe: &["-env", "A=B", "cmd"] },

    HelpOption { section: HelpSection::ProcessControl, usage: "-d", description: "Don't wait for process to terminate", unimplemented: None, probe: &["-d", "cmd"] },
    HelpOption { section: HelpSection::ProcessControl, usage: "-n seconds", description: "Timeout for connection (default: 30)", unimplemented: None, probe: &["-n", "5", "cmd"] },
    HelpOption { section: HelpSection::ProcessControl, usage: "-t seconds", description: "Terminate process after specified seconds", unimplemented: None, probe: &["-t", "5", "cmd"] },
    HelpOption { section: HelpSection::ProcessControl, usage: "-killhung", description: "Kill process if hung", unimplemented: Some("-killhung"), probe: &["-killhung", "cmd"] },

    HelpOption { section: HelpSection::Priority, usage: "-realtime", description: "Run with REALTIME priority", unimplemented: None, probe: &["-realtime", "cmd"] },
    HelpOption { section: HelpSection::Priority, usage: "-high", description: "Run with HIGH priority", unimplemented: None, probe: &["-high", "cmd"] },
    HelpOption { section: HelpSection::Priority, usage: "-abovenormal / -an", description: "Run with ABOVE_NORMAL priority", unimplemented: None, probe: &["-an", "cmd"] },
    HelpOption { section: HelpSection::Priority, usage: "-belownormal / -bn", description: "Run with BELOW_NORMAL priority", unimplemented: None, probe: &["-bn", "cmd"] },
    HelpOption { section: HelpSection::Priority, usage: "-low / -idle", description: "Run with IDLE priority", unimplemented: None, probe: &["-idle", "cmd"] },

    HelpOption { section: HelpSection::ProcessorAffinity, usage: "-a processors", description: "Run on specified processors, 1-based (e.g., 1,2 or 1-3)", unimplemented: None, probe: &["-a", "1", "cmd"] },

    HelpOption { section: HelpSection::Console, usage: "-x", description: "Show UI on the Winlogon desktop (requires -s)", unimplemented: None, probe: &["-s", "-x", "-i", "cmd"] },
    HelpOption { section: HelpSection::Console, usage: "-h / -elevated", description: "Run with the elevated (linked) token", unimplemented: None, probe: &["-h", "cmd"] },

    HelpOption { section: HelpSection::Service, usage: "-r name", description: "Use this service name (default psexec_rs_<hex>, alias -sname)", unimplemented: None, probe: &["-r", "svcname", "cmd"] },
    HelpOption { section: HelpSection::Service, usage: "-sdname name", description: "Use this service display name", unimplemented: Some("-sdname"), probe: &["-sdname", "My Svc", "cmd"] },
    HelpOption { section: HelpSection::Service, usage: "-rpath path", description: "Path to Psexec_rs on remote", unimplemented: Some("-rpath"), probe: &["-rpath", "C:\\x.exe", "cmd"] },

    HelpOption { section: HelpSection::IoRedirection, usage: "-stdin file", description: "Redirect stdin from file", unimplemented: Some("-stdin"), probe: &["-stdin", "C:\\in.txt", "cmd"] },
    HelpOption { section: HelpSection::IoRedirection, usage: "-stdout file", description: "Redirect stdout to file", unimplemented: Some("-stdout"), probe: &["-stdout", "C:\\out.txt", "cmd"] },
    HelpOption { section: HelpSection::IoRedirection, usage: "-stderr file", description: "Redirect stderr to file", unimplemented: Some("-stderr"), probe: &["-stderr", "C:\\err.txt", "cmd"] },

    HelpOption { section: HelpSection::Other, usage: "-accepteula / -nobanner", description: "Accept EULA / suppress banner (parsed and ignored)", unimplemented: None, probe: &["-nobanner", "cmd"] },
    HelpOption { section: HelpSection::Other, usage: "-background / -bg", description: "Background mode (CPU=Idle, memory=Low, I/O=VeryLow; -low differs only in memory/I/O)", unimplemented: None, probe: &["-background", "cmd"] },

    HelpOption { section: HelpSection::Mcp, usage: "mcp --encoding mode", description: "Default child output decoding for MCP: auto|utf8|cp932|sjis|raw (default auto)\nopts.encoding in JS overrides; not applied to psexec.hosts", unimplemented: None, probe: &["mcp", "--encoding", "cp932"] },
    HelpOption { section: HelpSection::Mcp, usage: "mcp --allow-host glob", description: "Allow hosts matching glob (repeatable; default allow all)", unimplemented: None, probe: &["mcp", "--allow-host", "*"] },
    HelpOption { section: HelpSection::Mcp, usage: "mcp --eval file|-", description: "Evaluate a script once and print the JSON result", unimplemented: None, probe: &["mcp", "--eval", "x.js"] },
];

fn format_help_option(opt: &HelpOption) -> Vec<String> {
    let mut out = Vec::new();
    let mut lines = opt.description.lines();
    let first = lines.next().unwrap_or("");
    let suffix = if opt.unimplemented.is_some() {
        " (未実装)"
    } else {
        ""
    };
    out.push(format!("  {:<25}{}{}", opt.usage, first, suffix));
    for line in lines {
        out.push(format!("  {:<25}{}", "", line));
    }
    out
}

fn format_help_options() -> Vec<String> {
    let mut out = Vec::new();
    for (idx, (section, title)) in HELP_SECTIONS.iter().enumerate() {
        if idx > 0 {
            out.push(String::new());
        }
        out.push((*title).to_string());
        for opt in HELP_OPTIONS.iter().filter(|o| o.section == *section) {
            out.extend(format_help_option(opt));
        }
    }
    out
}

pub fn print_help() {
    tprintln!("Psexec_rs - Execute processes remotely");
    tprintln!();
    tprintln!(
        "Usage: psexec_rs [\\\\computer[,computer[,...]] | @file] [options] program [arguments]"
    );
    tprintln!();
    for line in format_help_options() {
        tprintln!("{}", line);
    }
    tprintln!();
    tprintln!("Exit codes (tool errors are negative; child exit codes pass through):");
    tprintln!("  -1 internal   -2 args      -3 local spawn  -4 ADMIN$ copy  -5 timeout");
    tprintln!("  -6 service    -7 pipe      -8 app copy     -9 remote spawn -10 timeout exceeded");
    tprintln!("  -11 interrupted           -12 authentication failed");
    tprintln!();
    tprintln!("Examples:");
    tprintln!("  psexec_rs \\\\server cmd");
    tprintln!("  psexec_rs \\\\server1,server2 -u admin -p pass -s cmd");
    tprintln!("  psexec_rs \\\\server -i 1 -d notepad");
    tprintln!("  psexec_rs \\\\server -c -f app.exe arg1 arg2");
    tprintln!("  psexec_rs @computers.txt -u domain\\\\user -p pass -s powershell");
    tprintln!();
}

#[cfg(test)]
mod tests {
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
        assert_eq!(cli.password, Some("pass".to_string()));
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
        assert_eq!(cli.password.as_deref(), Some("p"));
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
        let path =
            std::env::temp_dir().join(format!("psexec_rs_cli_hosts_{}.txt", std::process::id()));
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

        for opt in HELP_OPTIONS {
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
}
