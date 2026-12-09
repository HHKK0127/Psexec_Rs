#![allow(dead_code)]

use std::ffi::c_void;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, DuplicateTokenEx, GetTokenInformation,
    RevertToSelf, SecurityImpersonation, SetTokenInformation, TokenPrimary, TokenSessionId,
    TokenUser, WinBuiltinAdministratorsSid, TOKEN_ALL_ACCESS, TOKEN_USER,
};
use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};

use crate::error::{PsexecRsError, Result};

const SID_MAX: usize = 68;

/// 検証済みの接続元。複製した primary トークンを保持し、Drop で閉じる。
pub struct Caller {
    sid: [u8; SID_MAX],
    token: HANDLE,
}

impl Caller {
    pub fn token(&self) -> HANDLE {
        self.token
    }

    pub fn set_session(&self, id: u32) -> Result<()> {
        if unsafe {
            SetTokenInformation(
                self.token, TokenSessionId,
                &id as *const u32 as *const c_void, 4,
            )
        } == 0
        {
            return Err(PsexecRsError::win32("SetTokenInformation"));
        }
        Ok(())
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        if !self.token.is_null() {
            unsafe { CloseHandle(self.token); }
        }
    }
}

/// 現在のスレッドの（偽装）トークンを開く。
fn thread_token() -> Result<HANDLE> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_ALL_ACCESS, 0, &mut token) } == 0 {
        return Err(PsexecRsError::win32("OpenThreadToken"));
    }
    Ok(token)
}

fn sid_of(token: HANDLE) -> Result<[u8; SID_MAX]> {
    let mut needed = 0u32;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed); }
    if needed == 0 {
        return Err(PsexecRsError::win32("GetTokenInformation(size)"));
    }

    // 8 バイト境界を保証するため u64 単位で確保する。
    let mut buf = vec![0u64; (needed as usize + 7) / 8];
    if unsafe {
        GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as *mut c_void, needed, &mut needed)
    } == 0
    {
        return Err(PsexecRsError::win32("GetTokenInformation"));
    }

    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let sid_ptr = user.User.Sid as *const u8;
    // SID の実長は 8 + 4 * SubAuthorityCount。固定長でコピーすると後続のヒープを比較する。
    let count = unsafe { *sid_ptr.add(1) } as usize;
    let len = (8 + 4 * count).min(SID_MAX);
    let mut sid = [0u8; SID_MAX];
    unsafe { std::ptr::copy_nonoverlapping(sid_ptr, sid.as_mut_ptr(), len); }
    Ok(sid)
}

fn is_admin(token: HANDLE) -> Result<bool> {
    let mut admin = [0u64; 9];
    let mut n = SID_MAX as u32;
    if unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid, std::ptr::null_mut(),
            admin.as_mut_ptr() as *mut c_void, &mut n,
        )
    } == 0
    {
        return Err(PsexecRsError::win32("CreateWellKnownSid"));
    }

    // 偽装トークン（impersonation token）なので CheckTokenMembership が使える。
    let mut member: BOOL = 0;
    if unsafe { CheckTokenMembership(token, admin.as_mut_ptr() as *mut c_void, &mut member) } == 0
    {
        return Err(PsexecRsError::win32("CheckTokenMembership"));
    }
    Ok(member != 0)
}

/// 接続元を偽装して Administrators を確認し、複製した primary トークンを返す。
pub fn verify_admin(pipe: HANDLE) -> Result<Caller> {
    if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
        return Err(PsexecRsError::win32("ImpersonateNamedPipeClient"));
    }

    let result = (|| -> Result<Caller> {
        let imp = thread_token()?;
        let sid = sid_of(imp);
        let admin = is_admin(imp);

        let mut primary: HANDLE = std::ptr::null_mut();
        let dup = unsafe {
            DuplicateTokenEx(
                imp, TOKEN_ALL_ACCESS, std::ptr::null(),
                SecurityImpersonation, TokenPrimary, &mut primary,
            )
        };
        unsafe { CloseHandle(imp); }

        let sid = sid?;
        if !admin? {
            return Err(PsexecRsError::Internal("caller is not an administrator".into()));
        }
        if dup == 0 {
            return Err(PsexecRsError::win32("DuplicateTokenEx"));
        }
        Ok(Caller { sid, token: primary })
    })();

    unsafe { RevertToSelf(); }
    result
}

/// ストリーム接続の主体が制御パイプと同一か。
pub fn same_caller(expected: &Caller, pipe: HANDLE) -> Result<bool> {
    if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
        return Err(PsexecRsError::win32("ImpersonateNamedPipeClient"));
    }
    let r = (|| -> Result<bool> {
        let t = thread_token()?;
        let sid = sid_of(t);
        unsafe { CloseHandle(t); }
        Ok(sid? == expected.sid)
    })();
    unsafe { RevertToSelf(); }
    r
}
