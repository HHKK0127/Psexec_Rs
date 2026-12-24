use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Duration;

use zeroize::Zeroizing;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::DeleteFileW;
use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::Services::SC_HANDLE;

use crate::cli::RunOptions;
use crate::consts::{PIPE_PREFIX, SERVICE_PREFIX};
use crate::error::{PsexecRsError, Result, EXIT_PIPE_COMM};
use crate::pipes::{self, Direction};
use crate::proto::{
    RemMsg, MSGID_EXIT_CODE, MSGID_FAILED, MSGID_INFO, MSGID_OK, MSGID_STARTED, MSGID_STOP,
    MSGID_WARNING,
};
use crate::scm::{self, Scm};
use crate::share;
use crate::win::{self, Wide};

const HINT_EXE_MISSING: &str = "転送ファイルが見つかりません（AV 隔離の可能性）";
const HINT_EXE_START_FAIL: &str = "起動直後に終了しました（依存 DLL 不在などの可能性）";

static CTRL_HANDLE: AtomicIsize = AtomicIsize::new(0);
/// Ctrl-C を受けた。複数ホストの残りを打ち切るために使う。
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// 並列実行でホストごとの出力を溜める（混在を防ぐため完了時に一括で出す）。
#[derive(Default)]
struct Capture {
    out: Vec<u8>,
    err: Vec<u8>,
    /// 出力上限（`CAPTURE_LIMIT`）で読み捨てが発生したか。
    out_truncated: bool,
    err_truncated: bool,
}

/// ストリームあたりの取り込み上限。超えたら読み捨てて末尾に注記を付ける。
/// MCP 側の出力上限（`crate::mcp`）も同じ値を使う。
pub(crate) const CAPTURE_LIMIT: usize = 4 * 1024 * 1024;

/// capture 用バッファに足す。上限を超えたら読み捨て、捨てた量を `dropped` に足す。
fn capture_append(buf: &mut Vec<u8>, dropped: &mut usize, full: &mut bool, data: &[u8]) {
    if *full {
        *dropped += data.len();
        return;
    }
    if buf.len() + data.len() <= CAPTURE_LIMIT {
        buf.extend_from_slice(data);
    } else {
        let room = CAPTURE_LIMIT - buf.len();
        buf.extend_from_slice(&data[..room]);
        *dropped += data.len() - room;
        *full = true;
    }
}

/// 打ち切った分の注記を末尾に付ける。
fn capture_finish(buf: &mut Vec<u8>, dropped: usize) {
    if dropped > 0 {
        buf.extend_from_slice(format!("\n[... truncated {} bytes]", dropped).as_bytes());
    }
}

fn rand_suffix() -> String {
    format!("{:08x}", rand::random::<u32>())
}

/// ローカルパスの安定ハッシュ（`-c` のリモート名に使う。再実行で同名を使い回す）。
fn fnv8(s: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{:08x}", h)
}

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
        return Ok(Some(Zeroizing::new(p.clone())));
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
                        cap.err = crate::terminal::encode_decoded_for_console(msg.as_bytes());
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
    for c in codes.into_iter().flatten() {
        if c != 0 {
            return c;
        }
    }
    0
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

/// ドメイン列挙の失敗。CLI の文言は `enumerate_hosts` が組み立てる（CLI の出力を変えない）。
#[derive(Debug, Clone)]
#[cfg_attr(not(feature = "mcp"), allow(dead_code))]
pub(crate) enum HostEnumError {
    /// 参加状態を取得できない、またはドメイン非参加。
    NotJoined(&'static str),
    /// Win32 呼び出しの失敗。`context` は失敗した API 名、`code` はその戻り値。
    Win32 {
        context: &'static str,
        code: u32,
        message: &'static str,
    },
}

/// ドメイン列挙の結果。`partial` は**列挙が途中で失敗した**ときだけ Some（部分結果）。
/// `limit` による切り捨てとは別物（こちらは `truncated`）。
#[derive(Clone)]
#[cfg_attr(not(feature = "mcp"), allow(dead_code))]
pub(crate) struct HostEnum {
    pub hosts: Vec<String>,
    pub partial: Option<HostEnumError>,
}

/// `\\*` 用にドメイン内のコンピュータアカウントを列挙する（昇順・重複排除）。
/// Computer Browser には依存せず、DC の SAM を `NetQueryDisplayInformation` で引く。
/// **0 件は成功**（`hosts` が空）。CLI 向けの「0 件はエラー」は `enumerate_hosts` が担う。
pub(crate) fn enumerate_domain_hosts() -> std::result::Result<HostEnum, HostEnumError> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_SUCH_DOMAIN};
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        NERR_Success, NetApiBufferFree, NetGetJoinInformation, NetQueryDisplayInformation,
        NetSetupDomainName, MAX_PREFERRED_LENGTH, NET_DISPLAY_MACHINE, UF_ACCOUNTDISABLE,
    };
    use windows_sys::Win32::Networking::ActiveDirectory::{DsGetDcNameW, DOMAIN_CONTROLLER_INFOW};

    unsafe {
        // 参加状態を確認する。ワークグループでは列挙しない。
        let mut name_buf: *mut u16 = std::ptr::null_mut();
        let mut join: i32 = 0;
        if NetGetJoinInformation(std::ptr::null(), &mut name_buf, &mut join) != NERR_Success {
            return Err(HostEnumError::NotJoined(
                "参加状態を取得できません。\\\\* は使えません",
            ));
        }
        let domain = if name_buf.is_null() {
            String::new()
        } else {
            let s = win::from_wide_ptr(name_buf);
            NetApiBufferFree(name_buf as *const c_void);
            s
        };
        if join != NetSetupDomainName {
            return Err(HostEnumError::NotJoined(
                "ドメインに参加していません。\\\\* は使えません",
            ));
        }

        // DC を DNS 経由で引く（Computer Browser には依存しない）
        let domain_w = Wide::new(&domain);
        let mut dci: *mut DOMAIN_CONTROLLER_INFOW = std::ptr::null_mut();
        let dc_rc = DsGetDcNameW(
            std::ptr::null(),
            domain_w.pcwstr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut dci,
        );
        if dc_rc != NERR_Success || dci.is_null() {
            // 1355 = ERROR_NO_SUCH_DOMAIN（DC 不達・DNS の SRV が引けない）
            let msg = if dc_rc == ERROR_NO_SUCH_DOMAIN {
                "ドメインコントローラに到達できません（DC 不達）。\\\\* は使えません"
            } else {
                "DC が見つかりません。\\\\* は使えません"
            };
            return Err(HostEnumError::Win32 {
                context: "DsGetDcNameW",
                code: dc_rc,
                message: msg,
            });
        }
        let dc = win::from_wide_ptr((*dci).DomainControllerName);
        NetApiBufferFree(dci as *const c_void);

        // DC の SAM を引く。level 2 = NET_DISPLAY_MACHINE。1 ページ 200 件、最大 50 ページ。
        let dc_w = Wide::new(&dc);
        let mut names: Vec<String> = Vec::new();
        let mut partial: Option<HostEnumError> = None;
        let mut index: u32 = 0;
        for _ in 0..50 {
            let mut buf: *mut c_void = std::ptr::null_mut();
            let mut read: u32 = 0;
            let rc = NetQueryDisplayInformation(
                dc_w.pcwstr(),
                2,
                index,
                200,
                MAX_PREFERRED_LENGTH,
                &mut read,
                &mut buf,
            );
            if rc != NERR_Success && rc != ERROR_MORE_DATA {
                // 部分成功で確定して続行する。ただし「途中で切れた」ことを記録する
                // （無言の切り捨てにしない。CLI の出力は変えない）。
                if !buf.is_null() {
                    NetApiBufferFree(buf as *const c_void);
                }
                partial = Some(HostEnumError::Win32 {
                    context: "NetQueryDisplayInformation",
                    code: rc,
                    message: "列挙が途中で中断しました（部分結果）",
                });
                break;
            }
            if read == 0 || buf.is_null() {
                if !buf.is_null() {
                    NetApiBufferFree(buf as *const c_void);
                }
                break;
            }
            let arr = buf as *const NET_DISPLAY_MACHINE;
            let mut next = index;
            for i in 0..read as usize {
                let e = &*arr.add(i);
                next = e.usri2_next_index;
                // 無効アカウントは除外
                if e.usri2_name.is_null() || e.usri2_flags & UF_ACCOUNTDISABLE != 0 {
                    continue;
                }
                // コンピュータアカウントは末尾が `$`
                let mut name = win::from_wide_ptr(e.usri2_name);
                if let Some(stripped) = name.strip_suffix('$') {
                    name = stripped.to_string();
                }
                if !name.is_empty() && !name.eq_ignore_ascii_case(&domain) {
                    names.push(name);
                }
            }
            NetApiBufferFree(buf as *const c_void);
            if next == index {
                // NextIndex が進まない → 無限ループ回避
                break;
            }
            index = next;
            if rc != ERROR_MORE_DATA {
                break;
            }
        }

        Ok(HostEnum {
            hosts: normalize_hosts(names, &domain),
            partial,
        })
    }
}

/// CLI の `\\*` 用。0 件・非参加・DC 不達を Args（-2）にまとめる（既存の文言を維持）。
/// 部分結果（`partial`）は従来どおり黙って使う（CLI の出力を変えない）。
pub(crate) fn enumerate_hosts() -> Result<Vec<String>> {
    match enumerate_domain_hosts() {
        Ok(e) if e.hosts.is_empty() => Err(PsexecRsError::Args(
            "列挙できませんでした。\\\\* は使えません".into(),
        )),
        Ok(e) => Ok(e.hosts),
        Err(HostEnumError::NotJoined(m)) => Err(PsexecRsError::Args(m.into())),
        Err(HostEnumError::Win32 { message, .. }) => Err(PsexecRsError::Args(message.into())),
    }
}

/// `\\host\ADMIN$` の古い転送ファイル（`psexec_rs_*_*`、作成から 1 時間より前）を削除する。
/// 削除失敗は無視する。1 個以上消したら stderr に 1 行出す。
///
/// サービス本体 `psexec_rs_<hex>.exe` は `_` を含まないためパターンに一致せず対象外。
fn sweep_old_files(host: &str) {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        DeleteFileW, FindClose, FindFirstFileW, FindNextFileW, WIN32_FIND_DATAW,
    };

    let pattern = format!("\\\\{}\\ADMIN$\\{}*_*", host, SERVICE_PREFIX);
    let pattern_w = Wide::new(&pattern);
    // 1 時間 = 3600 * 10^7 (100ns 単位)
    let threshold = now_filetime().saturating_sub(3600 * 10_000_000);

    let mut count = 0u32;
    unsafe {
        let mut fd: WIN32_FIND_DATAW = std::mem::zeroed();
        let h = FindFirstFileW(pattern_w.pcwstr(), &mut fd);
        if h == INVALID_HANDLE_VALUE {
            return;
        }
        loop {
            // CopyFileW は元ファイルの mtime を引き継ぐため、作成時刻で判定する。
            if filetime_u64(fd.ftCreationTime) < threshold {
                let name = win::from_wide_ptr(fd.cFileName.as_ptr());
                let path = format!("\\\\{}\\ADMIN$\\{}", host, name);
                let path_w = Wide::new(&path);
                if DeleteFileW(path_w.pcwstr()) != 0 {
                    count += 1;
                }
                // 失敗（使用中・権限なし・読み取り専用）は無視する
            }
            if FindNextFileW(h, &mut fd) == 0 {
                break;
            }
        }
        FindClose(h);
    }

    if count > 0 {
        crate::log_debug!("[debug] old transfer files deleted: {}", count);
    }
}

/// サービス本体の exe 名（`psexec_rs_<8hex>.exe` / `psexec_rs_d_<8hex>.exe`）か。
/// `-c` のアプリ転送（`psexec_rs_<hash>_<name>`）を巻き込まないために厳密に判定する。
fn is_service_exe_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix(SERVICE_PREFIX) else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(".exe") else {
        return false;
    };
    let rest = rest.strip_prefix("d_").unwrap_or(rest);
    rest.len() == 8 && rest.bytes().all(|b| b.is_ascii_hexdigit())
}

/// サービス本体の孤児 exe（`psexec_rs_*.exe`）を掃除する。
///
/// 失敗した run が copy 直後（`known.txt` 追記前）に中断すると、known に載らない
/// サービス exe が残る。作成から `ORPHAN_EXE_GRACE_SECS` 以上経ったものを対象にし、
/// 実行中で削除できないファイル（アクセス拒否）は無視する。
/// 1 個以上消したら削除件数を返す。
fn sweep_orphan_service_exes(host: &str, now_ft: u64) -> u32 {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        DeleteFileW, FindClose, FindFirstFileW, FindNextFileW, WIN32_FIND_DATAW,
    };

    let host = host.trim_start_matches('\\');
    let pattern = format!("\\\\{}\\ADMIN$\\{}*.exe", host, SERVICE_PREFIX);
    let pattern_w = Wide::new(&pattern);
    let age_ticks = ORPHAN_EXE_GRACE_SECS.saturating_mul(10_000_000);
    let cutoff = now_ft.saturating_sub(age_ticks);
    let mut count = 0u32;
    unsafe {
        let mut fd: WIN32_FIND_DATAW = std::mem::zeroed();
        let h = FindFirstFileW(pattern_w.pcwstr(), &mut fd);
        if h == INVALID_HANDLE_VALUE {
            return 0;
        }
        loop {
            let name = win::from_wide_ptr(fd.cFileName.as_ptr());
            if is_service_exe_name(&name) && filetime_u64(fd.ftCreationTime) <= cutoff {
                let path = format!("\\\\{}\\ADMIN$\\{}", host, name);
                let path_w = Wide::new(&path);
                if DeleteFileW(path_w.pcwstr()) != 0 {
                    count += 1;
                }
                // 実行中（アクセス拒否）・権限なし等は無視する。
            }
            if FindNextFileW(h, &mut fd) == 0 {
                break;
            }
        }
        FindClose(h);
    }
    if count > 0 {
        crate::log_debug!("[debug] orphan service exes deleted: {}", count);
    }
    count
}

/// 既知サービス名リストの置き場: `\\host\C$\ProgramData\psexec_rs\known.txt`
/// （リモートの `%ProgramData%\psexec_rs\known.txt`、ACL は SYSTEM と Administrators のみ）。
fn known_dir(host: &str) -> String {
    format!(
        "\\\\{}\\C$\\ProgramData\\psexec_rs",
        host.trim_start_matches('\\')
    )
}

fn known_path(host: &str) -> String {
    format!("{}\\known.txt", known_dir(host))
}

/// パスに SYSTEM / Builtin Administrators のみの保護 DACL を設定する（失敗は無視）。
fn restrict_known_dacl(path: &str, sddl: &str) -> bool {
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION,
    };

    let sddl_w: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut sd: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return false;
        }
        let mut present = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted = 0;
        if GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) == 0
            || present == 0
        {
            LocalFree(sd);
            return false;
        }
        let wide = Wide::new(path);
        let rc = SetNamedSecurityInfoW(
            wide.pcwstr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        );
        LocalFree(sd);
        rc == ERROR_SUCCESS
    }
}

fn restrict_known_dir_acl(dir: &str) {
    let _ = restrict_known_dacl(dir, "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
}

fn restrict_known_file_acl(path: &str) {
    let _ = restrict_known_dacl(path, "D:P(A;;FA;;;SY)(A;;FA;;;BA)");
}

/// 既知リストの有効期限（ファイル更新時刻から 24 時間、UTC の絶対時刻で比較）。
const KNOWN_TTL_SECS: u64 = 24 * 3600;

fn read_known(host: &str) -> Vec<String> {
    let path = known_path(host);
    use std::io::Read;
    // SMB 越しの往復を減らすため、open は 1 回だけにする。
    let Ok(mut f) = std::fs::File::open(&path) else {
        return Vec::new();
    };
    // ファイル更新時刻から 24 時間を超えたら行を使わない（UTC の絶対時刻で比較）。
    let stale = f
        .metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .map(|m| {
            std::time::SystemTime::now()
                .duration_since(m)
                .map(|d| d > Duration::from_secs(KNOWN_TTL_SECS))
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if stale {
        return Vec::new();
    }
    let mut text = String::new();
    let _ = f.read_to_string(&mut text);
    text.lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// 既知リストを書き直す。空になったらファイルを消す（空行を残さない）。
fn write_known(host: &str, names: &[String]) {
    let path = known_path(host);
    if names.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let dir = known_dir(host);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    restrict_known_dir_acl(&dir);
    let mut body = String::new();
    for n in names {
        let t = n.trim();
        if t.is_empty() {
            continue;
        }
        body.push_str(t);
        body.push('\n');
    }
    if std::fs::write(&path, body).is_ok() {
        restrict_known_file_acl(&path);
    }
}

/// サービス作成成功後に名前を 1 行追記する。書けなくても実行は続ける。
fn append_known_service(host: &str, name: &str) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    let dir = known_dir(host);
    let path = known_path(host);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    restrict_known_dir_acl(&dir);
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if !lines.iter().any(|l| l.eq_ignore_ascii_case(name)) {
        lines.push(name.to_string());
    }
    let mut body = String::new();
    for l in lines {
        body.push_str(&l);
        body.push('\n');
    }
    if std::fs::write(&path, body).is_ok() {
        restrict_known_file_acl(&path);
    }
}

/// 孤児 exe 掃除の猶予（リモート作成時刻から 60 秒）。並列実行中の転送を巻き込まない。
/// `CopyFileW` は転送元の古い mtime を引き継ぐため、転送時刻を表す作成時刻を使う。
const ORPHAN_EXE_GRACE_SECS: u64 = 60;

/// known.txt の行をサービス名として安全にファイル名へ使えるか。
fn safe_known_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && n.len() <= 256
        && n != "."
        && n != ".."
        && !n.chars().any(|c| {
            c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
}

/// known 行に対応する孤児 exe の後始末結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KnownExeOutcome {
    /// exe が無い（known 行だけ残っていた）→ 行を消す。
    Absent,
    /// exe が若い / 削除失敗 → exe と行の両方を残す。
    Keep,
    /// 作成から 60 秒以上経った exe を削除できた → 行も消す。
    Deleted,
}

/// known 名 `<name>` に対応する `\\host\ADMIN$\<name>.exe` を調べる。
/// サービスが既に無い行だけ呼ぶ。作成から 60 秒以上なら削除し、削除成功時だけ行を消す。
fn sweep_known_exe(host: &str, name: &str, now_ft: u64) -> KnownExeOutcome {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesExW, GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA,
    };

    let path = format!(
        "\\\\{}\\ADMIN$\\{}.exe",
        host.trim_start_matches('\\'),
        name
    );
    let w = Wide::new(&path);
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    let ok = unsafe {
        GetFileAttributesExW(
            w.pcwstr(),
            GetFileExInfoStandard,
            &mut data as *mut WIN32_FILE_ATTRIBUTE_DATA as *mut std::ffi::c_void,
        )
    };
    if ok == 0 {
        let code = crate::win::last_error();
        return if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
            KnownExeOutcome::Absent
        } else {
            // 一時的な SMB エラー等で行を失わない（次回再試行）。
            KnownExeOutcome::Keep
        };
    }
    let age_ticks = ORPHAN_EXE_GRACE_SECS.saturating_mul(10_000_000);
    let old = filetime_u64(data.ftCreationTime) <= now_ft.saturating_sub(age_ticks);
    if !old {
        return KnownExeOutcome::Keep;
    }
    if unsafe { DeleteFileW(w.pcwstr()) } != 0 {
        KnownExeOutcome::Deleted
    } else {
        KnownExeOutcome::Keep
    }
}

fn filetime_u64(ft: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// 現在時刻を FILETIME（1601-01-01 からの 100ns 単位）で返す。
fn now_filetime() -> u64 {
    const EPOCH_DIFF: u64 = 116_444_736_000_000_000; // 1601 -> 1970
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    d.as_secs() * 10_000_000 + (d.subsec_nanos() as u64) / 100 + EPOCH_DIFF
}

/// 列挙結果から空文字とドメイン名自身を除き、昇順・重複排除する。
fn normalize_hosts(raw: Vec<String>, domain: &str) -> Vec<String> {
    let mut names: Vec<String> = raw
        .into_iter()
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(domain))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// サービスとリモート exe の後始末を保証する。
struct Guard {
    host: String,
    name: String,
    service: SC_HANDLE,
    copied: bool,
    detach: bool,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.service.is_null() {
            if !self.detach {
                for _ in 0..25 {
                    if scm::stop(self.service, 5_000).is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                // 起動前に失敗した場合など、削除マークが未付与なら付ける
                scm::mark_delete(self.service);
            }
            // detach 成功時も SCM ハンドルは閉じる（サービス本体の後始末はサービス側）。
            scm::close(self.service);
        }
        if self.copied && !self.detach {
            let path = format!("\\\\{}\\ADMIN$\\{}.exe", self.host, self.name);
            delete_guard_exe(&path);
        }
    }
}

/// Guard の exe 削除。初回 + 3 回リトライ（100 / 300 / 700ms）。
/// 全滅時だけ warn を出す（削除は自己修復の掃除なので実行結果は変えない）。
fn delete_guard_exe(path: &str) {
    use std::sync::atomic::AtomicU32;
    use std::sync::OnceLock;

    static TEST_FAIL: OnceLock<AtomicU32> = OnceLock::new();
    let test_fail = TEST_FAIL.get_or_init(|| {
        let n = std::env::var("PSEXEC_RS_TEST_GUARD_DELETE_FAIL")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(0);
        AtomicU32::new(n)
    });

    let w = Wide::new(path);
    let waits = [100u64, 300, 700];
    for attempt in 0..4u32 {
        let mut n = test_fail.load(Ordering::SeqCst);
        let injected = loop {
            if n == 0 {
                break false;
            }
            match test_fail.compare_exchange_weak(n, n - 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => break true,
                Err(cur) => n = cur,
            }
        };
        let (ok, gone, code) = if injected {
            (
                false,
                false,
                windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED,
            )
        } else {
            let r = unsafe { DeleteFileW(w.pcwstr()) };
            if r != 0 {
                (true, true, 0)
            } else {
                let c = crate::win::last_error();
                let gone = c == windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND
                    || c == windows_sys::Win32::Foundation::ERROR_PATH_NOT_FOUND;
                (false, gone, c)
            }
        };
        if ok || gone {
            // 既に無い場合も目的は達成済み（AV 隔離後の後始末で warn を出さない）。
            return;
        }
        if attempt < 3 {
            let wait = waits[attempt as usize];
            crate::log_debug!(
                "[debug] guard: exe delete failed path={} attempt={} error={} retry_ms={}",
                path,
                attempt + 1,
                code,
                wait
            );
            std::thread::sleep(Duration::from_millis(wait));
        } else {
            crate::log_warn!(
                "[!] guard: exe delete failed path={} attempts=4 error={}",
                path,
                code
            );
        }
    }
}

/// `StartServiceW` の失敗にサービス名と exe パスを添える。1053 は exe の有無で
/// ヒントを選ぶ（削除済み = AV 隔離、存在 = 起動直後の終了 / 依存 DLL 不在）。
fn attach_start_service_context(
    host: &str,
    err: PsexecRsError,
    service: &str,
    remote_exe: &str,
) -> PsexecRsError {
    let PsexecRsError::Win32 {
        context: "StartServiceW",
        code,
        ..
    } = err
    else {
        return err;
    };
    let hint = if code == windows_sys::Win32::Foundation::ERROR_SERVICE_REQUEST_TIMEOUT {
        // exe の有無はクライアント側のローカルパスではなく、ホストの ADMIN$ 越しに
        // 確認する（remote_exe はリモート側のローカル表現 `C:\WINDOWS\...` のため）。
        let file = remote_exe.rsplit(['\\', '/']).next().unwrap_or(remote_exe);
        let unc = format!("\\\\{}\\ADMIN$\\{}", host.trim_start_matches('\\'), file);
        // テスト用: AV 隔離で exe が消えた状況を再現する。
        if std::env::var_os("PSEXEC_RS_TEST_AV_REMOVE_EXE").is_some() {
            let _ = std::fs::remove_file(&unc);
        }
        let exists = std::fs::metadata(&unc).is_ok();
        Some(if exists {
            HINT_EXE_START_FAIL
        } else {
            HINT_EXE_MISSING
        })
    } else {
        None
    };
    PsexecRsError::StartService {
        code,
        detail: format!("service={} exe={}", service, remote_exe),
        hint,
    }
}

/// `StartServiceW` 失敗の hint を error レベルで 1 行に出す。
fn log_error_hint(host: &str, e: &PsexecRsError) {
    if let Some(h) = e.hint() {
        crate::log_error!("[!] {}: {}", host, h);
    }
}

/// Ctrl-C ハンドラを登録する（CLI と `mcp --eval` で共有）。
/// ハンドラは `INTERRUPTED` を立てて現在の中継へ STOP を送る。
pub(crate) fn install_ctrl_handler() {
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_ctrl), 1);
    }
}

/// Ctrl-C を受けたか（`mcp --eval` の終了コード判定に使う）。
#[cfg_attr(not(feature = "mcp"), allow(dead_code))]
pub(crate) fn was_interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

/// Ctrl-C でサービスへ STOP を送る。
unsafe extern "system" fn on_ctrl(_t: u32) -> windows_sys::core::BOOL {
    INTERRUPTED.store(true, Ordering::Relaxed);
    let h = CTRL_HANDLE.load(Ordering::Relaxed);
    if h != 0 {
        let _ = pipes::write_msg(h as HANDLE, &RemMsg::new(MSGID_STOP, 0));
    }
    1
}

/// 子の stdio をコンソールと中継し、終了コードを受け取る。
/// stdout / stderr は別々の `Decoder` で符号化を判定する。
// 引数は Win32 ハンドルと中継フラグを直接受け取る。構造体にまとめると
// 呼び出し側で組み立てが増えるだけなので引数のままにする。
#[allow(clippy::too_many_arguments)]
fn relay(
    control: HANDLE,
    stdin: HANDLE,
    stdout: HANDLE,
    stderr: HANDLE,
    host: &str,
    mode: crate::encoding::EncMode,
    oem_cp: u32,
    capture: bool,
    capture_console: bool,
    forward_stdin: bool,
) -> (i32, Capture) {
    // HANDLE は Send でないため isize に落としてスレッドへ渡す。
    let in_h = win::std_handle(STD_INPUT_HANDLE) as isize;
    let out_h = win::std_handle(STD_OUTPUT_HANDLE) as isize;
    let err_h = win::std_handle(STD_ERROR_HANDLE) as isize;
    let stdin_v = stdin as isize;
    let stdout_v = stdout as isize;
    let stderr_v = stderr as isize;

    // MCP の in-process 実行では STDIN が JSON-RPC チャネルなので中継しない
    // （読むとプロトコルを奪う）。CLI 実行のときだけ中継する。
    let t_in = if forward_stdin {
        Some(std::thread::spawn(move || {
            let in_h = in_h as HANDLE;
            let stdin = stdin_v as HANDLE;
            let mut buf = [0u8; 4096];
            loop {
                match pipes::read_raw(in_h, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if pipes::write_raw(stdin, &buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
        }))
    } else {
        None
    };
    let host_s = host.to_string();
    let host_e = host.to_string();
    // capture 中はコンソールへ書かず、変換結果を溜めて返す（ホスト間で混ぜない）。
    let t_out = std::thread::spawn(move || -> (Vec<u8>, bool) {
        let stdout = stdout_v as HANDLE;
        let out_h = out_h as HANDLE;
        let mut buf = [0u8; 8192];
        if !capture {
            let mut writer = crate::terminal::ChildWriter::new(out_h as isize, mode, oem_cp);
            loop {
                match pipes::read_raw(stdout, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => writer.write(&buf[..n]),
                }
            }
            writer.finish();
            crate::log_debug!(
                "[debug] encoding: host={} stream=stdout detected={}",
                host_s,
                writer.state_name()
            );
            return (Vec::new(), false);
        }
        if capture_console {
            let mut enc = crate::terminal::ChildEncoder::new(mode, oem_cp);
            let mut captured = Vec::new();
            let mut dropped = 0usize;
            let mut full = false;
            let mut encoded = Vec::new();
            loop {
                match pipes::read_raw(stdout, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        encoded.clear();
                        enc.push(&buf[..n], &mut encoded);
                        if !encoded.is_empty() {
                            capture_append(&mut captured, &mut dropped, &mut full, &encoded);
                        }
                    }
                }
            }
            encoded.clear();
            enc.finish(&mut encoded);
            if !encoded.is_empty() {
                capture_append(&mut captured, &mut dropped, &mut full, &encoded);
            }
            capture_finish(&mut captured, dropped);
            crate::log_debug!(
                "[debug] encoding: host={} stream=stdout detected={}",
                host_s,
                enc.state_name()
            );
            return (captured, full || dropped > 0);
        }
        let mut dec = crate::encoding::Decoder::new(mode, oem_cp);
        let mut conv = Vec::new();
        let mut captured = Vec::new();
        let mut dropped = 0usize;
        let mut full = false;
        loop {
            match pipes::read_raw(stdout, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    conv.clear();
                    dec.push(&buf[..n], &mut conv);
                    if !conv.is_empty() {
                        if capture {
                            capture_append(&mut captured, &mut dropped, &mut full, &conv);
                        } else {
                            let _ = pipes::write_raw(out_h, &conv);
                        }
                    }
                }
            }
        }
        conv.clear();
        dec.finish(&mut conv);
        if !conv.is_empty() {
            if capture {
                capture_append(&mut captured, &mut dropped, &mut full, &conv);
            } else {
                let _ = pipes::write_raw(out_h, &conv);
            }
        }
        if capture {
            capture_finish(&mut captured, dropped);
        }
        crate::log_debug!(
            "[debug] encoding: host={} stream=stdout detected={}",
            host_s,
            dec.state_name()
        );
        (captured, full || dropped > 0)
    });
    let t_err = std::thread::spawn(move || -> (Vec<u8>, bool) {
        let stderr = stderr_v as HANDLE;
        let err_h = err_h as HANDLE;
        let mut buf = [0u8; 8192];
        if !capture {
            let mut writer = crate::terminal::ChildWriter::new(err_h as isize, mode, oem_cp);
            loop {
                match pipes::read_raw(stderr, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => writer.write(&buf[..n]),
                }
            }
            writer.finish();
            crate::log_debug!(
                "[debug] encoding: host={} stream=stderr detected={}",
                host_e,
                writer.state_name()
            );
            return (Vec::new(), false);
        }
        if capture_console {
            let mut enc = crate::terminal::ChildEncoder::new(mode, oem_cp);
            let mut captured = Vec::new();
            let mut dropped = 0usize;
            let mut full = false;
            let mut encoded = Vec::new();
            loop {
                match pipes::read_raw(stderr, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        encoded.clear();
                        enc.push(&buf[..n], &mut encoded);
                        if !encoded.is_empty() {
                            capture_append(&mut captured, &mut dropped, &mut full, &encoded);
                        }
                    }
                }
            }
            encoded.clear();
            enc.finish(&mut encoded);
            if !encoded.is_empty() {
                capture_append(&mut captured, &mut dropped, &mut full, &encoded);
            }
            capture_finish(&mut captured, dropped);
            crate::log_debug!(
                "[debug] encoding: host={} stream=stderr detected={}",
                host_e,
                enc.state_name()
            );
            return (captured, full || dropped > 0);
        }
        let mut dec = crate::encoding::Decoder::new(mode, oem_cp);
        let mut conv = Vec::new();
        let mut captured = Vec::new();
        let mut dropped = 0usize;
        let mut full = false;
        loop {
            match pipes::read_raw(stderr, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    conv.clear();
                    dec.push(&buf[..n], &mut conv);
                    if !conv.is_empty() {
                        if capture {
                            capture_append(&mut captured, &mut dropped, &mut full, &conv);
                        } else {
                            let _ = pipes::write_raw(err_h, &conv);
                        }
                    }
                }
            }
        }
        conv.clear();
        dec.finish(&mut conv);
        if !conv.is_empty() {
            if capture {
                capture_append(&mut captured, &mut dropped, &mut full, &conv);
            } else {
                let _ = pipes::write_raw(err_h, &conv);
            }
        }
        if capture {
            capture_finish(&mut captured, dropped);
        }
        crate::log_debug!(
            "[debug] encoding: host={} stream=stderr detected={}",
            host_e,
            dec.state_name()
        );
        (captured, full || dropped > 0)
    });

    let mut ctrl_err: Vec<u8> = Vec::new();
    let mut sent_stop = false;
    let code = loop {
        // Ctrl-C が来たら、この中継の子にも STOP を送る（並列でも各ホストが止まる）。
        if INTERRUPTED.load(Ordering::Relaxed) && !sent_stop {
            let _ = pipes::write_msg(control, &RemMsg::new(MSGID_STOP, 0));
            sent_stop = true;
        }
        // ブロッキング ReadFile を保留すると on_ctrl の WriteFile が失敗するため、
        // 可用バイトを確認してから読む。
        match pipes::peek_available(control) {
            None => break EXIT_PIPE_COMM,
            Some(0) => {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            Some(_) => {}
        }
        match pipes::read_msg(control) {
            Ok(m) if m.msg_id == MSGID_EXIT_CODE => {
                let mut r = m.reader();
                break r.u32().unwrap_or(0) as i32;
            }
            Ok(m) if m.msg_id == MSGID_FAILED => {
                let mut r = m.reader();
                let code = r.u32().unwrap_or(0) as i32;
                let text = r.str().unwrap_or_default();
                if capture {
                    ctrl_err.extend_from_slice(format!("[!] {}\n", text).as_bytes());
                } else {
                    crate::log_error!("[!] {}", text);
                }
                break code;
            }
            Ok(m) if m.msg_id == MSGID_WARNING => {
                let text = m.reader().str().unwrap_or_default();
                if capture {
                    ctrl_err.extend_from_slice(format!("[!] {}\n", text).as_bytes());
                } else {
                    crate::log_warn!("[!] {}", text);
                }
                continue;
            }
            Ok(m) if m.msg_id == MSGID_INFO => {
                let text = m.reader().str().unwrap_or_default();
                if capture {
                    ctrl_err.extend_from_slice(format!("[info] {}\n", text).as_bytes());
                } else {
                    crate::log_info!("[info] {}", text);
                }
                continue;
            }
            Ok(_) => continue,
            Err(_) => break EXIT_PIPE_COMM,
        }
    };
    for h in [stdin, stdout, stderr] {
        pipes::disconnect(h);
    }
    // stdin 中継はコンソール入力待ちでブロックし得るため join しない（プロセス終了で消える）。
    drop(t_in);
    let (out_buf, out_truncated) = t_out.join().unwrap_or_default();
    let (err_buf, err_truncated) = t_err.join().unwrap_or_default();
    let mut cap = Capture {
        out: out_buf,
        err: err_buf,
        out_truncated,
        err_truncated,
    };
    if !ctrl_err.is_empty() {
        if capture_console {
            ctrl_err = crate::terminal::encode_decoded_for_console(&ctrl_err);
        }
        ctrl_err.extend_from_slice(&cap.err);
        cap.err = ctrl_err;
    }
    (code, cap)
}

/// 切り離し起動の STARTED を待つ。戻り値は `(終了コード, OEM コードページ)`。
/// 成功時は `(0, cp)`。timeout_secs を超えたら `(EXIT_PIPE_COMM, 0)`。
/// FAILED を受けたらサービスが送ってきたエラーコードをそのまま返す。
fn wait_started(control: HANDLE, timeout_secs: u64) -> (i32, u32) {
    let deadline = std::time::Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        match pipes::peek_available(control) {
            None => return (EXIT_PIPE_COMM, 0),
            Some(0) => {
                if std::time::Instant::now() >= deadline {
                    // STARTED が来ない = サービスと通信不能
                    return (EXIT_PIPE_COMM, 0);
                }
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            Some(_) => {}
        }
        match pipes::read_msg(control) {
            Ok(m) if m.msg_id == MSGID_STARTED => {
                let cp = m.reader().u32().unwrap_or(0);
                return (0, cp);
            }
            Ok(m) if m.msg_id == MSGID_FAILED => {
                let mut r = m.reader();
                let code = r.u32().unwrap_or(0) as i32;
                crate::log_error!("[!] {}", r.str().unwrap_or_default());
                return (code, 0);
            }
            Ok(m) if m.msg_id == MSGID_WARNING => {
                crate::log_warn!("[!] {}", m.reader().str().unwrap_or_default());
                continue;
            }
            Ok(m) if m.msg_id == MSGID_INFO => {
                crate::log_info!("[info] {}", m.reader().str().unwrap_or_default());
                continue;
            }
            Ok(_) => continue,
            Err(_) => return (EXIT_PIPE_COMM, 0),
        }
    }
}

/// `PSEXEC_RS_TRACE` が非空なら、区間ごとの経過ミリ秒を stderr に出す。
/// 形式: `[trace] stage=<name> ms=<delta>`（最終行のみ ` total=<total>` 付き）。
struct Trace {
    enabled: bool,
    prev: std::time::Instant,
    start: std::time::Instant,
}

impl Trace {
    fn new() -> Self {
        let now = std::time::Instant::now();
        let enabled = crate::log::enabled(crate::log::Level::Trace);
        Self {
            enabled,
            prev: now,
            start: now,
        }
    }

    fn mark(&mut self, stage: &str) {
        if !self.enabled {
            return;
        }
        let now = std::time::Instant::now();
        crate::log_trace!(
            "[trace] stage={} ms={}",
            stage,
            now.duration_since(self.prev).as_millis()
        );
        self.prev = now;
    }

    fn total(&mut self, stage: &str) {
        if !self.enabled {
            return;
        }
        let now = std::time::Instant::now();
        crate::log_trace!(
            "[trace] stage={} ms={} total={}",
            stage,
            now.duration_since(self.prev).as_millis(),
            now.duration_since(self.start).as_millis()
        );
        self.prev = now;
    }

    /// 並行実行している sweep の join を記録する。失敗しても実行は続ける。
    fn mark_sweep(&mut self, stage: &str, sweep_ms: u128, failed: bool) {
        if !self.enabled {
            return;
        }
        let now = std::time::Instant::now();
        crate::log_trace!(
            "[trace] stage={} ms={} sweep_ms={}{}",
            stage,
            now.duration_since(self.prev).as_millis(),
            sweep_ms,
            if failed { " failed" } else { "" }
        );
        self.prev = now;
    }
}

/// sweep スレッドの join 結果（known 名の更新結果と sweep 所要 ms）。
type SweepResult = (std::result::Result<Vec<String>, String>, u128);
type SweepThread = std::thread::JoinHandle<SweepResult>;

/// 早期 return でも sweep スレッドを join してから SCM/SMB を閉じるためのガード。
struct SweepJoin(Option<SweepThread>);

impl SweepJoin {
    fn join(mut self) -> SweepResult {
        let h = self.0.take().expect("sweep thread");
        h.join().unwrap_or((Err("join failed".into()), 0))
    }
}

impl Drop for SweepJoin {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            let _ = h.join();
        }
    }
}

#[cfg_attr(not(feature = "mcp"), allow(dead_code))]
struct RunOutcome {
    code: i32,
    cap: Capture,
    setup_ms: u64,
    elapsed_ms: u64,
    clamped: bool,
    effective_ms: u64,
}

// opts / host / exe / 実行フラグは呼び出し元から直接渡す。構造体化すると
// run / execute / parallel の各経路で組み立てが重複するため引数のままにする。
#[allow(clippy::too_many_arguments)]
fn run_host(
    opts: &RunOptions,
    host: &str,
    local_exe: &Path,
    password: Option<&str>,
    copy_hash: Option<[u8; 32]>,
    capture: bool,
    capture_console: bool,
    forward_stdin: bool,
    // 残骸の掃除（古い転送ファイルと孤児サービス）をこのホストで行うか。
    // `execute` から同じホストを複数回叩くときは 1 回にまとめる。
    sweep: bool,
    dl: Option<&crate::codemode::Deadline>,
) -> Result<RunOutcome> {
    // capture 中は run_host 自身のメッセージも溜める（ホスト間で混ぜない）。
    let mut log: Vec<u8> = Vec::new();
    macro_rules! hlog {
        ($($arg:tt)*) => {
            if capture {
                log.extend_from_slice(format!($($arg)*).as_bytes());
                log.push(b'\n');
            } else {
                teprintln!($($arg)*);
            }
        };
    }
    let run_t0 = std::time::Instant::now();
    let mut tr = Trace::new();
    let mut settings = opts.settings.clone();
    crate::log_info!("[i] run start host={}", host);
    crate::log_debug!(
        "[debug] command_line: \"{}\" {}",
        settings.app,
        settings.args
    );
    crate::log_debug!(
        "[debug] token/session: host={} system={} interactive={} session={} limited={} elevated={} no_profile={} user={:?}",
        host,
        opts.use_system_account,
        settings.interactive,
        settings.session_id,
        settings.run_limited,
        settings.run_elevated,
        settings.no_profile,
        opts.user
    );
    let suffix = rand_suffix();
    let detach = settings.detach;
    // リモート exe 名は常に `psexec_rs_<hex>.exe` にする。`-r` でサービス名を固定しても
    // sweep_orphans が binPath の `psexec_rs` で自ツールと判定できるようにするため。
    let exe_base = if detach {
        format!("{}d_{}", SERVICE_PREFIX, suffix)
    } else {
        format!("{}{}", SERVICE_PREFIX, suffix)
    };
    let name = opts
        .service_name_override
        .clone()
        .unwrap_or_else(|| exe_base.clone());
    let base = format!("{}{}", PIPE_PREFIX, suffix);

    // -n 指定時は TCP 445 を事前にプローブし、到達不能を早く落とす
    if let Some(n) = opts.probe_timeout {
        share::probe_smb(host, n)?;
    }
    tr.mark("probe");
    let session = share::open(host, opts.user.as_deref(), password)?;
    tr.mark("connect");

    // SCM 接続は先に済ませ、同じハンドルを sweep スレッドでも使う（接続の重複を避ける）。
    let scm = Scm::connect(Some(host), opts.user.as_deref(), password)?;
    tr.mark("scm");
    let scm_raw = scm.raw();

    // 1 時間より古い転送ファイルと孤児サービスの掃除は、コピー・svc-create と並行させる。
    // これから配置する分を巻き込まないよう、掃除はコピー完了前に始める。
    // join は svc-start の直前（svc-create も重ねる）。
    // スレッドは整理後の known 名（削除した名前・現存しない名前・24 時間超の行を除く）を返す。
    // known.txt の書き込みは join 後に 1 回だけ行う（削除→作成の往復を避ける）。
    let mut sweep_thread: Option<SweepJoin> = None;
    if sweep {
        tr.mark("orphans-start");
        let h = host.to_string();
        let override_name = opts.service_name_override.clone();
        sweep_thread = Some(SweepJoin(Some(std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || -> std::result::Result<Vec<String>, String> {
                    // 転送ファイル掃除と known.txt 読み込みは SCM 列挙と並行させる。
                    let h2 = h.clone();
                    let helper = std::thread::spawn(move || {
                        sweep_old_files(&h2);
                        sweep_orphan_service_exes(&h2, now_filetime());
                        read_known(&h2)
                    });
                    let names = scm::list_services_raw(scm_raw);
                    let known = helper.join().unwrap_or_default();
                    let report = scm::sweep_candidates_raw(
                        scm_raw,
                        &names,
                        &known,
                        override_name.as_deref(),
                    );
                    let deleted: std::collections::HashSet<String> = report
                        .deleted
                        .iter()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                    let now_ft = now_filetime();
                    let mut cleaned: Vec<String> = Vec::new();
                    let mut seen = std::collections::HashSet::new();
                    let mut exe_deleted = 0usize;
                    for n in &known {
                        let l = n.to_ascii_lowercase();
                        let service_gone = deleted.contains(&l) || !report.existing.contains(&l);
                        if service_gone {
                            if !safe_known_name(n) {
                                // 危険な行はファイルへ触らず known.txt から落とす。
                                continue;
                            }
                            match sweep_known_exe(&h, n.trim(), now_ft) {
                                KnownExeOutcome::Absent => continue,
                                KnownExeOutcome::Deleted => {
                                    exe_deleted += 1;
                                    continue;
                                }
                                // 若い / 削除失敗: exe と行の両方を残す（半端な掃除をしない）。
                                KnownExeOutcome::Keep => {}
                            }
                        }
                        if seen.insert(l) {
                            cleaned.push(n.clone());
                        }
                    }
                    crate::log_debug!(
                        "[debug] sweep: host={} services={} candidates={} deleted={} exe_deleted={}",
                        h,
                        names.len(),
                        report.candidates,
                        report.deleted.len(),
                        exe_deleted
                    );
                    Ok(cleaned)
                },
            )) {
                Ok(r) => r,
                Err(_) => Err("panic".to_string()),
            };
            // sweep_ms はスレッド自身の実行時間（join 待ちは含めない）。
            (result, t0.elapsed().as_millis())
        }))));
    }

    if !settings.copy_files.is_empty() {
        let src = opts
            .copy_source
            .clone()
            .unwrap_or_else(|| settings.app.clone());
        let local = std::path::Path::new(&src)
            .canonicalize()
            .map_err(|e| PsexecRsError::Args(format!("-c {}: {}", src, e)))?;
        let base = local
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| PsexecRsError::Args("-c: invalid copy source".into()))?;
        let remote_name = format!(
            "{}{}_{}",
            SERVICE_PREFIX,
            fnv8(&local.to_string_lossy()),
            base
        );
        let (path, copied) = session.copy_app(
            &local,
            &remote_name,
            opts.copy_force,
            opts.copy_version,
            copy_hash,
        )?;
        tr.mark(if copied {
            "copy-app-hash"
        } else {
            "copy-app-size"
        });
        settings.app = path;
        hlog!(
            "[+] -c: {} -> {} ({})",
            src,
            settings.app,
            if copied { "copied" } else { "reused" }
        );
    }

    let exe_name = format!("{}.exe", exe_base);
    let remote_exe = session.copy_to_windows_dir(local_exe, &exe_name)?;
    tr.mark("copy");
    crate::log_debug!(
        "[debug] transfer: host={} remote={} service={}",
        host,
        remote_exe,
        name
    );

    let mut guard = Guard {
        host: host.to_string(),
        name: exe_base.clone(),
        service: std::ptr::null_mut(),
        copied: true,
        // 起動確認まで成功したときだけ detach を有効にする。
        detach: false,
    };

    // -i はサービスを LocalSystem で動かす必要がある（WTSQueryUserToken のため）。
    // -u は ADMIN$ 接続にだけ使う。
    let account = if settings.interactive {
        None
    } else {
        match (&opts.user, opts.use_system_account) {
            (Some(u), false) => Some((u.as_str(), password.unwrap_or(""))),
            _ => None,
        }
    };

    // `-parent` は待機経路（クライアントが制御パイプを保持する）でのみ渡す。
    // `-d` はクライアントが起動確認後に終了するため、渡すとサービス側の親監視が
    // 直後に親の死を検知してデタッチした子を止めてしまう。
    let parent_arg = if detach {
        String::new()
    } else {
        format!(" -parent {}", std::process::id())
    };
    let name_arg = crate::cli::quote_windows_arg(&name);
    let bin_path = format!(
        "\"{}\" -service -name {} -pipe {}{}{}",
        remote_exe,
        name_arg,
        base,
        parent_arg,
        if detach { " -detach" } else { "" }
    );

    let service = scm::create(&scm, &name, &bin_path, account)?;
    tr.mark("svc-create");
    guard.service = service;

    // 並行 sweep の完了を待つ（svc-start の直前。svc-create も重ねる）。
    // 失敗は trace にだけ残して続行する。
    let mut cleaned_known: Option<Vec<String>> = None;
    if let Some(h) = sweep_thread.take() {
        let (result, sweep_ms) = h.join();
        let failed = result.is_err();
        if let Err(err) = &result {
            crate::log_warn!("[!] sweep failed: host={} error={}", host, err);
        }
        if let Ok(mut names) = result {
            // サービス作成成功後に既知リストへ現在の名前を 1 行追記する。
            if !names.iter().any(|l| l.eq_ignore_ascii_case(&name)) {
                names.push(name.clone());
            }
            cleaned_known = Some(names);
        }
        tr.mark_sweep("orphans-join", sweep_ms, failed);
    }
    match cleaned_known {
        Some(names) => write_known(host, &names),
        None => {
            // sweep しなかった / 失敗した場合も、サービス作成成功後の追記は行う。
            append_known_service(host, &name);
        }
    }

    // setup 完了後（svc-start 直前）に残時間を測り直して `-t` をクランプする。
    let setup_ms = run_t0.elapsed().as_millis() as u64;
    let mut final_timeout = settings.timeout_secs as u64;
    let mut clamped = false;
    let mut effective_ms = final_timeout * 1000;
    if let Some(d) = dl {
        if let Some(rem) = d.remaining_ms() {
            // 子には秒単位の `-t` を渡すため、残時間で 1 秒も取れなければ
            // 子を起動しない（切り上げると締切を必ず踏み越える）。
            let cap = rem / 1000;
            if rem == 0 || cap == 0 {
                // サービスは作成済み。Guard が後始末する（起動せず子も作らない）。
                return Err(PsexecRsError::Deadline {
                    message: "script deadline reached before starting child".into(),
                    setup_ms,
                });
            }
            if cap < final_timeout {
                final_timeout = cap;
                clamped = true;
                effective_ms = cap * 1000;
            } else {
                effective_ms = final_timeout * 1000;
            }
        }
    }
    settings.timeout_secs = final_timeout as u32;

    scm::start(service).map_err(|e| attach_start_service_context(host, e, &name, &remote_exe))?;
    tr.mark("svc-start");
    scm::mark_delete(service);

    let connect_timeout = Duration::from_secs(opts.connect_timeout_secs as u64);
    let pipe = |s: &str| format!("\\\\{}\\pipe\\{}-{}", host, base, s);

    let control = pipes::connect_client(&pipe("ctl"), Direction::Duplex, connect_timeout)?;
    tr.mark("pipe-ctl");
    if let Err(e) = pipes::write_msg(control, &settings.to_msg(std::process::id())) {
        pipes::close(control);
        return Err(e);
    }

    let stdin = match pipes::connect_client(&pipe("in"), Direction::ToService, connect_timeout) {
        Ok(h) => h,
        Err(e) => {
            pipes::close(control);
            return Err(e);
        }
    };
    let stdout = match pipes::connect_client(&pipe("out"), Direction::FromService, connect_timeout)
    {
        Ok(h) => h,
        Err(e) => {
            pipes::close(control);
            pipes::close(stdin);
            return Err(e);
        }
    };
    let stderr = match pipes::connect_client(&pipe("err"), Direction::FromService, connect_timeout)
    {
        Ok(h) => h,
        Err(e) => {
            for h in [control, stdin, stdout] {
                pipes::close(h);
            }
            return Err(e);
        }
    };
    tr.mark("pipe-stdio");

    let reply = match pipes::read_msg(control) {
        Ok(r) => r,
        Err(e) => {
            for h in [control, stdin, stdout, stderr] {
                pipes::close(h);
            }
            return Err(e);
        }
    };
    tr.mark("settings-ok");
    if reply.msg_id != MSGID_OK {
        let text = reply
            .reader()
            .str()
            .unwrap_or_else(|| format!("unexpected message {}", reply.msg_id));
        for h in [control, stdin, stdout, stderr] {
            pipes::close(h);
        }
        return Err(PsexecRsError::PipeComm(text));
    }

    CTRL_HANDLE.store(control as isize, Ordering::Relaxed);

    // 起動確認（通常・切り離し共通）。STARTED / FAILED / 切断 のいずれかを待つ。
    let (started, oem_cp) = wait_started(control, 20);
    tr.mark("started");
    if started != 0 {
        CTRL_HANDLE.store(0, Ordering::Relaxed);
        for h in [control, stdin, stdout, stderr] {
            pipes::disconnect(h);
            pipes::close(h);
        }
        // 起動を確認できなかったので、クライアントが後始末する
        hlog!("[!] 起動を確認できませんでした（exit={}）", started);
        drop(guard);
        drop(session);
        let cap = Capture {
            err: log,
            ..Default::default()
        };
        return Ok(RunOutcome {
            code: started,
            cap,
            setup_ms,
            elapsed_ms: run_t0.elapsed().as_millis() as u64,
            clamped,
            effective_ms,
        });
    }

    if detach {
        // 切り離し: 起動確認だけして復帰する。後始末はサービス側が行う。
        guard.detach = true;
        CTRL_HANDLE.store(0, Ordering::Relaxed);
        for h in [control, stdin, stdout, stderr] {
            pipes::disconnect(h);
            pipes::close(h);
        }
        drop(guard);
        drop(session);
        crate::log_info!(
            "[i] -d: submitted host={} service={} ms={}",
            host,
            name,
            run_t0.elapsed().as_millis()
        );
        let cap = Capture {
            err: log,
            ..Default::default()
        };
        return Ok(RunOutcome {
            code: 0,
            cap,
            setup_ms,
            elapsed_ms: run_t0.elapsed().as_millis() as u64,
            clamped,
            effective_ms,
        });
    }

    // stdout / stderr は別々に符号化を判定する（サービスの OEM CP は補助）。
    let (code, mut cap) = relay(
        control,
        stdin,
        stdout,
        stderr,
        host,
        opts.encoding,
        oem_cp,
        capture,
        capture_console,
        forward_stdin,
    );
    tr.total("relay");

    // 0xC0000142 = STATUS_DLL_INIT_FAILED。deny-only トークンがデスクトップに
    // 接続できないときなどに出る。生の NTSTATUS だけでは分からないので助言を足す。
    if code == (0xC000_0142u32 as i32) {
        hlog!("[!] 子が DLL 初期化に失敗しました（0xC0000142）。-l を使う場合は -i を併用してください");
    }

    tr.mark("relay-done");
    CTRL_HANDLE.store(0, Ordering::Relaxed);
    for h in [control, stdin, stdout, stderr] {
        pipes::disconnect(h);
        pipes::close(h);
    }
    tr.mark("pipes-closed");
    drop(guard);
    tr.mark("guard-drop");
    drop(session);
    tr.total("done");
    // run_host 自身のメッセージを子の stderr の前に置く。
    if !log.is_empty() {
        let mut merged = if capture_console {
            crate::terminal::encode_decoded_for_console(&log)
        } else {
            log
        };
        merged.extend_from_slice(&cap.err);
        cap.err = merged;
    }
    // Ctrl-C で止めた場合は子の終了コードではなく -11 を返す。
    let final_code = if INTERRUPTED.load(Ordering::Relaxed) {
        crate::error::EXIT_INTERRUPTED
    } else {
        code
    };
    Ok(RunOutcome {
        code: final_code,
        cap,
        setup_ms,
        elapsed_ms: run_t0.elapsed().as_millis() as u64,
        clamped,
        effective_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_exe_name_filter_excludes_app_copies() {
        assert!(is_service_exe_name("psexec_rs_deadbeef.exe"));
        assert!(is_service_exe_name("psexec_rs_d_deadbeef.exe"));
        assert!(!is_service_exe_name("psexec_rs_12345678_cmd.exe"));
        assert!(!is_service_exe_name("psexec_rs_orphanunk03.exe"));
    }

    #[test]
    fn test_normalize_hosts_sorts_and_dedupes() {
        let raw = vec!["B", "a", "DOMAIN", "", "A", "a"]
            .into_iter()
            .map(String::from)
            .collect();
        // 空文字とドメイン名自身（大文字小文字を問わず）を除き、昇順・重複排除
        assert_eq!(normalize_hosts(raw, "DOMAIN"), vec!["A", "B", "a"]);
    }

    #[test]
    fn known_path_is_under_programdata() {
        assert_eq!(
            known_path("\\\\srv01"),
            "\\\\srv01\\C$\\ProgramData\\psexec_rs\\known.txt"
        );
    }
}
