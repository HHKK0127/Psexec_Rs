#![allow(dead_code)]

use std::ffi::c_void;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    CreateWellKnownSid, EqualSid, GetTokenInformation, RevertToSelf, TokenGroups, TokenUser,
    WinBuiltinAdministratorsSid, TOKEN_GROUPS, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows_sys::Win32::System::SystemServices::SE_GROUP_ENABLED;
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

use crate::error::{PsexecRsError, Result};

const SID_MAX: usize = 68;

pub struct CallerSid {
    sid: [u8; SID_MAX],
}

/// パイプ接続元を偽装し、そのトークンで `f` を実行してから元に戻す。
fn with_caller_token<T>(h: HANDLE, f: impl FnOnce(HANDLE) -> Result<T>) -> Result<T> {
    if unsafe { ImpersonateNamedPipeClient(h) } == 0 {
        return Err(PsexecRsError::win32("ImpersonateNamedPipeClient"));
    }
    let mut token: HANDLE = std::ptr::null_mut();
    let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 0, &mut token) };
    let result = if opened == 0 {
        Err(PsexecRsError::win32("OpenThreadToken"))
    } else {
        let r = f(token);
        unsafe { CloseHandle(token); }
        r
    };
    unsafe { RevertToSelf(); }
    result
}

/// パイプ接続元が Administrators 所属かを確認し、その SID を返す。
pub fn verify_admin(h: HANDLE) -> Result<CallerSid> {
    with_caller_token(h, |token| {
        let sid = token_sid(token)?;
        if !is_admin(token)? {
            return Err(PsexecRsError::Internal("caller is not an administrator".into()));
        }
        Ok(sid)
    })
}

/// このストリーム接続の主体が制御パイプの主体と同一か。
pub fn same_caller(expected: &CallerSid, h: HANDLE) -> Result<bool> {
    with_caller_token(h, |token| Ok(token_sid(token)?.sid == expected.sid))
}

fn token_sid(token: HANDLE) -> Result<CallerSid> {
    let mut needed = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed); }
    if needed == 0 {
        return Err(PsexecRsError::win32("GetTokenInformation(size)"));
    }

    let mut buf = vec![0u64; (needed as usize + 7) / 8];
    if unsafe {
        GetTokenInformation(
            token, TokenUser, buf.as_mut_ptr() as *mut c_void, needed, &mut needed,
        )
    } == 0
    {
        return Err(PsexecRsError::win32("GetTokenInformation"));
    }

    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let sid_ptr = user.User.Sid as *const u8;
    // SID: Revision(1) + SubAuthorityCount(1) + IdentifierAuthority(6) + SubAuthority*4
    let sub_count = unsafe { *sid_ptr.add(1) } as usize;
    let len = 8 + 4 * sub_count;
    let mut sid = [0u8; SID_MAX];
    if len <= SID_MAX {
        unsafe { std::ptr::copy_nonoverlapping(sid_ptr, sid.as_mut_ptr(), len); }
    }
    Ok(CallerSid { sid })
}

/// トークンが Administrators グループを保持し、かつ有効か。
///
/// `CheckTokenMembership` は impersonation token を要求し、primary token を渡すと
/// ERROR_NO_TOKEN (1309) で失敗する。ここでは `TokenGroups` を走査して
/// SID 一致と `SE_GROUP_ENABLED` を確認する。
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

    let mut needed = 0u32;
    unsafe { GetTokenInformation(token, TokenGroups, std::ptr::null_mut(), 0, &mut needed); }
    if needed == 0 {
        return Err(PsexecRsError::win32("GetTokenInformation(size)"));
    }
    // 8 バイト境界を保証するため u64 単位で確保する。
    let mut buf = vec![0u64; (needed as usize + 7) / 8];
    if unsafe {
        GetTokenInformation(
            token, TokenGroups, buf.as_mut_ptr() as *mut c_void, needed, &mut needed,
        )
    } == 0
    {
        return Err(PsexecRsError::win32("GetTokenInformation"));
    }

    let groups = unsafe { &*(buf.as_ptr() as *const TOKEN_GROUPS) };
    let admin = admin_sid.as_mut_ptr() as *mut c_void;
    for i in 0..groups.GroupCount as usize {
        let g = unsafe { &*groups.Groups.as_ptr().add(i) };
        if unsafe { EqualSid(g.Sid, admin) } != 0 {
            return Ok(g.Attributes & SE_GROUP_ENABLED as u32 != 0);
        }
    }
    Ok(false)
}
