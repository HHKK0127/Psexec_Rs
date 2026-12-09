use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;

use windows_sys::Win32::Foundation::ERROR_SESSION_CREDENTIAL_CONFLICT;
use windows_sys::Win32::NetworkManagement::NetManagement::NetApiBufferFree;
use windows_sys::Win32::NetworkManagement::WNet::{
    WNetAddConnection2W, WNetCancelConnection2W, NETRESOURCEW, RESOURCETYPE_ANY, RESOURCETYPE_DISK,
};
use windows_sys::Win32::Storage::FileSystem::{
    CopyFileW, DeleteFileW, GetFileAttributesExW, GetFileExInfoStandard, GetFileVersionInfoSizeW,
    GetFileVersionInfoW, NetShareGetInfo, VerQueryValueW, SHARE_INFO_2, VS_FIXEDFILEINFO,
    WIN32_FILE_ATTRIBUTE_DATA,
};

use crate::error::{PsexecRsError, Result};
use crate::win::{from_wide_ptr, Wide};

/// 最終更新時刻（ftLastWriteTime）。無ければ None。
fn write_time(path: &str) -> Option<u64> {
    let w = Wide::new(path);
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    if unsafe {
        GetFileAttributesExW(
            w.pcwstr(),
            GetFileExInfoStandard,
            &mut data as *mut WIN32_FILE_ATTRIBUTE_DATA as *mut c_void,
        )
    } == 0
    {
        return None;
    }
    Some(
        ((data.ftLastWriteTime.dwHighDateTime as u64) << 32)
            | data.ftLastWriteTime.dwLowDateTime as u64,
    )
}

/// バージョン資源の FileVersion (MS, LS)。無ければ None。
fn file_version(path: &str) -> Option<(u32, u32)> {
    let w = Wide::new(path);
    let mut handle = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(w.pcwstr(), &mut handle) };
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(w.pcwstr(), 0, size, buf.as_mut_ptr() as *mut c_void) } == 0 {
        return None;
    }
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let sub = Wide::new("\\");
    if unsafe {
        VerQueryValueW(buf.as_ptr() as *const c_void, sub.pcwstr(), &mut ptr, &mut len)
    } == 0
        || ptr.is_null()
        || len < size_of::<VS_FIXEDFILEINFO>() as u32
    {
        return None;
    }
    let info = unsafe { &*(ptr as *const VS_FIXEDFILEINFO) };
    Some((info.dwFileVersionMS, info.dwFileVersionLS))
}

/// ローカルの方が新しいか。バージョン優先、無ければ更新日時で判定する。
fn local_newer(local: &str, remote: &str) -> bool {
    match (file_version(local), file_version(remote)) {
        (Some(a), Some(b)) => a > b,
        _ => match (write_time(local), write_time(remote)) {
            (Some(a), Some(b)) => a > b,
            // 判定できないときはコピーする
            _ => true,
        },
    }
}

/// ホストへのセッション。Drop で切断する。
pub struct Session {
    pub host: String,
    connected: Vec<String>,
}

impl Drop for Session {
    fn drop(&mut self) {
        for path in self.connected.drain(..) {
            let w = Wide::new(&path);
            unsafe {
                WNetCancelConnection2W(w.pcwstr(), 0, 1);
            }
        }
    }
}

fn connect_one(
    host: &str,
    share: &str,
    user: Option<&str>,
    pass: Option<&str>,
    kind: u32,
) -> Result<String> {
    let mut remote = Wide::new(&format!("\\\\{}\\{}", host, share));
    let user_w = user.map(Wide::new);
    let mut pass_w = pass.map(Wide::new);

    let mut nr = NETRESOURCEW {
        dwScope: 0,
        dwType: kind,
        dwDisplayType: 0,
        dwUsage: 0,
        lpLocalName: std::ptr::null_mut(),
        lpRemoteName: remote.pwstr(),
        lpComment: std::ptr::null_mut(),
        lpProvider: std::ptr::null_mut(),
    };

    let rc = unsafe {
        WNetAddConnection2W(
            &mut nr,
            pass_w.as_ref().map(|w| w.pcwstr()).unwrap_or(std::ptr::null()),
            user_w.as_ref().map(|w| w.pcwstr()).unwrap_or(std::ptr::null()),
            0,
        )
    };
    // パスワードのワイドバッファをゼロ化する
    if let Some(w) = pass_w.as_mut() {
        w.zeroize();
    }

    if rc == 0 || rc == ERROR_SESSION_CREDENTIAL_CONFLICT {
        Ok(format!("\\\\{}\\{}", host, share))
    } else {
        Err(PsexecRsError::CopySelf(format!(
            "WNetAddConnection2({}) failed: {}",
            share,
            std::io::Error::from_raw_os_error(rc as i32)
        )))
    }
}

/// SCM 用に IPC$、コピー用に ADMIN$ へ接続する。
pub fn open(host: &str, user: Option<&str>, pass: Option<&str>) -> Result<Session> {
    let mut s = Session { host: host.to_string(), connected: Vec::new() };
    s.connected.push(connect_one(host, "IPC$", user, pass, RESOURCETYPE_ANY)?);
    s.connected.push(connect_one(host, "ADMIN$", user, pass, RESOURCETYPE_DISK)?);
    Ok(s)
}

impl Session {
    /// ADMIN$ が指す実パス（通常 C:\Windows）。
    pub fn admin_dir(&self) -> Result<String> {
    let server = Wide::new(&format!("\\\\{}", self.host));
    let name = Wide::new("ADMIN$");
    let mut buf: *mut u8 = std::ptr::null_mut();

    let rc = unsafe { NetShareGetInfo(server.pcwstr(), name.pcwstr(), 2, &mut buf) };
    if rc != 0 {
        return Err(PsexecRsError::CopySelf(format!(
            "NetShareGetInfo(ADMIN$) failed: {}",
            std::io::Error::from_raw_os_error(rc as i32)
        )));
    }

    let path = unsafe {
        let info = &*(buf as *const SHARE_INFO_2);
        from_wide_ptr(info.shi2_path)
    };
    unsafe { NetApiBufferFree(buf as *const c_void) };
    Ok(path)
}

/// ローカルファイルを ADMIN$ 直下へコピーし、サイズを検証する。
fn copy_file(&self, local: &Path, file_name: &str) -> Result<()> {
    let unc = format!("\\\\{}\\ADMIN$\\{}", self.host, file_name);
    let local_w = Wide::from_path(local);
    let unc_w = Wide::new(&unc);

    if unsafe { CopyFileW(local_w.pcwstr(), unc_w.pcwstr(), 0) } == 0 {
        return Err(PsexecRsError::win32("CopyFileW"));
    }

    let expect = std::fs::metadata(local)
        .map_err(|e| PsexecRsError::CopySelf(e.to_string()))?
        .len();
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    if unsafe {
        GetFileAttributesExW(
            unc_w.pcwstr(),
            GetFileExInfoStandard,
            &mut data as *mut WIN32_FILE_ATTRIBUTE_DATA as *mut c_void,
        )
    } == 0
    {
        return Err(PsexecRsError::win32("GetFileAttributesExW"));
    }
    let got = ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64;
    if got != expect {
        return Err(PsexecRsError::CopySelf(format!(
            "size mismatch after copy: {} != {}",
            got, expect
        )));
    }
    Ok(())
}

/// リモートの Windows ディレクトリへコピーし、リモート側のフルパスを返す。
pub fn copy_to_windows_dir(&self, local: &Path, file_name: &str) -> Result<String> {
    let dir = self.admin_dir()?;
    self.copy_file(local, file_name)?;
    Ok(format!("{}\\{}", dir.trim_end_matches('\\'), file_name))
}

/// `-c`: ローカルのアプリを ADMIN$ 直下へ転送し、(リモートフルパス, コピーしたか) を返す。
///
/// 既定は同名が既にあればコピーしない。`force` で常に上書き、`version_check` で
/// ローカルの方が新しいときだけコピーする。
pub fn copy_app(
    &self,
    local: &Path,
    remote_name: &str,
    force: bool,
    version_check: bool,
) -> Result<(String, bool)> {
    let local_str = local.to_string_lossy().into_owned();
    let unc = format!("\\\\{}\\ADMIN$\\{}", self.host, remote_name);
    let exists = write_time(&unc).is_some();

    let need_copy = if force {
        true
    } else if !exists {
        true
    } else if version_check {
        local_newer(&local_str, &unc)
    } else {
        false
    };

    if need_copy {
        self.copy_file(local, remote_name)?;
    }
    let dir = self.admin_dir()?;
    Ok((format!("{}\\{}", dir.trim_end_matches('\\'), remote_name), need_copy))
}

pub fn delete_remote(&self, file_name: &str) {
    let unc = Wide::new(&format!("\\\\{}\\ADMIN$\\{}", self.host, file_name));
    unsafe {
        DeleteFileW(unc.pcwstr());
    }
}
}
