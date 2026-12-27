// SPDX-License-Identifier: MIT OR Apache-2.0
use std::io::IsTerminal;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::DeleteFileW;
use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::Services::SC_HANDLE;

use crate::cli::RunOptions;
use crate::error::{PsexecRsError, Result, EXIT_PIPE_COMM};
use crate::pipes;
use crate::proto::{
    RemMsg, MSGID_EXIT_CODE, MSGID_FAILED, MSGID_INFO, MSGID_STARTED, MSGID_STOP, MSGID_WARNING,
};
use crate::scm;
use crate::win::{self, Wide};

use super::{capture_append, capture_finish, Capture, CTRL_HANDLE, INTERRUPTED};

const HINT_EXE_MISSING: &str = "転送ファイルが見つかりません（AV 隔離の可能性）";
const HINT_EXE_START_FAIL: &str = "起動直後に終了しました（依存 DLL 不在などの可能性）";

/// サービスとリモート exe の後始末を保証する。
pub(super) struct Guard {
    pub(super) host: String,
    pub(super) name: String,
    pub(super) service: SC_HANDLE,
    pub(super) copied: bool,
    pub(super) detach: bool,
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
pub(super) fn attach_start_service_context(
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
pub(super) fn log_error_hint(host: &str, e: &PsexecRsError) {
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

/// 子へ渡す stdin パイプ。中継スレッドと relay 本体の双方から一度だけ閉じ、
/// ローカル stdin の EOF を子へ伝える（二重 close を防ぐ）。
struct StdinPipe {
    // HANDLE は Send/Sync でないため isize に落として共有する。
    handle: isize,
    closed: Mutex<bool>,
}

impl StdinPipe {
    fn new(handle: HANDLE) -> Arc<Self> {
        Arc::new(Self {
            handle: handle as isize,
            closed: Mutex::new(false),
        })
    }

    /// 閉じられていなければ書く。false なら中継を終了する。
    fn write(&self, buf: &[u8]) -> bool {
        let closed = self.closed.lock().unwrap_or_else(|e| e.into_inner());
        if *closed {
            return false;
        }
        pipes::write_raw(self.handle as HANDLE, buf).is_ok()
    }

    fn close(&self) {
        let mut closed = self.closed.lock().unwrap_or_else(|e| e.into_inner());
        if !*closed {
            *closed = true;
            pipes::close(self.handle as HANDLE);
        }
    }
}

/// `-stdin` / `-stdout` / `-stderr` で開いたローカルファイル。
struct RedirectTarget {
    file: std::fs::File,
    path: String,
}

/// リダイレクト先。`-d`（切り離し）や `capture` 実行では空のまま使う。
#[derive(Default)]
pub(super) struct RedirectIo {
    stdin: Option<RedirectTarget>,
    stdout: Option<RedirectTarget>,
    stderr: Option<RedirectTarget>,
}

/// 実行前にリダイレクト先を開く。stdin は読み取り専用、stdout/stderr は
/// 書き込み用に開くが、切り詰めは [RedirectIo::truncate_outputs] まで行わない。
pub(super) fn open_redirects(opts: &RunOptions) -> Result<RedirectIo> {
    let paths = [
        opts.redirect_stdin.as_deref(),
        opts.redirect_stdout.as_deref(),
        opts.redirect_stderr.as_deref(),
    ];
    for i in 0..paths.len() {
        for j in (i + 1)..paths.len() {
            if let (Some(a), Some(b)) = (paths[i], paths[j]) {
                if a.eq_ignore_ascii_case(b) {
                    return Err(PsexecRsError::Args(
                        "-stdin/-stdout/-stderr に同じファイルは指定できません".into(),
                    ));
                }
            }
        }
    }
    Ok(RedirectIo {
        stdin: open_redirect(paths[0], "-stdin", false)?,
        stdout: open_redirect(paths[1], "-stdout", true)?,
        stderr: open_redirect(paths[2], "-stderr", true)?,
    })
}

impl RedirectIo {
    /// stdout/stderr を実際に切り詰める。接続・起動が完了してから呼ぶ。
    pub(super) fn truncate_outputs(&mut self) -> Result<()> {
        if let Some(t) = self.stdout.as_mut() {
            if let Err(e) = t.file.set_len(0) {
                return Err(PsexecRsError::Args(format!("-stdout {}: {}", t.path, e)));
            }
        }
        if let Some(t) = self.stderr.as_mut() {
            if let Err(e) = t.file.set_len(0) {
                return Err(PsexecRsError::Args(format!("-stderr {}: {}", t.path, e)));
            }
        }
        Ok(())
    }
}

fn open_redirect(path: Option<&str>, flag: &str, create: bool) -> Result<Option<RedirectTarget>> {
    let Some(path) = path else {
        return Ok(None);
    };
    let file = if create {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
    } else {
        std::fs::File::open(path)
    };
    file.map(|file| {
        Some(RedirectTarget {
            file,
            path: path.to_string(),
        })
    })
    .map_err(|e| PsexecRsError::Args(format!("{} {}: {}", flag, path, e)))
}

/// 子の stdio をコンソールと中継し、終了コードを受け取る。
/// stdout / stderr は別々の `Decoder` で符号化を判定する。
// 引数は Win32 ハンドルと中継フラグを直接受け取る。構造体にまとめると
// 呼び出し側で組み立てが増えるだけなので引数のままにする。
#[allow(clippy::too_many_arguments)]
pub(super) fn relay(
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
    redirects: RedirectIo,
) -> (i32, Capture) {
    let RedirectIo {
        stdin: redirect_in,
        stdout: redirect_out,
        stderr: redirect_err,
    } = redirects;
    // HANDLE は Send でないため isize に落としてスレッドへ渡す。
    let in_h = win::std_handle(STD_INPUT_HANDLE) as isize;
    let out_h = win::std_handle(STD_OUTPUT_HANDLE) as isize;
    let err_h = win::std_handle(STD_ERROR_HANDLE) as isize;
    let stdin_pipe = StdinPipe::new(stdin);
    let stdout_v = stdout as isize;
    let stderr_v = stderr as isize;
    // 子出力の出力先がコンソールかどうか。非 TTY（リダイレクト）では UTF-8 に揃える。
    let out_tty = std::io::stdout().is_terminal();
    let err_tty = std::io::stderr().is_terminal();

    // MCP の in-process 実行では STDIN が JSON-RPC チャネルなので中継しない
    // （読むとプロトコルを奪う）。CLI 実行のときだけ中継する。
    let t_in = if let Some(RedirectTarget { mut file, path }) = redirect_in {
        let stdin_pipe = Arc::clone(&stdin_pipe);
        Some(std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = [0u8; 8192];
            loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if !stdin_pipe.write(&buf[..n]) {
                            break;
                        }
                    }
                    Err(e) => {
                        crate::log_warn!("[!] -stdin {}: {}", path, e);
                        break;
                    }
                }
            }
            // EOF を子へ伝えるため、クライアント側の stdin パイプを閉じる。
            stdin_pipe.close();
        }))
    } else if forward_stdin {
        let stdin_pipe = Arc::clone(&stdin_pipe);
        Some(std::thread::spawn(move || {
            let in_h = in_h as HANDLE;
            let mut buf = [0u8; 4096];
            loop {
                match pipes::read_raw(in_h, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if !stdin_pipe.write(&buf[..n]) {
                            break;
                        }
                    }
                }
            }
            // ローカル stdin の EOF を子へ伝える（これがないと子が待ち続ける）。
            stdin_pipe.close();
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
            if let Some(RedirectTarget { mut file, path }) = redirect_out {
                use std::io::Write;
                let mut warned = false;
                loop {
                    match pipes::read_raw(stdout, &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Err(e) = file.write_all(&buf[..n]) {
                                if !warned {
                                    crate::log_warn!("[!] -stdout {}: {}", path, e);
                                    warned = true;
                                }
                            }
                        }
                    }
                }
                let _ = file.flush();
                return (Vec::new(), false);
            }
            let mut writer =
                crate::terminal::ChildWriter::new(out_h as isize, mode, oem_cp, out_tty);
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
            let mut enc = crate::terminal::ChildEncoder::new(mode, oem_cp, out_tty);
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
            if let Some(RedirectTarget { mut file, path }) = redirect_err {
                use std::io::Write;
                let mut warned = false;
                loop {
                    match pipes::read_raw(stderr, &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Err(e) = file.write_all(&buf[..n]) {
                                if !warned {
                                    crate::log_warn!("[!] -stderr {}: {}", path, e);
                                    warned = true;
                                }
                            }
                        }
                    }
                }
                let _ = file.flush();
                return (Vec::new(), false);
            }
            let mut writer =
                crate::terminal::ChildWriter::new(err_h as isize, mode, oem_cp, err_tty);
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
            let mut enc = crate::terminal::ChildEncoder::new(mode, oem_cp, err_tty);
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
    for h in [stdout, stderr] {
        pipes::disconnect(h);
    }
    stdin_pipe.close();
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
            ctrl_err = crate::terminal::encode_local_text(&ctrl_err);
        }
        ctrl_err.extend_from_slice(&cap.err);
        cap.err = ctrl_err;
    }
    (code, cap)
}

/// 起動確認の STARTED を待つ。戻り値は `(終了コード, OEM コードページ)`。
/// 成功時は `(0, cp)`。timeout_secs を超えたら `(EXIT_PIPE_COMM, 0)`。
/// FAILED を受けたらサービスが送ってきたエラーコードをそのまま返す。
/// `capture` 中はサービスからの WARNING/INFO/FAILED を stdout/stderr へ直接出さず
/// `log` に溜め、呼び出し側でホストごとのブロックにまとめる。
pub(super) fn wait_started(
    control: HANDLE,
    timeout_secs: u64,
    capture: bool,
    log: &mut Vec<u8>,
) -> (i32, u32) {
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
                let text = r.str().unwrap_or_default();
                if capture {
                    log.extend_from_slice(format!("[!] {}\n", text).as_bytes());
                } else {
                    crate::log_error!("[!] {}", text);
                }
                return (code, 0);
            }
            Ok(m) if m.msg_id == MSGID_WARNING => {
                let text = m.reader().str().unwrap_or_default();
                if capture {
                    log.extend_from_slice(format!("[!] {}\n", text).as_bytes());
                } else {
                    crate::log_warn!("[!] {}", text);
                }
                continue;
            }
            Ok(m) if m.msg_id == MSGID_INFO => {
                let text = m.reader().str().unwrap_or_default();
                if capture {
                    log.extend_from_slice(format!("[info] {}\n", text).as_bytes());
                } else {
                    crate::log_info!("[info] {}", text);
                }
                continue;
            }
            Ok(_) => continue,
            Err(_) => return (EXIT_PIPE_COMM, 0),
        }
    }
}

/// `PSEXEC_RS_TRACE` が非空なら、区間ごとの経過ミリ秒を stderr に出す。
/// 形式: `[trace] stage=<name> ms=<delta>`（最終行のみ ` total=<total>` 付き）。
pub(super) struct Trace {
    enabled: bool,
    prev: std::time::Instant,
    start: std::time::Instant,
}

impl Trace {
    pub(super) fn new() -> Self {
        let now = std::time::Instant::now();
        let enabled = crate::log::enabled(crate::log::Level::Trace);
        Self {
            enabled,
            prev: now,
            start: now,
        }
    }

    pub(super) fn mark(&mut self, stage: &str) {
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

    pub(super) fn total(&mut self, stage: &str) {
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
    pub(super) fn mark_sweep(&mut self, stage: &str, sweep_ms: u128, failed: bool) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::RunOptions;
    use crate::encoding::EncMode;
    use crate::settings::Settings;

    fn test_opts(stdout: Option<&str>, stderr: Option<&str>) -> RunOptions {
        RunOptions {
            hosts: vec!["127.0.0.1".to_string()],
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
            redirect_stdout: stdout.map(String::from),
            redirect_stderr: stderr.map(String::from),
            dry_run: false,
            parallel: 1,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn open_redirects_does_not_truncate_existing_file_if_other_path_fails() {
        let dir = std::env::temp_dir().join(format!(
            "psexec_redirect_test_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.txt");
        std::fs::write(&out, b"keep").unwrap();
        let bad = dir.join("missing_subdir").join("err.txt");
        let opts = test_opts(Some(&out.to_string_lossy()), Some(&bad.to_string_lossy()));
        let r = open_redirects(&opts);
        assert!(r.is_err());
        let content = std::fs::read(&out).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(content, b"keep", "既存の stdout ファイルが切り詰められた");
    }
}
