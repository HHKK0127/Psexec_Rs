use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Duration;

use zeroize::Zeroizing;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::DeleteFileW;
use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::Services::SC_HANDLE;

use crate::cli::RunOptions;
use crate::consts::{PIPE_PREFIX, SERVICE_PREFIX};
use crate::error::{PsexecRsError, Result, EXIT_INTERNAL, EXIT_PIPE_COMM};
use crate::pipes::{self, Direction};
use crate::proto::{RemMsg, MSGID_EXIT_CODE, MSGID_FAILED, MSGID_OK, MSGID_STARTED, MSGID_STOP, MSGID_WARNING};
use crate::scm::{self, Scm};
use crate::share;
use crate::win::{self, Wide};

static CTRL_HANDLE: AtomicIsize = AtomicIsize::new(0);
/// Ctrl-C を受けた。複数ホストの残りを打ち切るために使う。
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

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

/// パスワードを1回だけ解決する（`-p` > `-p@` > 環境変数 > プロンプト）。
/// 返り値は `Zeroizing` で、drop 時にゼロ化される。
fn resolve_password(opts: &RunOptions) -> Result<Option<Zeroizing<String>>> {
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
        return Ok(Some(Zeroizing::new(prompt_password()?)));
    }
    Ok(None)
}

fn prompt_password() -> Result<String> {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
    };
    let h = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut mode = 0u32;
    let is_console = !h.is_null() && unsafe { GetConsoleMode(h, &mut mode) } != 0;

    eprint!("Password: ");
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
        eprintln!();
    }
    r.map_err(|e| PsexecRsError::Args(format!("password input: {}", e)))?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

pub fn run(opts: &RunOptions) -> i32 {
    if !win::is_admin() {
        eprintln!("[!] 管理者権限で実行してください");
        return EXIT_INTERNAL;
    }

    // ホストごとにプロンプトが出ないよう、ここで1回だけ解決する。
    let password = match resolve_password(opts) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[!] {}", e);
            return e.code();
        }
    };

    let local_exe = match win::module_path() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[!] {}", e);
            return e.code();
        }
    };

    let hosts: Vec<String> = if opts.hosts.iter().any(|h| h.trim_start_matches('\\') == "*") {
        match enumerate_hosts() {
            Ok(list) => {
                eprintln!("[*] {} 台", list.len());
                if list.len() > 50 {
                    eprintln!(
                        "[!] 台数が多いため -n の指定を推奨します（1 台あたり最大 50 秒かかる場合があります）"
                    );
                }
                if opts.probe_timeout.is_none() {
                    eprintln!("[!] -n 未指定: 到達不能ホストで待たされるため -n の指定を推奨します");
                }
                list
            }
            Err(e) => {
                eprintln!("[!] {}", e);
                return e.code();
            }
        }
    } else {
        opts.hosts.clone()
    };

    let mut code = 0;
    for host in &hosts {
        if INTERRUPTED.load(Ordering::Relaxed) {
            eprintln!("[!] Ctrl-C: 残りのホストをスキップします");
            break;
        }
        let host = host.trim_start_matches('\\');
        println!("=== {} ===", host);
        match run_host(opts, host, &local_exe, password.as_ref().map(|z| z.as_str())) {
            Ok(c) => {
                if c != 0 {
                    code = c;
                }
            }
            Err(e) => {
                eprintln!("[!] {}: {}", host, e);
                code = e.code();
            }
        }
    }
    code
}

/// `\\*` 用にドメイン内のコンピュータ名を列挙する（昇順・重複排除）。
/// ドメイン非参加・列挙失敗・0 件は Args エラー（-2）。
fn enumerate_hosts() -> Result<Vec<String>> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        NetApiBufferFree, NetGetJoinInformation, NetServerEnum, NetSetupDomainName,
        MAX_PREFERRED_LENGTH, NERR_Success, SERVER_INFO_101, SV_TYPE_SERVER, SV_TYPE_WORKSTATION,
    };

    unsafe {
        // 参加状態を確認する。ワークグループでは列挙しない。
        let mut name_buf: *mut u16 = std::ptr::null_mut();
        let mut join: i32 = 0;
        if NetGetJoinInformation(std::ptr::null(), &mut name_buf, &mut join) != NERR_Success {
            return Err(PsexecRsError::Args(
                "参加状態を取得できません。\\\\* は使えません".into(),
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
            return Err(PsexecRsError::Args(
                "ドメインに参加していません。\\\\* は使えません".into(),
            ));
        }

        let domain_w = Wide::new(&domain);
        let servertype = SV_TYPE_SERVER | SV_TYPE_WORKSTATION;
        let mut names: Vec<String> = Vec::new();
        // MAX_PREFERRED_LENGTH は「必要なだけ確保」の意味なので通常は 1 回で返る。
        // ERROR_MORE_DATA のときだけ倍にして最大 3 回試す。
        let mut prefmax: u32 = MAX_PREFERRED_LENGTH;
        for attempt in 0..3 {
            let mut buf: *mut u8 = std::ptr::null_mut();
            let mut read: u32 = 0;
            let mut total: u32 = 0;
            let rc = NetServerEnum(
                std::ptr::null(), 101, &mut buf, prefmax, &mut read, &mut total,
                servertype, domain_w.pcwstr(), std::ptr::null_mut(),
            );
            if rc == NERR_Success {
                let arr = buf as *const SERVER_INFO_101;
                for i in 0..read as usize {
                    let e = &*arr.add(i);
                    if e.sv101_name.is_null() {
                        continue;
                    }
                    names.push(win::from_wide_ptr(e.sv101_name));
                }
                NetApiBufferFree(buf as *const c_void);
                break;
            }
            NetApiBufferFree(buf as *const c_void);
            if rc == ERROR_MORE_DATA && attempt < 2 {
                prefmax = prefmax.saturating_mul(2);
                continue;
            }
            return Err(PsexecRsError::Args(
                "コンピュータを列挙できませんでした。\\\\* は使えません".into(),
            ));
        }

        let names = normalize_hosts(names, &domain);
        if names.is_empty() {
            return Err(PsexecRsError::Args("列挙できませんでした".into()));
        }
        Ok(names)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_hosts_sorts_and_dedupes() {
        let raw = vec!["B", "a", "DOMAIN", "", "A", "a"]
            .into_iter()
            .map(String::from)
            .collect();
        // 空文字とドメイン名自身（大文字小文字を問わず）を除き、昇順・重複排除
        assert_eq!(normalize_hosts(raw, "DOMAIN"), vec!["A", "B", "a"]);
    }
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
        if self.detach {
            // 切り離し時はサービスと exe をサービス自身が後始末する
            return;
        }
        if !self.service.is_null() {
            for _ in 0..25 {
                if scm::stop(self.service, 5_000).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            // 起動前に失敗した場合など、削除マークが未付与なら付ける
            scm::mark_delete(self.service);
            scm::close(self.service);
        }
        if self.copied {
            let w = Wide::new(&format!("\\\\{}\\ADMIN$\\{}.exe", self.host, self.name));
            unsafe {
                DeleteFileW(w.pcwstr());
            }
        }
    }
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
fn relay(control: HANDLE, stdin: HANDLE, stdout: HANDLE, stderr: HANDLE) -> i32 {
    // HANDLE は Send でないため isize に落としてスレッドへ渡す。
    let in_h = win::std_handle(STD_INPUT_HANDLE) as isize;
    let out_h = win::std_handle(STD_OUTPUT_HANDLE) as isize;
    let err_h = win::std_handle(STD_ERROR_HANDLE) as isize;
    let stdin_v = stdin as isize;
    let stdout_v = stdout as isize;
    let stderr_v = stderr as isize;

    let t_in = std::thread::spawn(move || {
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
    });
    let t_out = std::thread::spawn(move || {
        let stdout = stdout_v as HANDLE;
        let out_h = out_h as HANDLE;
        let mut buf = [0u8; 8192];
        loop {
            match pipes::read_raw(stdout, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let _ = pipes::write_raw(out_h, &buf[..n]);
                }
            }
        }
    });
    let t_err = std::thread::spawn(move || {
        let stderr = stderr_v as HANDLE;
        let err_h = err_h as HANDLE;
        let mut buf = [0u8; 8192];
        loop {
            match pipes::read_raw(stderr, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let _ = pipes::write_raw(err_h, &buf[..n]);
                }
            }
        }
    });

    let code = loop {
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
                eprintln!("[!] {}", r.str().unwrap_or_default());
                break code;
            }
            Ok(m) if m.msg_id == MSGID_WARNING => {
                eprintln!("[!] {}", m.reader().str().unwrap_or_default());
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
    let _ = t_out.join();
    let _ = t_err.join();
    code
}

/// 切り離し起動の STARTED を待つ。timeout_secs を超えたら EXIT_PIPE_COMM。
/// FAILED を受けたらサービスが送ってきたエラーコードをそのまま返す。
fn wait_started(control: HANDLE, timeout_secs: u64) -> i32 {
    let deadline = std::time::Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        match pipes::peek_available(control) {
            None => return EXIT_PIPE_COMM,
            Some(0) => {
                if std::time::Instant::now() >= deadline {
                    // STARTED が来ない = サービスと通信不能
                    return EXIT_PIPE_COMM;
                }
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            Some(_) => {}
        }
        match pipes::read_msg(control) {
            Ok(m) if m.msg_id == MSGID_STARTED => return 0,
            Ok(m) if m.msg_id == MSGID_FAILED => {
                let mut r = m.reader();
                let code = r.u32().unwrap_or(0) as i32;
                eprintln!("[!] {}", r.str().unwrap_or_default());
                return code;
            }
            Ok(m) if m.msg_id == MSGID_WARNING => {
                eprintln!("[!] {}", m.reader().str().unwrap_or_default());
                continue;
            }
            Ok(_) => continue,
            Err(_) => return EXIT_PIPE_COMM,
        }
    }
}

fn run_host(
    opts: &RunOptions,
    host: &str,
    local_exe: &PathBuf,
    password: Option<&str>,
) -> Result<i32> {
    let mut settings = opts.settings.clone();
    let suffix = rand_suffix();
    let detach = settings.detach;
    let name = opts
        .service_name_override
        .clone()
        .unwrap_or_else(|| {
            if detach {
                format!("{}d_{}", SERVICE_PREFIX, suffix)
            } else {
                format!("{}{}", SERVICE_PREFIX, suffix)
            }
        });
    let base = format!("{}{}", PIPE_PREFIX, suffix);

    // -n 指定時は TCP 445 を事前にプローブし、到達不能を早く落とす
    if let Some(n) = opts.probe_timeout {
        share::probe_smb(host, n)?;
    }
    let session = share::open(host, opts.user.as_deref(), password)?;

    if !settings.copy_files.is_empty() {
        let src = opts.copy_source.clone().unwrap_or_else(|| settings.app.clone());
        let local = std::path::Path::new(&src)
            .canonicalize()
            .map_err(|e| PsexecRsError::Args(format!("-c {}: {}", src, e)))?;
        let base = local
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| PsexecRsError::Args("-c: invalid copy source".into()))?;
        let remote_name = format!("{}{}_{}", SERVICE_PREFIX, fnv8(&local.to_string_lossy()), base);
        let (path, copied) =
            session.copy_app(&local, &remote_name, opts.copy_force, opts.copy_version)?;
        settings.app = path;
        eprintln!(
            "[+] -c: {} -> {} ({})",
            src,
            settings.app,
            if copied { "copied" } else { "reused" }
        );
    }

    let exe_name = format!("{}.exe", name);
    let remote_exe = session.copy_to_windows_dir(local_exe, &exe_name)?;

    let mut guard = Guard {
        host: host.to_string(),
        name: name.clone(),
        service: std::ptr::null_mut(),
        copied: true,
        detach,
    };

    let scm = Scm::connect(Some(host))?;

    // 死んだ親 PID を持つ自ツールの残骸を先に掃除する。
    scm::sweep_orphans(Some(host));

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

    let bin_path = format!(
        "\"{}\" -service -name {} -pipe {} -parent {}{}",
        remote_exe,
        name,
        base,
        std::process::id(),
        if detach { " -detach" } else { "" }
    );

    let service = scm::create(&scm, &name, &bin_path, account)?;
    guard.service = service;
    scm::start(service)?;
    scm::mark_delete(service);

    let connect_timeout = Duration::from_secs(opts.connect_timeout_secs as u64);
    let pipe = |s: &str| format!("\\\\{}\\pipe\\{}-{}", host, base, s);

    let control = pipes::connect_client(&pipe("ctl"), Direction::Duplex, connect_timeout)?;
    pipes::write_msg(control, &settings.to_msg(std::process::id()))?;

    let stdin = pipes::connect_client(&pipe("in"), Direction::ToService, connect_timeout)?;
    let stdout = pipes::connect_client(&pipe("out"), Direction::FromService, connect_timeout)?;
    let stderr = pipes::connect_client(&pipe("err"), Direction::FromService, connect_timeout)?;

    let reply = pipes::read_msg(control)?;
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
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_ctrl), 1);
    }

    // 起動確認（通常・切り離し共通）。STARTED / FAILED / 切断 のいずれかを待つ。
    let started = wait_started(control, 20);
    if started != 0 {
        for h in [control, stdin, stdout, stderr] {
            pipes::disconnect(h);
            pipes::close(h);
        }
        // 起動を確認できなかったので、クライアントが後始末する
        eprintln!("[!] 起動を確認できませんでした（exit={}）", started);
        guard.detach = false;
        drop(guard);
        drop(session);
        return Ok(started);
    }

    if detach {
        // 切り離し: 起動確認だけして復帰する。後始末はサービス側が行う。
        for h in [control, stdin, stdout, stderr] {
            pipes::disconnect(h);
            pipes::close(h);
        }
        drop(guard);
        drop(session);
        return Ok(0);
    }

    let code = relay(control, stdin, stdout, stderr);

    for h in [control, stdin, stdout, stderr] {
        pipes::disconnect(h);
        pipes::close(h);
    }
    drop(guard);
    drop(session);
    Ok(code)
}
