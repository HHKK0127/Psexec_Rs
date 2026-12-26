//! Command-line interface for Psexec_rs
//! PsExec-compatible syntax parser (no clap).

use std::collections::HashMap;

use crate::encoding::EncMode;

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
    pub password: Option<zeroize::Zeroizing<String>>,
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

mod help;
mod options;
mod parse;

pub use help::{print_help, print_usage};
pub use options::{join_windows_args, quote_windows_arg, to_run_options, RunOptions};
pub use parse::parse_command_line_args;

#[cfg(test)]
mod tests;
