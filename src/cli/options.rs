// SPDX-License-Identifier: MIT OR Apache-2.0
use super::{CliArgs, ProcessPriority};
use crate::encoding::EncMode;
use crate::settings::Settings;

pub struct RunOptions {
    pub hosts: Vec<String>,
    pub app_args: Vec<String>,
    pub settings: Settings,
    pub user: Option<String>,
    pub password: Option<zeroize::Zeroizing<String>>,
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
    /// `-stdin <file>`: 子の標準入力へ送るローカルファイル。
    pub redirect_stdin: Option<String>,
    /// `-stdout <file>`: 子の標準出力を書くローカルファイル。
    pub redirect_stdout: Option<String>,
    /// `-stderr <file>`: 子の標準エラーを書くローカルファイル。
    pub redirect_stderr: Option<String>,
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
pub(super) fn parse_processors(spec: &str) -> Result<Vec<u16>, String> {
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
    let remote_target = !cli.computer_list.is_empty() || cli.star_hosts;

    if cli.use_kerberos {
        w.push(
            "-k / -kerberos: 未実装（無視されます）。現在のログオンセッションを使用します"
                .to_string(),
        );
    }
    if cli.use_ntlm {
        warn_unimplemented(&mut w, "-ntlm");
    }
    if remote_target
        && cli.dont_wait
        && (cli.redirect_stdin.is_some()
            || cli.redirect_stdout.is_some()
            || cli.redirect_stderr.is_some())
    {
        w.push("-d: リモートの切り離し実行では -stdin/-stdout/-stderr は無視されます".to_string());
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
    if !remote_target {
        // ローカル実行 (run_local) が実際には適用しないオプションを黙って無視しない。
        if cli.use_system_account {
            w.push(
                "-s / -system: ローカル実行では無視されます（現在のユーザーで実行します）".into(),
            );
        }
        if cli.interactive {
            w.push("-i: ローカル実行では無視されます".into());
        }
        if cli.console {
            w.push("-x: ローカル実行では無視されます".into());
        }
        if cli.run_limited {
            w.push("-l: ローカル実行では無視されます".into());
        }
        if cli.elevate {
            w.push("-h / -elevated: ローカル実行では無視されます".into());
        }
        if cli.background {
            w.push("-background: ローカル実行では無視されます".into());
        }
        if cli.priority != ProcessPriority::Normal {
            w.push("優先度指定: ローカル実行では無視されます".into());
        }
        if cli.processors.is_some() {
            w.push("-a: ローカル実行では無視されます".into());
        }
        if cli.copy_files || cli.copy_to.is_some() {
            w.push("-c: ローカル実行ではコピーを行いません（無視されます）".into());
        }
        if cli.user.is_some()
            || cli.password.is_some()
            || cli.password_file.is_some()
            || cli.profile.is_some()
        {
            w.push("-u / -p / -p@ / --profile: ローカル実行では認証情報を使用しません".into());
        }
        if cli.service_name.is_some() {
            w.push("-r: ローカル実行では無視されます".into());
        }
        if cli.timeout_seconds.is_some() {
            w.push("-n: ローカル実行では無視されます".into());
        }
        if cli.no_profile {
            w.push("-e: ローカル実行では無視されます".into());
        }
        if cli.dont_wait && cli.terminate_after.is_some() {
            w.push("-d: ローカル切り離し実行では -t を無視します".into());
        }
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
    // `Settings` 側へ渡す。順序を安定させて再現しやすくする。
    let mut environment: Vec<(String, String)> = cli.environment.into_iter().collect();
    environment.sort_by(|a, b| {
        a.0.to_uppercase()
            .cmp(&b.0.to_uppercase())
            .then_with(|| a.0.cmp(&b.0))
    });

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
        environment,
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
        redirect_stdin: cli.redirect_stdin,
        redirect_stdout: cli.redirect_stdout,
        redirect_stderr: cli.redirect_stderr,
        dry_run: cli.dry_run,
        parallel,
        warnings: w,
    }
}

/// Read computer list from file
pub(super) fn read_computer_list(path: &str) -> Result<Vec<String>, String> {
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
