//! Windows サービスマネージャ（SCM）操作（接続・サービス作成・起動・停止・列挙）。
//!
//! 公開関数は呼び出し側が管理する有効な SC_HANDLE を受け取る。`unsafe fn` にすると
//! 同じ前提を全呼び出し元の `unsafe` ブロックへ押し広げるだけで、実際の安全境界は
//! 変わらないため、このモジュールでは lint を許可する。
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_MORE_DATA, ERROR_SERVICE_ALREADY_RUNNING,
    ERROR_SERVICE_NOT_ACTIVE,
};
use windows_sys::Win32::Security::{
    ImpersonateLoggedOnUser, LogonUserW, RevertToSelf, LOGON32_LOGON_NEW_CREDENTIALS,
    LOGON32_PROVIDER_DEFAULT,
};
use windows_sys::Win32::Storage::FileSystem::DELETE;
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, CreateServiceW, DeleteService, EnumServicesStatusExW,
    OpenSCManagerW, OpenServiceW, QueryServiceConfigW, QueryServiceStatusEx, StartServiceW,
    ENUM_SERVICE_STATUS_PROCESSW, QUERY_SERVICE_CONFIGW, SC_ENUM_PROCESS_INFO, SC_HANDLE,
    SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE, SC_MANAGER_ENUMERATE_SERVICE,
    SC_STATUS_PROCESS_INFO, SERVICE_CONTROL_STOP, SERVICE_DEMAND_START, SERVICE_ERROR_IGNORE,
    SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_START, SERVICE_STATE_ALL, SERVICE_STATUS,
    SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOPPED, SERVICE_WIN32,
    SERVICE_WIN32_OWN_PROCESS,
};

use crate::consts::SERVICE_PREFIX;
use crate::error::{PsexecRsError, Result, EXIT_SERVICE_START};
use crate::win::{from_wide_ptr, Wide};
use std::collections::HashSet;
use std::net::{IpAddr, ToSocketAddrs};

fn bad(h: SC_HANDLE) -> bool {
    h.is_null()
}

pub struct Scm(SC_HANDLE);

/// リモート SCM 接続の間だけ `-u` の資格情報でスレッドを偽装する（Drop で復帰）。
struct Impersonation {
    token: windows_sys::Win32::Foundation::HANDLE,
}

impl Impersonation {
    fn logon(user: &str, pass: &str) -> Result<Self> {
        let (domain, name) = match user.split_once('\\') {
            Some((d, u)) => (Some(d), u),
            None => (None, user),
        };
        let name_w = Wide::new(name);
        let domain_w = domain.map(Wide::new);
        let pass_w = zeroize::Zeroizing::new(Wide::new(pass));
        let mut token: windows_sys::Win32::Foundation::HANDLE = std::ptr::null_mut();
        let ok = unsafe {
            LogonUserW(
                name_w.pcwstr(),
                domain_w
                    .as_ref()
                    .map(|w| w.pcwstr())
                    .unwrap_or(std::ptr::null()),
                pass_w.pcwstr(),
                LOGON32_LOGON_NEW_CREDENTIALS,
                LOGON32_PROVIDER_DEFAULT,
                &mut token,
            )
        };
        if ok == 0 {
            return Err(PsexecRsError::Auth(format!(
                "LogonUserW({}): {}",
                user,
                std::io::Error::from_raw_os_error(crate::win::last_error() as i32)
            )));
        }
        if unsafe { ImpersonateLoggedOnUser(token) } == 0 {
            let code = crate::win::last_error();
            unsafe {
                CloseHandle(token);
            }
            return Err(PsexecRsError::Auth(format!(
                "ImpersonateLoggedOnUser({}): {}",
                user,
                std::io::Error::from_raw_os_error(code as i32)
            )));
        }
        Ok(Self { token })
    }
}

impl Drop for Impersonation {
    fn drop(&mut self) {
        unsafe {
            RevertToSelf();
            CloseHandle(self.token);
        }
    }
}

/// このコンピューターの名前（NetBIOS / DNS ホスト / FQDN、重複排除・小文字）。
fn local_computer_names() -> Vec<String> {
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNameDnsFullyQualified, ComputerNameDnsHostname, GetComputerNameExW,
    };
    let mut out = Vec::new();
    for fmt in [ComputerNameDnsHostname, ComputerNameDnsFullyQualified] {
        let mut needed = 0u32;
        unsafe {
            GetComputerNameExW(fmt, std::ptr::null_mut(), &mut needed);
        }
        if needed == 0 {
            continue;
        }
        let mut buf = vec![0u16; needed as usize];
        let ok = unsafe { GetComputerNameExW(fmt, buf.as_mut_ptr(), &mut needed) };
        if ok != 0 && needed > 0 {
            let s = String::from_utf16_lossy(&buf[..needed as usize]);
            out.push(s.trim_end_matches('\0').to_ascii_lowercase());
        }
    }
    if let Ok(n) = std::env::var("COMPUTERNAME") {
        out.push(n.to_ascii_lowercase());
        if let Ok(d) = std::env::var("USERDNSDOMAIN") {
            if !d.is_empty() {
                out.push(format!("{}.{}", n, d).to_ascii_lowercase());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// 接続先が自分自身（ローカル SCM）か。ローカルでは -u の偽装を使わない。
fn is_local_host(host: &str) -> bool {
    let h = host
        .trim()
        .trim_start_matches('\\')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    if matches!(h.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]") {
        return true;
    }
    let names = local_computer_names();
    if names.contains(&h) {
        return true;
    }
    let ip_text = h
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&h);
    if let Ok(ip) = ip_text.parse::<IpAddr>() {
        if ip.is_loopback() {
            return true;
        }
        for n in &names {
            if let Ok(addrs) = (n.as_str(), 0u16).to_socket_addrs() {
                if addrs.into_iter().any(|a| a.ip() == ip) {
                    return true;
                }
            }
        }
    }
    false
}

impl Scm {
    /// リモート SCM に接続する。`-u` が指定されていれば、その資格情報で
    /// `LOGON32_LOGON_NEW_CREDENTIALS` のトークンを作って SCM 接続だけ偽装する
    /// （Windows のリモート SCM は SMB セッションではなく呼び出し元トークンで認証されるため）。
    pub fn connect(host: Option<&str>, user: Option<&str>, pass: Option<&str>) -> Result<Self> {
        let _imp = match (host, user, pass) {
            (Some(h), Some(u), Some(p)) if !is_local_host(h) => Some(Impersonation::logon(u, p)?),
            _ => None,
        };
        let w = host.map(Wide::new);
        let h = unsafe {
            OpenSCManagerW(
                w.as_ref().map(|w| w.pcwstr()).unwrap_or(std::ptr::null()),
                std::ptr::null(),
                SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE | SC_MANAGER_ENUMERATE_SERVICE,
            )
        };
        if bad(h) {
            return Err(PsexecRsError::win32_exit(
                "OpenSCManagerW",
                EXIT_SERVICE_START,
            ));
        }
        Ok(Self(h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_host_detection() {
        assert!(is_local_host("127.0.0.1"));
        assert!(is_local_host("127.0.0.2"));
        assert!(is_local_host("\\\\localhost"));
        assert!(is_local_host("localhost."));
        assert!(is_local_host("::1"));
        let names = local_computer_names();
        assert!(!names.is_empty(), "local computer names must not be empty");
        for n in &names {
            assert!(is_local_host(n), "local name {n} must be detected");
            assert!(
                is_local_host(&format!("\\\\{}", n.to_uppercase())),
                "UNC local name {} must be detected",
                n
            );
        }
        assert!(!is_local_host("KAI-BALDUR"));
    }
}

impl Drop for Scm {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

impl Scm {
    /// sweep スレッドへ渡すための生ハンドル値（同じ SCM 接続を使い回す）。
    pub fn raw(&self) -> isize {
        self.0 as isize
    }
}

/// サービスを作成する。削除マークは起動後に `mark_delete` で付ける。
pub fn create(
    scm: &Scm,
    name: &str,
    binary_path: &str,
    account: Option<(&str, &str)>,
) -> Result<SC_HANDLE> {
    let name_w = Wide::new(name);
    let path_w = Wide::new(binary_path);
    let user_w = account.map(|(u, _)| Wide::new(u));
    // drop でゼロ化される（早期 return でも潰れる）
    let pass_w = account.map(|(_, p)| zeroize::Zeroizing::new(Wide::new(p)));

    let h = unsafe {
        CreateServiceW(
            scm.0,
            name_w.pcwstr(),
            name_w.pcwstr(),
            SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS | DELETE,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_DEMAND_START,
            SERVICE_ERROR_IGNORE,
            path_w.pcwstr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            user_w
                .as_ref()
                .map(|w| w.pcwstr())
                .unwrap_or(std::ptr::null()),
            pass_w
                .as_ref()
                .map(|w| w.pcwstr())
                .unwrap_or(std::ptr::null()),
        )
    };
    if bad(h) {
        let code = crate::win::last_error();
        // 1069 = サービスログオン失敗（資格情報が違う / 権限不足）
        return Err(match code {
            windows_sys::Win32::Foundation::ERROR_SERVICE_LOGON_FAILED => {
                PsexecRsError::Auth(format!("CreateServiceW failed (os error {})", code))
            }
            // 1073 = 同名のサービスが既にある（-r 指定時など）。既存は触らず -6 で止める。
            windows_sys::Win32::Foundation::ERROR_SERVICE_EXISTS => {
                PsexecRsError::ServiceStart(format!(
                    "サービス '{}' は既に存在します。-r を変えるか、既存のサービスを削除してください",
                    name
                ))
            }
            _ => PsexecRsError::win32_code("CreateServiceW", code, EXIT_SERVICE_START),
        });
    }

    Ok(h)
}

/// 削除マークを付ける。起動前に付けると当該サービスは起動できず
/// `ERROR_SERVICE_DISABLED` (1058) になるため、必ず起動後に呼ぶこと。
/// ハンドルを閉じた時点で SCM から消える。
pub fn mark_delete(service: SC_HANDLE) {
    unsafe {
        DeleteService(service);
    }
}

/// テスト用: 環境変数 `PSEXEC_RS_TEST_START_FAIL=<win32 code>` で
/// `StartServiceW` の失敗を注入する（未設定なら None）。
pub fn test_start_fail_code() -> Option<u32> {
    std::env::var("PSEXEC_RS_TEST_START_FAIL")
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
}

pub fn start(service: SC_HANDLE) -> Result<()> {
    if let Some(code) = test_start_fail_code() {
        return Err(PsexecRsError::win32_code(
            "StartServiceW",
            code,
            EXIT_SERVICE_START,
        ));
    }
    if unsafe { StartServiceW(service, 0, std::ptr::null()) } != 0 {
        return Ok(());
    }
    match unsafe { GetLastError() } {
        ERROR_SERVICE_ALREADY_RUNNING => Ok(()),
        _ => Err(PsexecRsError::win32_exit(
            "StartServiceW",
            EXIT_SERVICE_START,
        )),
    }
}

/// 停止を要求し、停止するまで待つ。
pub fn stop(service: SC_HANDLE, timeout_ms: u32) -> Result<()> {
    let mut status = SERVICE_STATUS::default();
    if unsafe { ControlService(service, SERVICE_CONTROL_STOP, &mut status) } == 0 {
        // 既に停止済みは成功扱い。それ以外（START_PENDING 中の要求など）は失敗を返す。
        return match unsafe { GetLastError() } {
            ERROR_SERVICE_NOT_ACTIVE => Ok(()),
            _ => Err(PsexecRsError::win32_exit(
                "ControlService",
                EXIT_SERVICE_START,
            )),
        };
    }

    let step = 100u32;
    let mut waited = 0u32;
    while waited < timeout_ms {
        if !query_running(service)? {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(step as u64));
        waited += step;
    }
    Err(PsexecRsError::Timeout("service did not stop".into()))
}

fn query_running(service: SC_HANDLE) -> Result<bool> {
    let mut buf = [0u8; std::mem::size_of::<SERVICE_STATUS_PROCESS>()];
    let mut needed = 0u32;
    let r = unsafe {
        QueryServiceStatusEx(
            service,
            SC_STATUS_PROCESS_INFO,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut needed,
        )
    };
    if r == 0 {
        return Err(PsexecRsError::win32_exit(
            "QueryServiceStatusEx",
            EXIT_SERVICE_START,
        ));
    }
    let s = unsafe { &*(buf.as_ptr() as *const SERVICE_STATUS_PROCESS) };
    Ok(s.dwCurrentState != SERVICE_STOPPED)
}

pub fn close(service: SC_HANDLE) {
    unsafe {
        CloseServiceHandle(service);
    }
}

/// サービスの `lpBinaryPathName`（binPath）。
fn service_bin_path(service: SC_HANDLE) -> Option<String> {
    let mut needed = 0u32;
    unsafe {
        QueryServiceConfigW(service, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return None;
    }
    // 8 バイト境界を保証するため u64 単位で確保する。
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    if unsafe {
        QueryServiceConfigW(
            service,
            buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW,
            needed,
            &mut needed,
        )
    } == 0
    {
        return None;
    }
    let cfg = unsafe { &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW) };
    Some(unsafe { from_wide_ptr(cfg.lpBinaryPathName) })
}

/// サービスの binPath から `-parent <pid>` を読む。
fn parent_pid(service: SC_HANDLE) -> Option<u32> {
    let path = service_bin_path(service)?;
    let idx = path.find("-parent ")?;
    path[idx + 8..].split_whitespace().next()?.parse().ok()
}

/// PID が生存しているか（STILL_ACTIVE）。
fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let h = unsafe {
        windows_sys::Win32::System::Threading::OpenProcess(
            windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if h.is_null() {
        // プロセス不在（ERROR_INVALID_PARAMETER）だけを死亡扱いにする。
        // アクセス拒否などは生存扱いにして、稼働中のサービスを sweep しない。
        return crate::win::last_error() != windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
    }
    let mut code = 0u32;
    let ok = unsafe { windows_sys::Win32::System::Threading::GetExitCodeProcess(h, &mut code) };
    unsafe {
        CloseHandle(h);
    }
    ok != 0 && code == 259 // STILL_ACTIVE
}

/// sweep の結果。`known.txt` の整理に使う。
#[derive(Default)]
pub struct SweepReport {
    /// 削除したサービス名。
    pub deleted: Vec<String>,
    /// 列挙時点で存在した全サービス名（小文字化）。
    pub existing: HashSet<String>,
    /// 候補（プレフィックス / known / -r）だったサービス数。
    pub candidates: usize,
}

/// 既存の SCM ハンドルで全サービス名を列挙する（`EnumServicesStatusExW` は軽い）。
pub fn list_services_raw(scm: isize) -> Vec<String> {
    let scm = scm as SC_HANDLE;
    let mut names = Vec::new();
    if bad(scm) {
        return names;
    }
    let mut buf = vec![0u8; 64 * 1024];
    let mut needed = 0u32;
    let mut returned = 0u32;
    let mut resume = 0u32;

    loop {
        let r = unsafe {
            EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut needed,
                &mut returned,
                &mut resume,
                std::ptr::null(),
            )
        };
        if returned > 0 {
            let base = buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW;
            for i in 0..returned as usize {
                let entry = unsafe { &*base.add(i) };
                names.push(unsafe { from_wide_ptr(entry.lpServiceName) });
            }
        }
        if r != 0 {
            break;
        }
        if unsafe { GetLastError() } != ERROR_MORE_DATA {
            break;
        }
    }
    names
}

/// 自ツールが作った残骸サービスを掃除する。`QueryServiceConfigW`（バイナリパス確認）は
/// 候補にだけ呼ぶ。
///
/// 候補:
/// - サービス名が既定プレフィックス `psexec_rs_` で始まるもの
/// - `known`（`known.txt` の行）に載っている名前
/// - `extra`（`-r` で指定されたサービス名）
///
/// 候補のうち `lpBinaryPathName` に `psexec_rs` を含み `-detach` を含まないものだけを
/// 自ツールと判定する（名前だけでは判定しない）。親 PID が死んでいるものだけ削除する。
pub fn sweep_candidates_raw(
    scm: isize,
    names: &[String],
    known: &[String],
    extra: Option<&str>,
) -> SweepReport {
    let scm = scm as SC_HANDLE;
    let known_lower: HashSet<String> = known
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let extra_lower = extra.map(|s| s.to_ascii_lowercase());
    let mut report = SweepReport::default();
    for name in names {
        let lower = name.to_ascii_lowercase();
        report.existing.insert(lower.clone());
        let candidate = lower.starts_with(SERVICE_PREFIX)
            || known_lower.contains(&lower)
            || extra_lower.as_deref() == Some(lower.as_str());
        if !candidate {
            continue;
        }
        report.candidates += 1;
        let w = Wide::new(name);
        // 設定を読むのに SERVICE_QUERY_CONFIG、削除に DELETE が要る。
        let h = unsafe { OpenServiceW(scm, w.pcwstr(), DELETE | SERVICE_QUERY_CONFIG) };
        if bad(h) {
            continue;
        }
        let bin = service_bin_path(h).unwrap_or_default();
        let bin_lower = bin.to_ascii_lowercase();
        // 自ツールのバイナリでなければ触らない（他製品のサービスを消さない）。
        // 切り離しサービスは自分で後始末するので対象外。
        // パスは大文字小文字を区別しないので、判定も ASCII 小文字化して行う。
        if bin_lower.contains("psexec_rs") && !bin_lower.contains("-detach") {
            // 親クライアントが生きているサービスは他クライアントのものなので残す
            let orphan = parent_pid(h).map(|p| !pid_alive(p)).unwrap_or(false);
            if orphan && unsafe { DeleteService(h) } != 0 {
                report.deleted.push(name.clone());
            }
        }
        unsafe {
            CloseServiceHandle(h);
        }
    }
    report
}
