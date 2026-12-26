use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, WinBuiltinAdministratorsSid,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;

use crate::error::{PsexecRsError, Result};

/// UTF-16 ヌル終端バッファ。得たポインタは、呼び出しが終わるまで変数を生かすこと。
pub struct Wide {
    buf: Vec<u16>,
}

impl Wide {
    pub fn new(s: &str) -> Self {
        Self {
            buf: s.encode_utf16().chain(Some(0)).collect(),
        }
    }

    pub fn from_os(s: &OsStr) -> Self {
        Self {
            buf: s.encode_wide().chain(Some(0)).collect(),
        }
    }

    pub fn from_path(p: &Path) -> Self {
        Self::from_os(p.as_os_str())
    }

    pub fn pcwstr(&self) -> *const u16 {
        self.buf.as_ptr()
    }

    pub fn pwstr(&mut self) -> *mut u16 {
        self.buf.as_mut_ptr()
    }
}

/// drop でバッファをゼロ化する。早期 return でも必ず潰れる。
impl zeroize::Zeroize for Wide {
    fn zeroize(&mut self) {
        self.buf.zeroize();
    }
}

pub fn last_error() -> u32 {
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

pub fn ok(b: i32) -> bool {
    b != 0
}

/// `PSEXEC_RS_TRACE` が非空なら 1 行 stderr に出す。
pub fn trace(msg: &str) {
    if std::env::var_os("PSEXEC_RS_TRACE").is_some_and(|v| !v.is_empty()) {
        teprintln!("[trace] {}", msg);
    }
}

/// デバッガ / DebugView 向けに 1 行出力する（サービスは stderr が見えないため）。
pub fn debug_line(msg: &str) {
    let w = Wide::new(msg);
    unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW(w.pcwstr());
    }
}

/// 標準ハンドル（`STD_INPUT_HANDLE` 等）を取得する。
pub fn std_handle(which: u32) -> windows_sys::Win32::Foundation::HANDLE {
    unsafe { windows_sys::Win32::System::Console::GetStdHandle(which) }
}

/// UTF-16 ヌル終端ポインタから String を作る。
///
/// # Safety
///
/// `p` はヌル終端された有効な UTF-16 文字列を指し、走査の間有効でなければならない。
/// `p` がヌルの場合は空文字列を返す。
pub unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// 実行中モジュール（自分自身の exe）のフルパス。
pub fn module_path() -> Result<PathBuf> {
    let mut buf = vec![0u16; 512];
    loop {
        let n =
            unsafe { GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
        if n == 0 {
            return Err(PsexecRsError::win32("GetModuleFileNameW"));
        }
        if (n as usize) < buf.len() {
            return Ok(PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])));
        }
        let len = buf.len() * 2;
        buf.resize(len, 0);
    }
}

/// 現在のプロセスが管理者グループで実行されているか。
///
/// `CheckTokenMembership` に自プロセスのトークンハンドルを渡すと 1309
/// (ERROR_NO_TOKEN) で失敗するため、NULL（呼び出し元トークンを使用）を渡す。
pub fn is_admin() -> bool {
    unsafe {
        let mut sid = [0u64; 9];
        let mut n = 68u32;
        if CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            std::ptr::null_mut(),
            sid.as_mut_ptr() as *mut c_void,
            &mut n,
        ) == 0
        {
            return false;
        }
        let mut member: windows_sys::core::BOOL = 0;
        CheckTokenMembership(
            std::ptr::null_mut(),
            sid.as_mut_ptr() as *mut c_void,
            &mut member,
        ) != 0
            && member != 0
    }
}

/// パスに SYSTEM / Builtin Administrators のみの保護 DACL を設定する。
/// `directory` が真なら継承用の `OICI` を付ける。成功なら true。
pub fn protect_system_admins_dacl(path: &str, directory: bool) -> bool {
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION,
    };

    let sddl = if directory {
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
    } else {
        "D:P(A;;FA;;;SY)(A;;FA;;;BA)"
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
