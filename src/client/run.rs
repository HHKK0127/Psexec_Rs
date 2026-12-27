// SPDX-License-Identifier: MIT OR Apache-2.0
use std::path::Path;
use std::sync::atomic::Ordering;

use zeroize::Zeroizing;

use crate::cli::RunOptions;
use crate::consts::SERVICE_PREFIX;
use crate::error::{PsexecRsError, Result};
use crate::win;

use super::enumerate::enumerate_hosts;
use super::relay::{install_ctrl_handler, log_error_hint};
use super::run_host::run_host;
use super::{fnv8, rand_suffix, Capture, INTERRUPTED};

/// パスワードを1回だけ解決する（`--profile` > `-p` > `-p@` > 環境変数 > プロンプト）。
/// 返り値は `Zeroizing` で、drop 時にゼロ化される。
fn resolve_password(opts: &RunOptions, allow_prompt: bool) -> Result<Option<Zeroizing<String>>> {
    // --profile が最優先（Credential Manager から読む）
    if let Some(profile) = &opts.profile {
        return match crate::cred::read(profile) {
            Some(p) => Ok(Some(p)),
            None => Err(PsexecRsError::Auth(format!(
                "--profile {}: Credential Manager に見つかりません",
                profile
            ))),
        };
    }
    if let Some(p) = &opts.password {
        return Ok(Some(p.clone()));
    }
    if let Some(path) = &opts.password_file {
        let text = Zeroizing::new(
            std::fs::read_to_string(path)
                .map_err(|e| PsexecRsError::Args(format!("-p@ {}: {}", path, e)))?,
        );
        let first = Zeroizing::new(
            text.lines()
                .next()
                .unwrap_or("")
                .trim_end_matches(['\r', '\n'])
                .to_string(),
        );
        if opts.password_file_delete {
            let _ = std::fs::remove_file(path);
        }
        if !first.is_empty() {
            return Ok(Some(first));
        }
    }
    if let Ok(v) = std::env::var(crate::consts::PSEXEC_RS_PASSWORD) {
        if !v.is_empty() {
            return Ok(Some(Zeroizing::new(v)));
        }
    }
    if opts.user.is_some() {
        if !allow_prompt {
            return Err(PsexecRsError::Args(
                "password required: pass `password` or `profile`".into(),
            ));
        }
        return Ok(Some(Zeroizing::new(prompt_password()?)));
    }
    Ok(None)
}

pub(crate) fn prompt_password() -> Result<String> {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
    };
    let h = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut mode = 0u32;
    let is_console = !h.is_null() && unsafe { GetConsoleMode(h, &mut mode) } != 0;

    teprint!("Password: ");
    if is_console {
        unsafe {
            SetConsoleMode(h, mode & !ENABLE_ECHO_INPUT);
        }
    }

    let mut line = String::new();
    let r = std::io::stdin().read_line(&mut line);

    if is_console {
        unsafe {
            SetConsoleMode(h, mode);
        }
        teprintln!();
    }
    r.map_err(|e| PsexecRsError::Args(format!("password input: {}", e)))?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

fn has_redirect(opts: &RunOptions) -> bool {
    opts.redirect_stdin.is_some()
        || opts.redirect_stdout.is_some()
        || opts.redirect_stderr.is_some()
}

/// 複数ホスト実行と入出力リダイレクトの併用を拒否する。問題なければ None。
fn redirect_hosts_error(opts: &RunOptions, hosts: &[String]) -> Option<i32> {
    if has_redirect(opts) && hosts.len() > 1 {
        crate::log_error!(
            "[!] -stdin/-stdout/-stderr は単一ホストでのみ使用できます（対象 {} 台）",
            hosts.len()
        );
        Some(crate::error::EXIT_ARGS)
    } else {
        None
    }
}

/// Ctrl-C 中断が立っていれば、ホストを実行していなくても -11 を優先する。
fn effective_exit_code(code: i32, interrupted: bool) -> i32 {
    if interrupted {
        crate::error::EXIT_INTERRUPTED
    } else {
        code
    }
}

fn interrupted_code(code: i32) -> i32 {
    effective_exit_code(code, INTERRUPTED.load(Ordering::Relaxed))
}

pub fn run(opts: &RunOptions) -> i32 {
    if opts.dry_run {
        return dry_run(opts);
    }
    if !win::is_admin() {
        crate::log_error!("[!] {}", crate::error::ELEVATION_MSG);
        return crate::error::EXIT_NOT_ELEVATED;
    }

    // Ctrl-C ハンドラはここで 1 回だけ登録する（ホストごとに登録しない）。
    // 送信先の制御パイプは各中継が `CTRL_HANDLE` を更新し、並列でも `INTERRUPTED`
    // 経由で全ホストに効く。
    install_ctrl_handler();

    // ホストごとにプロンプトが出ないよう、ここで1回だけ解決する。
    let password = match resolve_password(opts, true) {
        Ok(p) => p,
        Err(e) => {
            crate::log_error!("[!] {}", e);
            return e.code();
        }
    };

    let local_exe = match win::module_path() {
        Ok(p) => p,
        Err(e) => {
            crate::log_error!("[!] {}", e);
            return e.code();
        }
    };

    let from_star = opts.hosts.iter().any(|h| h.trim_start_matches('\\') == "*");
    let hosts: Vec<String> = if from_star {
        match enumerate_hosts() {
            Ok(list) => {
                crate::log_info!("[*] {} 台: {}", list.len(), list.join(" "));
                if list.len() > 300 {
                    crate::log_warn!(
                        "[!] 300 台を超えています。到達不能ホストが多い可能性が高いため -n の指定が必須です"
                    );
                } else if list.len() > 50 {
                    crate::log_warn!(
                        "[!] 台数が多いため -n の指定を推奨します（1 台あたり最大 50 秒かかる場合があります）"
                    );
                }
                if opts.probe_timeout.is_none() {
                    crate::log_warn!(
                        "[!] -n 未指定: 到達不能ホストで待たされるため -n の指定を推奨します"
                    );
                }
                list
            }
            Err(e) => {
                crate::log_error!("[!] {}", e);
                return e.code();
            }
        }
    } else {
        opts.hosts.clone()
    };

    if let Some(code) = redirect_hosts_error(opts, &hosts) {
        return code;
    }

    // `-c` のローカル SHA-256 は全ホストで同じなので1回だけ計算して使い回す。
    let copy_hash: Option<[u8; 32]> = if opts.settings.copy_files.is_empty() {
        None
    } else {
        let src = opts
            .copy_source
            .clone()
            .unwrap_or_else(|| opts.settings.app.clone());
        std::path::Path::new(&src)
            .canonicalize()
            .ok()
            .and_then(|p| crate::share::sha256_file(&p).ok())
    };

    let mut code = 0;
    // `\\*` は台数が多いので既定で並列にする（`--parallel` 明示時はそれを尊重）。
    // 直列だと 659 台で 1 時間以上かかり、打ち切り時の部分結果も価値が薄い。
    let mut parallel = opts.parallel;
    if from_star && parallel <= 1 {
        parallel = 16;
        crate::log_info!("[i] \\\\* は既定で 16 並列で実行します（--parallel で変更できます）");
    }
    if parallel > 1 && hosts.len() > 1 {
        code = run_parallel(
            opts,
            &hosts,
            &local_exe,
            password.as_ref().map(|z| z.as_str()),
            copy_hash,
            parallel,
        );
    } else {
        for host in &hosts {
            if INTERRUPTED.load(Ordering::Relaxed) {
                crate::log_warn!("[!] Ctrl-C: 残りのホストをスキップします");
                break;
            }
            let host = host.trim_start_matches('\\');
            tprintln!("=== {} ===", host);
            match run_host(
                opts,
                host,
                &local_exe,
                password.as_ref().map(|z| z.as_str()),
                copy_hash,
                false,
                false,
                true,
                true,
                None,
            ) {
                Ok(o) => {
                    crate::log_info!(
                        "[i] run end host={} exit={} mapped={} clamped=0 ms={}",
                        host,
                        o.code,
                        o.code,
                        o.elapsed_ms
                    );
                    if o.code != 0 {
                        code = o.code;
                    }
                }
                Err(e) => {
                    crate::log_error!("[!] {}: {}", host, e);
                    log_error_hint(host, &e);
                    code = e.code();
                }
            }
        }
    }
    code = interrupted_code(code);
    if code != 0 {
        crate::log_error!("[!] exit_code={}", code);
    }
    code
}

/// Code Mode（`execute` の `psexec.run`）用: 1 ホストを実行し、出力を捕捉して返す。
///
/// `run()` と違い子プロセスを起動せず `run_host` を直接呼ぶ（二重プロセスを作らない）。
/// 出力は `Capture`（MCP の stdout を汚さない）。パスワードは**プロンプトしない**。
#[cfg_attr(not(feature = "mcp"), allow(dead_code))]
pub(crate) struct HostRun {
    pub exit_code: i32,
    /// デコード後の出力（`--encoding raw` のときは元のバイト列）。
    /// `psexec.run` 側で `encoding` に応じて文字列か base64 に変換する。
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub duration_ms: u128,
    /// 子起動までの setup（接続・コピー・サービス作成・sweep 待ち）の所要ミリ秒。
    pub setup_ms: u64,
    /// 締切の残時間で `-t` をクランプしたか。
    pub timeout_clamped: bool,
    /// 実際に子へ渡した `-t`（ms）。
    pub timeout_effective_ms: u64,
    /// stdout が `CAPTURE_LIMIT` を超えて切り捨てられたか。
    pub stdout_truncated: bool,
    /// stderr が `CAPTURE_LIMIT` を超えて切り捨てられたか。
    pub stderr_truncated: bool,
}

#[cfg_attr(not(feature = "mcp"), allow(dead_code))]
pub(crate) fn run_host_captured(
    opts: &RunOptions,
    host: &str,
    sweep: bool,
    dl: Option<&crate::codemode::Deadline>,
) -> Result<HostRun> {
    // プロンプトを出さない。`-u` があるのに有効なパスワード源が無ければエラーにする。
    let password = resolve_password(opts, false)?;
    let local_exe = win::module_path()?;
    // `-c` のローカル SHA-256 は 1 回だけ計算して使い回す（`run()` と同じ）。
    let copy_hash: Option<[u8; 32]> = if opts.settings.copy_files.is_empty() {
        None
    } else {
        let src = opts
            .copy_source
            .clone()
            .unwrap_or_else(|| opts.settings.app.clone());
        std::path::Path::new(&src)
            .canonicalize()
            .ok()
            .and_then(|p| crate::share::sha256_file(&p).ok())
    };
    let start = std::time::Instant::now();
    let o = run_host(
        opts,
        host.trim_start_matches('\\'),
        &local_exe,
        password.as_ref().map(|z| z.as_str()),
        copy_hash,
        true,
        false,
        // in-process: MCP の STDIN は JSON-RPC なので中継しない。
        false,
        sweep,
        dl,
    )?;
    Ok(HostRun {
        exit_code: o.code,
        stdout: o.cap.out,
        stderr: o.cap.err,
        duration_ms: start.elapsed().as_millis(),
        setup_ms: o.setup_ms,
        timeout_clamped: o.clamped,
        timeout_effective_ms: o.effective_ms,
        stdout_truncated: o.cap.out_truncated,
        stderr_truncated: o.cap.err_truncated,
    })
}

/// 完了したホストのブロックを一括で書く（行単位で混ぜない）。
/// 並列実行の `cap` はコンソール向けに変換済みのバイト列（`capture_console`）。
fn print_block(host: &str, cap: &Capture) {
    use std::io::Write;
    let mut so = std::io::stdout();
    let _ = writeln!(so, "=== {} ===", host);
    let _ = so.write_all(&cap.out);
    let _ = so.flush();
    let mut se = std::io::stderr();
    let _ = se.write_all(&cap.err);
    let _ = se.flush();
}

/// `--parallel N`: ホストごとに独立スレッドで実行し、完了順にブロックを出す。
/// 終了コードはホスト順で最初の非 0。Ctrl-C で新規投入を止める。
fn run_parallel(
    opts: &RunOptions,
    hosts: &[String],
    local_exe: &Path,
    password: Option<&str>,
    copy_hash: Option<[u8; 32]>,
    n: u32,
) -> i32 {
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    let next = AtomicUsize::new(0);
    let print_lock = Mutex::new(());
    let codes: Mutex<Vec<Option<i32>>> = Mutex::new(vec![None; hosts.len()]);
    let n = (n as usize).max(1);

    std::thread::scope(|scope| {
        for _ in 0..n {
            scope.spawn(|| loop {
                if INTERRUPTED.load(Ordering::Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= hosts.len() {
                    break;
                }
                let host = hosts[i].trim_start_matches('\\').to_string();
                let (c, cap) = match run_host(
                    opts, &host, local_exe, password, copy_hash, true, true, true, true, None,
                ) {
                    Ok(o) => {
                        crate::log_info!(
                            "[i] run end host={} exit={} mapped={} clamped=0 ms={}",
                            host,
                            o.code,
                            o.code,
                            o.elapsed_ms
                        );
                        (o.code, o.cap)
                    }
                    Err(e) => {
                        let mut cap = Capture::default();
                        let mut msg = format!("[!] {}: {}\n", host, e);
                        if let Some(h) = e.hint() {
                            msg.push_str(&format!("[!] {}: {}\n", host, h));
                        }
                        cap.err = crate::terminal::encode_local_text(msg.as_bytes());
                        (e.code(), cap)
                    }
                };
                {
                    let _g = print_lock.lock().unwrap();
                    print_block(&host, &cap);
                }
                codes.lock().unwrap()[i] = Some(c);
            });
        }
    });

    let codes = codes.into_inner().unwrap();
    let first_error = codes.into_iter().flatten().find(|&c| c != 0).unwrap_or(0);
    interrupted_code(first_error)
}

/// `--dry-run`: 接続・サービス作成・コピーを行わず、解決結果だけを stdout に出す。
/// コンピュータ名が無いときはローカル実行の計画を出す。
pub fn dry_run(opts: &RunOptions) -> i32 {
    let local = opts.hosts.is_empty();
    let hosts: Vec<String> = if local {
        Vec::new()
    } else if opts.hosts.iter().any(|h| h.trim_start_matches('\\') == "*") {
        match enumerate_hosts() {
            Ok(l) => l,
            Err(e) => {
                crate::log_error!("[!] {}", e);
                return e.code();
            }
        }
    } else {
        opts.hosts
            .iter()
            .map(|h| h.trim_start_matches('\\').to_string())
            .collect()
    };

    if let Some(code) = redirect_hosts_error(opts, &hosts) {
        return code;
    }

    let local_exe = match win::module_path() {
        Ok(p) => p,
        Err(e) => {
            crate::log_error!("[!] {}", e);
            return e.code();
        }
    };

    tprintln!("[dry-run] 接続・サービス作成・コピーは行いません");
    if local {
        tprintln!("mode: ローカル実行（コンピュータ名の指定なし）");
    } else {
        tprintln!("hosts: {} 台", hosts.len());
        let shown = 20.min(hosts.len());
        tprintln!("  {}", hosts[..shown].join(", "));
        if hosts.len() > shown {
            tprintln!("  ... ほか {} 台", hosts.len() - shown);
        }
    }
    tprintln!("local_exe: {}", local_exe.display());
    tprintln!("encoding: {}", opts.encoding.as_str());

    let s = &opts.settings;
    let mut flags: Vec<&str> = Vec::new();
    if s.run_as_system {
        flags.push("-s");
    }
    if s.interactive {
        flags.push("-i");
    }
    if s.show_on_winlogon {
        flags.push("-x");
    }
    if s.dont_wait {
        flags.push("-d");
    }
    if s.no_profile {
        flags.push("-e");
    }
    if s.run_elevated {
        flags.push("-elevated");
    }
    if s.run_limited {
        flags.push("-l");
    }
    if s.background {
        flags.push("-background");
    }
    tprintln!(
        "flags: {}",
        if flags.is_empty() {
            "(none)".into()
        } else {
            flags.join(" ")
        }
    );
    tprintln!("timeout_secs: {}", s.timeout_secs);
    tprintln!("connect_timeout_secs: {}", opts.connect_timeout_secs);
    if !s.working_dir.is_empty() {
        tprintln!("working_dir: {}", s.working_dir);
    }
    if !s.environment.is_empty() {
        let env: Vec<String> = s
            .environment
            .iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect();
        tprintln!("environment: {}", env.join(" "));
    }
    if let Some(p) = &opts.redirect_stdin {
        tprintln!("redirect_stdin: {}", p);
    }
    if let Some(p) = &opts.redirect_stdout {
        tprintln!("redirect_stdout: {}", p);
    }
    if let Some(p) = &opts.redirect_stderr {
        tprintln!("redirect_stderr: {}", p);
    }
    if s.affinity_mask != 0 {
        tprintln!("affinity_mask: 0x{:x}", s.affinity_mask);
    }
    tprintln!("priority_class: 0x{:x}", s.priority_class);
    if let Some(u) = &opts.user {
        tprintln!("user: {}", u);
    }
    if let Some(p) = &opts.profile {
        tprintln!("profile: {}", p);
    }
    if let Some(n) = &opts.service_name_override {
        tprintln!("service_name: {}", n);
    }
    tprintln!("command_line: \"{}\" {}", s.app, s.args);

    // `-c` のコピー元と SHA-256（接続しないのでローカルだけで計算できる）。
    if !s.copy_files.is_empty() {
        let src = opts.copy_source.clone().unwrap_or_else(|| s.app.clone());
        match std::path::Path::new(&src).canonicalize() {
            Ok(local) => {
                let base = local
                    .file_name()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let remote_name = format!(
                    "{}{}_{}",
                    SERVICE_PREFIX,
                    fnv8(&local.to_string_lossy()),
                    base
                );
                let size = std::fs::metadata(&local).map(|m| m.len()).unwrap_or(0);
                let sha = crate::share::sha256_file(&local)
                    .map(|h| crate::share::hex32(&h))
                    .unwrap_or_else(|e| format!("<error: {}>", e));
                tprintln!("copy_source: {} size={} sha256={}", src, size, sha);
                tprintln!("copy_remote: C:\\WINDOWS\\{}", remote_name);
            }
            Err(e) => tprintln!("copy_source: {} <error: {}>", src, e),
        }
    }

    if hosts.len() <= 5 {
        for host in &hosts {
            let service = format!("{}{}", SERVICE_PREFIX, rand_suffix());
            tprintln!("--- {} ---", host);
            tprintln!("  service: {}", service);
            tprintln!("  remote_exe: C:\\WINDOWS\\{}.exe", service);
        }
    }
    tprintln!("(ADMIN$ の実パスとサービス名は接続時に確定します)");
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::EncMode;
    use crate::settings::Settings;

    #[test]
    fn interrupted_overrides_success_and_failure_exit_codes() {
        assert_eq!(effective_exit_code(0, true), crate::error::EXIT_INTERRUPTED);
        assert_eq!(effective_exit_code(3, true), crate::error::EXIT_INTERRUPTED);
        assert_eq!(effective_exit_code(3, false), 3);
        assert_eq!(effective_exit_code(0, false), 0);
    }

    #[test]
    fn dry_run_rejects_multi_host_with_redirect() {
        let opts = RunOptions {
            hosts: vec!["127.0.0.1".to_string(), "127.0.0.2".to_string()],
            app_args: Vec::new(),
            settings: Settings::default(),
            user: None,
            password: None,
            profile: None,
            password_file: None,
            password_file_delete: false,
            connect_timeout_secs: 30,
            probe_timeout: None,
            copy_source: None,
            copy_force: false,
            copy_version: false,
            service_name_override: None,
            use_system_account: false,
            encoding: EncMode::Auto,
            redirect_stdin: None,
            redirect_stdout: Some("C:\\Temp\\dry_run_redirect.txt".to_string()),
            redirect_stderr: None,
            dry_run: false,
            parallel: 1,
            warnings: Vec::new(),
        };
        assert_eq!(dry_run(&opts), crate::error::EXIT_ARGS);
    }
}
