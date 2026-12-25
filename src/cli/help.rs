// SPDX-License-Identifier: MIT OR Apache-2.0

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
pub(super) enum HelpSection {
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

pub(super) struct HelpOption {
    pub(super) section: HelpSection,
    /// Usage shown in the left column of `--help` (aligned to 25 chars).
    pub(super) usage: &'static str,
    /// Description printed in the right column. `\n` creates aligned continuation lines.
    pub(super) description: &'static str,
    /// None = implemented. Some(flag) = unimplemented; `--help` appends (未実装)
    /// and the runtime must emit a warning containing `flag` + 未実装（無視されます）.
    pub(super) unimplemented: Option<&'static str>,
    /// Representative argv (without the program name) used by unit tests to
    /// verify that every `--help` entry is accepted by the parser and classified.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) probe: &'static [&'static str],
}

pub(super) const HELP_OPTIONS: &[HelpOption] = &[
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
    HelpOption { section: HelpSection::WorkingEnvironment, usage: "-env VAR=VALUE", description: "Set environment variable", unimplemented: None, probe: &["-env", "A=B", "cmd"] },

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

    HelpOption { section: HelpSection::IoRedirection, usage: "-stdin file", description: "Redirect stdin from file", unimplemented: None, probe: &["-stdin", "C:\\in.txt", "cmd"] },
    HelpOption { section: HelpSection::IoRedirection, usage: "-stdout file", description: "Redirect stdout to file", unimplemented: None, probe: &["-stdout", "C:\\out.txt", "cmd"] },
    HelpOption { section: HelpSection::IoRedirection, usage: "-stderr file", description: "Redirect stderr to file", unimplemented: None, probe: &["-stderr", "C:\\err.txt", "cmd"] },

    HelpOption { section: HelpSection::Other, usage: "-accepteula / -nobanner", description: "Accept EULA / suppress banner (parsed and ignored)", unimplemented: None, probe: &["-nobanner", "cmd"] },
    HelpOption { section: HelpSection::Other, usage: "-background / -bg", description: "Background mode (CPU=Idle, memory=Low, I/O=VeryLow; -low differs only in memory/I/O)", unimplemented: None, probe: &["-background", "cmd"] },
];

#[cfg(feature = "mcp")]
pub(super) const MCP_HELP_OPTIONS: &[HelpOption] = &[
    HelpOption { section: HelpSection::Mcp, usage: "mcp --encoding mode", description: "Default child output decoding for MCP: auto|utf8|cp932|sjis|raw (default auto)\nopts.encoding in JS overrides; not applied to psexec.hosts", unimplemented: None, probe: &["mcp", "--encoding", "cp932"] },
    HelpOption { section: HelpSection::Mcp, usage: "mcp --allow-host glob", description: "Allow hosts matching glob (repeatable; default allow all)", unimplemented: None, probe: &["mcp", "--allow-host", "*"] },
    HelpOption { section: HelpSection::Mcp, usage: "mcp --eval file|-", description: "Evaluate a script once and print the JSON result", unimplemented: None, probe: &["mcp", "--eval", "x.js"] },
];

#[cfg(not(feature = "mcp"))]
pub(super) const MCP_HELP_OPTIONS: &[HelpOption] = &[];

pub(super) fn format_help_option(opt: &HelpOption) -> Vec<String> {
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

pub(super) fn format_help_options() -> Vec<String> {
    let mut out = Vec::new();
    let mut emitted = false;
    for (section, title) in HELP_SECTIONS.iter() {
        let opts: Vec<&HelpOption> = HELP_OPTIONS
            .iter()
            .chain(MCP_HELP_OPTIONS.iter())
            .filter(|o| o.section == *section)
            .collect();
        if opts.is_empty() {
            continue;
        }
        if emitted {
            out.push(String::new());
        }
        emitted = true;
        out.push((*title).to_string());
        for opt in opts {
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
