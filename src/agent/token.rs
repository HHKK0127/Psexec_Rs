#![allow(dead_code)]

use std::ffi::c_void;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, GetTokenInformation,
    TokenUser, WinBuiltinAdministratorsSid, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::error::{PsexecRsError, Result};

const SID_MAX: usize = 68;

pub struct CallerSid {
    sid: [u8; SID_MAX],
}

/// パイプ接続元のトークンを開き、Administrators 所属を確認して SID を返す。
pub fn verify_admin(h: HANDLE) -> Result<CallerSid> {
    let pid = client_pid(h)?;
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() || process == INVALID_HANDLE_VALUE {
        return Err(PsexecRsError::win32("OpenProcess"));
    }

    let mut token: HANDLE = std::ptr::null_mut();
    let ok = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
    unsafe { CloseHandle(process); }
    if ok == 0 {
        return Err(PsexecRsError::win32("OpenProcessToken"));
    }

    let sid = token_sid(token);
    let admin = is_admin(token);
    unsafe { CloseHandle(token); }

    if !admin? {
        return Err(PsexecRsError::Internal("caller is not an administrator".into()));
    }
    sid
}

/// このストリーム接続の主体が制御パイプの主体と同一か。
pub fn same_caller(expected: &CallerSid, h: HANDLE) -> Result<bool> {
    let pid = client_pid(h)?;
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Ok(false);
    }
    let mut token: HANDLE = std::ptr::null_mut();
    let ok = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
    unsafe { CloseHandle(process); }
    if ok == 0 {
        return Ok(false);
    }
    let sid = token_sid(token);
    unsafe { CloseHandle(token); }
    Ok(sid?.sid == expected.sid)
}

fn client_pid(h: HANDLE) -> Result<u32> {
    let mut pid = 0u32;
    if unsafe { GetNamedPipeClientProcessId(h, &mut pid) } == 0 {
        return Err(PsexecRsError::win32("GetNamedPipeClientProcessId"));
    }
    Ok(pid)
}

fn token_sid(token: HANDLE) -> Result<CallerSid> {
    let mut needed = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed); }
    if needed == 0 {
        return Err(PsexecRsError::win32("GetTokenInformation(size)"));
    }

    let mut buf = vec![0u8; needed as usize];
    if unsafe {
        GetTokenInformation(
            token, TokenUser, buf.as_mut_ptr() as *mut c_void, needed, &mut needed,
        )
    } == 0
    {
        return Err(PsexecRsError::win32("GetTokenInformation"));
    }

    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let mut sid = [0u8; SID_MAX];
    unsafe {
        std::ptr::copy_nonoverlapping(user.User.Sid as *const u8, sid.as_mut_ptr(), SID_MAX);
    }
    Ok(CallerSid { sid })
}

fn is_admin(token: HANDLE) -> Result<bool> {
    let mut admin_sid = [0u64; 9];
    let mut n = SID_MAX as u32;
    if unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid, std::ptr::null_mut(),
            admin_sid.as_mut_ptr() as *mut c_void, &mut n,
        )
    } == 0
    {
        return Err(PsexecRsError::win32("CreateWellKnownSid"));
    }

    let mut member: BOOL = 0;
    if unsafe {
        CheckTokenMembership(token, admin_sid.as_mut_ptr() as *mut c_void, &mut member)
    } == 0
    {
        return Err(PsexecRsError::win32("CheckTokenMembership"));
    }
    Ok(member != 0)
}
