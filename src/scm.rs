#![allow(dead_code)]

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_MORE_DATA, ERROR_SERVICE_ALREADY_RUNNING,
};
use windows_sys::Win32::Storage::FileSystem::DELETE;
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, CreateServiceW, DeleteService, EnumServicesStatusExW,
    OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, StartServiceW,
    ENUM_SERVICE_STATUS_PROCESSW, SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT,
    SC_MANAGER_CREATE_SERVICE, SC_STATUS_PROCESS_INFO, SERVICE_CONTROL_STOP,
    SERVICE_DEMAND_START, SERVICE_ERROR_IGNORE, SERVICE_QUERY_STATUS, SERVICE_START,
    SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS,
};

use crate::error::{PsexecRsError, Result};
use crate::win::Wide;

pub const SERVICE_PREFIX: &str = "psexec_rs_";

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
                SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE,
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

/// サービスを作成し、直後に削除マークを付ける。ハンドルは呼び出し側が閉じる。
pub fn create_and_mark(
    scm: &Scm,
    name: &str,
    binary_path: &str,
    account: Option<(&str, &str)>,
) -> Result<SC_HANDLE> {
    let name_w = Wide::new(name);
    let path_w = Wide::new(binary_path);
    let user_w = account.map(|(u, _)| Wide::new(u));
    let pass_w = account.map(|(_, p)| Wide::new(p));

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
        return Err(PsexecRsError::win32("CreateServiceW"));
    }

    // 異常終了しても SCM に残らないよう、起動前に削除マークを付ける
    unsafe { DeleteService(h); }
    Ok(h)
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
        // 既に停止済み等は失敗扱いにしない
        return Ok(());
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

/// 自ツールが作った残骸サービスを掃除する。resume ループで全件走査する。
pub fn sweep_orphans(host: Option<&str>) {
    let Ok(scm) = Scm::connect(host) else { return };

    let mut buf = vec![0u8; 64 * 1024];
    let mut needed = 0u32;
    let mut returned = 0u32;
    let mut resume = 0u32;

    loop {
        let r = unsafe {
            EnumServicesStatusExW(
                scm.0, SC_ENUM_PROCESS_INFO, SERVICE_WIN32_OWN_PROCESS, SERVICE_STATE_ALL,
                buf.as_mut_ptr(), buf.len() as u32, &mut needed, &mut returned,
                &mut resume, std::ptr::null(),
            )
        };

        if returned > 0 {
            let base = buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW;
            for i in 0..returned as usize {
                let entry = unsafe { &*base.add(i) };
                let name = unsafe { wide_to_string(entry.lpServiceName) };
                if !name.starts_with(SERVICE_PREFIX) {
                    continue;
                }
                let w = Wide::new(&name);
                let h = unsafe { OpenServiceW(scm.0, w.pcwstr(), DELETE) };
                if !bad(h) {
                    unsafe {
                        if DeleteService(h) == 0 {
                            let _ = GetLastError();
                        }
                        CloseServiceHandle(h);
                    }
                }
            }
        }

        if r != 0 {
            break;
        }
        if unsafe { GetLastError() } != ERROR_MORE_DATA {
            break;
        }
    }
}

unsafe fn wide_to_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}
