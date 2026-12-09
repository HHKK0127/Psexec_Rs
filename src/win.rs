use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

/// UTF-16 ヌル終端バッファ。得たポインタは、呼び出しが終わるまで変数を生かすこと。
pub struct Wide {
    buf: Vec<u16>,
}

impl Wide {
    pub fn new(s: &str) -> Self {
        Self { buf: s.encode_utf16().chain(Some(0)).collect() }
    }

    pub fn from_os(s: &OsStr) -> Self {
        Self { buf: s.encode_wide().chain(Some(0)).collect() }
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

pub fn last_error() -> u32 {
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

pub fn ok(b: i32) -> bool {
    b != 0
}

/// UTF-16 ヌル終端ポインタから String を作る。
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
