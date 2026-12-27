// SPDX-License-Identifier: MIT OR Apache-2.0
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HANDLE;

use crate::cli::RunOptions;
use crate::consts::{PIPE_PREFIX, SERVICE_PREFIX};
use crate::error::{PsexecRsError, Result};
use crate::pipe_auth;
use crate::pipes::{self, Direction};
use crate::proto::{RemMsg, MSGID_CHALLENGE, MSGID_HELLO, MSGID_OK};
use crate::scm::{self, Scm};
use crate::share;

use super::relay::{
    attach_start_service_context, open_redirects, relay, wait_started, Guard, RedirectIo, Trace,
};
use super::sweep::{
    append_known_service, known_root, now_filetime, program_data_root, read_known, safe_known_name,
    sweep_known_exe, sweep_old_files, sweep_orphan_service_exes, write_known, KnownExeOutcome,
};
use super::{fnv8, rand_suffix, Capture, CTRL_HANDLE, INTERRUPTED};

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
pub(super) struct RunOutcome {
    pub(super) code: i32,
    pub(super) cap: Capture,
    pub(super) setup_ms: u64,
    pub(super) elapsed_ms: u64,
    pub(super) clamped: bool,
    pub(super) effective_ms: u64,
}

/// 使い捨ての認証鍵ファイルを、run_host のどの終了経路でも消すためのガード。
struct RemoteKeyCleanup {
    path: String,
}

impl Drop for RemoteKeyCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// サービスが PROGRAMDATA 配下に書いた認証鍵を SMB 越しに読む。
/// 書き込み直後の可視性を考慮して、存在しない場合だけ短時間リトライする。
fn read_auth_secret(path: &str) -> Result<zeroize::Zeroizing<[u8; pipe_auth::SECRET_LEN]>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::read(path) {
            Ok(bytes) if bytes.len() == pipe_auth::SECRET_LEN => {
                let mut secret = [0u8; pipe_auth::SECRET_LEN];
                secret.copy_from_slice(&bytes);
                return Ok(zeroize::Zeroizing::new(secret));
            }
            Ok(bytes) => {
                return Err(PsexecRsError::PipeComm(format!(
                    "auth secret has invalid length: {}",
                    bytes.len()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                return Err(PsexecRsError::PipeComm(format!(
                    "auth secret read failed: {}",
                    e
                )));
            }
        }
    }
}

/// FromService ストリームの先頭タグを timeout 以内に検証する。
fn verify_stream_tag(
    h: HANDLE,
    expected: &[u8; pipe_auth::STREAM_TAG_LEN],
    timeout: Duration,
) -> Result<()> {
    let mut got = [0u8; pipe_auth::STREAM_TAG_LEN];
    pipes::read_exact_timeout(h, &mut got, timeout)?;
    if !pipe_auth::ct_eq(&got, expected) {
        return Err(PsexecRsError::PipeComm(
            "stream authentication failed".into(),
        ));
    }
    Ok(())
}

// opts / host / exe / 実行フラグは呼び出し元から直接渡す。構造体化すると
// run / execute / parallel の各経路で組み立てが重複するため引数のままにする。
#[allow(clippy::too_many_arguments)]
pub(super) fn run_host(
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
    // リダイレクトはクライアント側のローカルファイル。切り離しや捕捉実行では使わない。
    let mut redirects = if detach || capture {
        RedirectIo::default()
    } else {
        open_redirects(opts)?
    };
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
    // known.txt は ADMIN$ の実パスからシステムドライブを求める。取得失敗時は
    // 従来どおり C を仮定し、後段のコピー処理で本来のエラーコードを返させる。
    let (known_base, key_local, key_unc) = match session.admin_dir() {
        Ok(dir) => {
            let unc_root = known_root(host, &dir);
            let local_root = program_data_root(&dir);
            let key_name = format!("auth-{}.key", suffix);
            (
                unc_root.clone(),
                format!("{}\\{}", local_root, key_name),
                format!("{}\\{}", unc_root, key_name),
            )
        }
        Err(e) => {
            crate::log_debug!("[debug] known.txt: ADMIN$ real path lookup failed: {}", e);
            let unc_root = known_root(host, "C:\\Windows");
            let local_root = program_data_root("C:\\Windows");
            let key_name = format!("auth-{}.key", suffix);
            (
                unc_root.clone(),
                format!("{}\\{}", local_root, key_name),
                format!("{}\\{}", unc_root, key_name),
            )
        }
    };
    let _key_cleanup = RemoteKeyCleanup {
        path: key_unc.clone(),
    };
    tr.mark("admin-dir");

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
        let known_thread = known_base.clone();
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
                        read_known(&known_thread)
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
    let key_arg = crate::cli::quote_windows_arg(&key_local);
    let bin_path = format!(
        "\"{}\" -service -name {} -pipe {} -key {}{}{}",
        remote_exe,
        name_arg,
        base,
        key_arg,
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
        Some(names) => write_known(&known_base, &names),
        None => {
            // sweep しなかった / 失敗した場合も、サービス作成成功後の追記は行う。
            append_known_service(&known_base, &name);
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
    let secret = match read_auth_secret(&key_unc) {
        Ok(s) => s,
        Err(e) => {
            pipes::close(control);
            return Err(e);
        }
    };
    let nonce = pipe_auth::random_bytes();
    let mut hello = RemMsg::new(MSGID_HELLO, 0);
    hello
        .writer()
        .raw(&pipe_auth::hello_payload(&secret, &nonce));
    if let Err(e) = pipes::write_msg(control, &hello) {
        pipes::close(control);
        return Err(e);
    }
    let challenge = match pipes::read_msg(control) {
        Ok(r) => r,
        Err(e) => {
            pipes::close(control);
            return Err(e);
        }
    };
    if challenge.msg_id != MSGID_CHALLENGE
        || !pipe_auth::verify_challenge(&secret, &nonce, challenge.payload())
    {
        pipes::close(control);
        return Err(PsexecRsError::PipeComm(
            "service authentication failed".into(),
        ));
    }
    tr.mark("auth-ok");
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
    if let Err(e) = verify_stream_tag(
        stdout,
        &pipe_auth::stream_tag(&secret, pipe_auth::STREAM_OUT),
        connect_timeout,
    ) {
        pipes::close(control);
        pipes::close(stdin);
        pipes::close(stdout);
        return Err(e);
    }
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
    if let Err(e) = verify_stream_tag(
        stderr,
        &pipe_auth::stream_tag(&secret, pipe_auth::STREAM_ERR),
        connect_timeout,
    ) {
        for h in [control, stdin, stdout, stderr] {
            pipes::close(h);
        }
        return Err(e);
    }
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
    let (started, oem_cp) = wait_started(control, 20, capture, &mut log);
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
            err: if capture_console {
                crate::terminal::encode_local_text(&log)
            } else {
                log
            },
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
            err: if capture_console {
                crate::terminal::encode_local_text(&log)
            } else {
                log
            },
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

    // 接続・起動まで成功したので、ここで初めて出力ファイルを切り詰める。
    if let Err(e) = redirects.truncate_outputs() {
        CTRL_HANDLE.store(0, Ordering::Relaxed);
        for h in [control, stdin, stdout, stderr] {
            pipes::disconnect(h);
            pipes::close(h);
        }
        drop(guard);
        drop(session);
        return Err(e);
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
        redirects,
    );
    tr.total("relay");

    // 0xC0000142 = STATUS_DLL_INIT_FAILED。deny-only トークンがデスクトップに
    // 接続できないときなどに出る。生の NTSTATUS だけでは分からないので助言を足す。
    if code == (0xC000_0142u32 as i32) {
        hlog!("[!] 子が DLL 初期化に失敗しました（0xC0000142）。-l を使う場合は -i を併用してください");
    }

    tr.mark("relay-done");
    CTRL_HANDLE.store(0, Ordering::Relaxed);
    for h in [control, stdout, stderr] {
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
            crate::terminal::encode_local_text(&log)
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
