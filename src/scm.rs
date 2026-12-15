use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_MORE_DATA, ERROR_SERVICE_ALREADY_RUNNING,
    ERROR_SERVICE_NOT_ACTIVE,
};
use windows_sys::Win32::Storage::FileSystem::DELETE;
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, CreateServiceW, DeleteService, EnumServicesStatusExW,
    OpenSCManagerW, OpenServiceW, QueryServiceConfigW, QueryServiceStatusEx, StartServiceW,
    ENUM_SERVICE_STATUS_PROCESSW, QUERY_SERVICE_CONFIGW, SC_ENUM_PROCESS_INFO, SC_HANDLE,
    SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE, SC_MANAGER_ENUMERATE_SERVICE,
    SC_STATUS_PROCESS_INFO, SERVICE_CONTROL_STOP,
    SERVICE_DEMAND_START, SERVICE_ERROR_IGNORE, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS,
    SERVICE_START, SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOPPED, SERVICE_WIN32, SERVICE_WIN32_OWN_PROCESS,
};

use crate::error::{PsexecRsError, Result};
use crate::win::{from_wide_ptr, Wide};

fn bad(h: SC_HANDLE) -> bool {
    h.is_null()
}

pub struct Scm(SC_HANDLE);

impl Scm {
    pub fn connect(host: Option<&str>) -> Result<Self> {
        let w = host.map(Wide::new);
        let h = unsafe {
            OpenSCManagerW(
                w.as_ref().map(|w| w.pcwstr()).unwrap_or(std::ptr::null()),
                std::ptr::null(),
                SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE | SC_MANAGER_ENUMERATE_SERVICE,
            )
        };
        if bad(h) {
            return Err(PsexecRsError::win32("OpenSCManagerW"));
        }
        Ok(Self(h))
    }
}

impl Drop for Scm {
    fn drop(&mut self) {
        unsafe { CloseServiceHandle(self.0); }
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
            user_w.as_ref().map(|w| w.pcwstr()).unwrap_or(std::ptr::null()),
            pass_w.as_ref().map(|w| w.pcwstr()).unwrap_or(std::ptr::null()),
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
            _ => PsexecRsError::Win32 { context: "CreateServiceW", code },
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

pub fn start(service: SC_HANDLE) -> Result<()> {
    if unsafe { StartServiceW(service, 0, std::ptr::null()) } != 0 {
        return Ok(());
    }
    match unsafe { GetLastError() } {
        ERROR_SERVICE_ALREADY_RUNNING => Ok(()),
        _ => Err(PsexecRsError::win32("StartServiceW")),
    }
}

/// 停止を要求し、停止するまで待つ。
pub fn stop(service: SC_HANDLE, timeout_ms: u32) -> Result<()> {
    let mut status = SERVICE_STATUS::default();
    if unsafe { ControlService(service, SERVICE_CONTROL_STOP, &mut status) } == 0 {
        // 既に停止済みは成功扱い。それ以外（START_PENDING 中の要求など）は失敗を返す。
        return match unsafe { GetLastError() } {
            ERROR_SERVICE_NOT_ACTIVE => Ok(()),
            _ => Err(PsexecRsError::win32("ControlService")),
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
            service, SC_STATUS_PROCESS_INFO,
            buf.as_mut_ptr(), buf.len() as u32, &mut needed,
        )
    };
    if r == 0 {
        return Err(PsexecRsError::win32("QueryServiceStatusEx"));
    }
    let s = unsafe { &*(buf.as_ptr() as *const SERVICE_STATUS_PROCESS) };
    Ok(s.dwCurrentState != SERVICE_STOPPED)
}

pub fn close(service: SC_HANDLE) {
    unsafe { CloseServiceHandle(service); }
}

/// サービスの `lpBinaryPathName`（binPath）。
fn service_bin_path(service: SC_HANDLE) -> Option<String> {
    let mut needed = 0u32;
    unsafe { QueryServiceConfigW(service, std::ptr::null_mut(), 0, &mut needed); }
    if needed == 0 {
        return None;
    }
    // 8 バイト境界を保証するため u64 単位で確保する。
    let mut buf = vec![0u64; (needed as usize + 7) / 8];
    if unsafe {
        QueryServiceConfigW(
            service, buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW, needed, &mut needed,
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
            0, pid,
        )
    };
    if h.is_null() {
        return false;
    }
    let mut code = 0u32;
    let ok = unsafe { windows_sys::Win32::System::Threading::GetExitCodeProcess(h, &mut code) };
    unsafe { CloseHandle(h); }
    ok != 0 && code == 259 // STILL_ACTIVE
}

/// 自ツールが作った残骸サービスを掃除する。resume ループで全件走査する。
///
/// サービス名ではなく `lpBinaryPathName` に `psexec_rs` を含むかで自ツールのものと
/// 判定する（`-r` で名前を固定しても効く）。切り離しサービス（パスに `-detach`）は
/// サービス自身が後始末するため対象外にする。親 PID が死んでいるものだけ削除する。
pub fn sweep_orphans(host: Option<&str>) -> std::result::Result<(), String> {
    let scm = Scm::connect(host).map_err(|e| e.to_string())?;

    let mut buf = vec![0u8; 64 * 1024];
    let mut needed = 0u32;
    let mut returned = 0u32;
    let mut resume = 0u32;

    loop {
        let r = unsafe {
            EnumServicesStatusExW(
                scm.0, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL,
                buf.as_mut_ptr(), buf.len() as u32, &mut needed, &mut returned,
                &mut resume, std::ptr::null(),
            )
        };

        if returned > 0 {
            let base = buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW;
            for i in 0..returned as usize {
                let entry = unsafe { &*base.add(i) };
                let name = unsafe { from_wide_ptr(entry.lpServiceName) };
                let w = Wide::new(&name);
                // 設定を読むのに SERVICE_QUERY_CONFIG、削除に DELETE が要る。
                let h = unsafe { OpenServiceW(scm.0, w.pcwstr(), DELETE | SERVICE_QUERY_CONFIG) };
                if bad(h) {
                    continue;
                }
                let bin = service_bin_path(h).unwrap_or_default();
                // 自ツールのバイナリでなければ触らない（他製品のサービスを消さない）。
                // 切り離しサービスは自分で後始末するので対象外。
                if bin.contains("psexec_rs") && !bin.contains("-detach") {
                    // 親クライアントが生きているサービスは他クライアントのものなので残す
                    let orphan = parent_pid(h).map(|p| !pid_alive(p)).unwrap_or(false);
                    if orphan {
                        unsafe { DeleteService(h); }
                    }
                }
                unsafe { CloseServiceHandle(h); }
            }
        }

        if r != 0 {
            break;
        }
        if unsafe { GetLastError() } != ERROR_MORE_DATA {
            break;
        }
    }
    Ok(())
}
