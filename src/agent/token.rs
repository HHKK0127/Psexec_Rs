//! Win32 トークン操作（トークンの複製・昇格種別・制限トークン作成など）。
//!
//! 公開関数はクレート内部の呼び出し元から渡される有効な Win32 HANDLE / PCWSTR を
//! 受け取る。HANDLE の所有権・有効期間は呼び出し側が管理しており、ここで `unsafe fn`
//! にすると同じ前提を全呼び出し元の `unsafe` ブロックへ押し広げるだけで、実際の
//! 安全境界は変わらないため、このモジュールでは lint を許可する。
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{CloseHandle, SetLastError, HANDLE, LUID};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, CheckTokenMembership, CreateRestrictedToken, CreateWellKnownSid,
    DuplicateTokenEx, EqualSid, GetLengthSid, GetTokenInformation, LookupAccountSidW,
    LookupPrivilegeValueW, RevertToSelf, SecurityImpersonation, SetTokenInformation,
    TokenElevation, TokenElevationType, TokenElevationTypeDefault, TokenElevationTypeFull,
    TokenElevationTypeLimited, TokenGroups, TokenIntegrityLevel, TokenLinkedToken, TokenPrimary,
    TokenSessionId, TokenUser, WinBuiltinAdministratorsSid, WinLowLabelSid, DISABLE_MAX_PRIVILEGE,
    LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_ALL_ACCESS,
    TOKEN_ELEVATION, TOKEN_ELEVATION_TYPE, TOKEN_GROUPS, TOKEN_LINKED_TOKEN, TOKEN_MANDATORY_LABEL,
    TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows_sys::Win32::System::RemoteDesktop::{
    WTSEnumerateSessionsW, WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQueryUserToken,
    WTS_SESSION_INFOW,
};
use windows_sys::Win32::System::SystemServices::{SE_GROUP_INTEGRITY, SE_GROUP_USE_FOR_DENY_ONLY};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
};

use crate::error::{PsexecRsError, Result, EXIT_REMOTE_SPAWN};
use crate::win::Wide;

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
}

impl Drop for Caller {
    fn drop(&mut self) {
        if !self.token.is_null() {
            unsafe {
                CloseHandle(self.token);
            }
        }
    }
}

/// 現在のスレッドの（偽装）トークンを開く。
fn thread_token() -> Result<HANDLE> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_ALL_ACCESS, 0, &mut token) } == 0 {
        return Err(PsexecRsError::win32_exit(
            "OpenThreadToken",
            EXIT_REMOTE_SPAWN,
        ));
    }
    Ok(token)
}

fn sid_of(token: HANDLE) -> Result<[u8; SID_MAX]> {
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(PsexecRsError::win32_exit(
            "GetTokenInformation(size)",
            EXIT_REMOTE_SPAWN,
        ));
    }

    // 8 バイト境界を保証するため u64 単位で確保する。
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(PsexecRsError::win32_exit(
            "GetTokenInformation",
            EXIT_REMOTE_SPAWN,
        ));
    }

    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let sid_ptr = user.User.Sid as *const u8;
    // SID の実長は 8 + 4 * SubAuthorityCount。固定長でコピーすると後続のヒープを比較する。
    let count = unsafe { *sid_ptr.add(1) } as usize;
    let len = (8 + 4 * count).min(SID_MAX);
    let mut sid = [0u8; SID_MAX];
    unsafe {
        std::ptr::copy_nonoverlapping(sid_ptr, sid.as_mut_ptr(), len);
    }
    Ok(sid)
}

/// トークンのユーザー名（アカウント名のみ）を返す（LoadUserProfileW 用）。
/// `DOMAIN\user` を渡すと ERROR_BAD_USERNAME (2202) で一時プロファイルになる。
pub fn account_name(token: HANDLE) -> Result<String> {
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(PsexecRsError::win32_exit(
            "GetTokenInformation(size)",
            EXIT_REMOTE_SPAWN,
        ));
    }
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(PsexecRsError::win32_exit(
            "GetTokenInformation",
            EXIT_REMOTE_SPAWN,
        ));
    }
    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let mut name = vec![0u16; 256];
    let mut name_len = name.len() as u32;
    let mut domain = vec![0u16; 256];
    let mut domain_len = domain.len() as u32;
    let mut usage = 0i32;
    if unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            user.User.Sid,
            name.as_mut_ptr(),
            &mut name_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut usage,
        )
    } == 0
    {
        return Err(PsexecRsError::win32_exit(
            "LookupAccountSidW",
            EXIT_REMOTE_SPAWN,
        ));
    }
    Ok(String::from_utf16_lossy(&name[..name_len as usize]))
}

fn is_admin(token: HANDLE) -> Result<bool> {
    let mut admin = [0u64; 9];
    let mut n = SID_MAX as u32;
    if unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            std::ptr::null_mut(),
            admin.as_mut_ptr() as *mut c_void,
            &mut n,
        )
    } == 0
    {
        return Err(PsexecRsError::win32_exit(
            "CreateWellKnownSid",
            EXIT_REMOTE_SPAWN,
        ));
    }

    // 偽装トークン（impersonation token）なので CheckTokenMembership が使える。
    let mut member: BOOL = 0;
    if unsafe { CheckTokenMembership(token, admin.as_mut_ptr() as *mut c_void, &mut member) } == 0 {
        return Err(PsexecRsError::win32_exit(
            "CheckTokenMembership",
            EXIT_REMOTE_SPAWN,
        ));
    }
    Ok(member != 0)
}

/// 接続元を偽装して Administrators を確認し、複製した primary トークンを返す。
pub fn verify_admin(pipe: HANDLE) -> Result<Caller> {
    if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
        return Err(PsexecRsError::win32_exit(
            "ImpersonateNamedPipeClient",
            EXIT_REMOTE_SPAWN,
        ));
    }

    let result = (|| -> Result<Caller> {
        let imp = thread_token()?;
        let sid = sid_of(imp);
        let admin = is_admin(imp);

        let mut primary: HANDLE = std::ptr::null_mut();
        let dup = unsafe {
            DuplicateTokenEx(
                imp,
                TOKEN_ALL_ACCESS,
                std::ptr::null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut primary,
            )
        };
        unsafe {
            CloseHandle(imp);
        }

        // エラー経路では複製した primary を閉じてから返す（ハンドルリーク防止）。
        // `?` は使わず match で開く。
        let sid = match sid {
            Ok(s) => s,
            Err(e) => {
                if dup != 0 {
                    unsafe {
                        CloseHandle(primary);
                    }
                }
                return Err(e);
            }
        };
        let admin = match admin {
            Ok(a) => a,
            Err(e) => {
                if dup != 0 {
                    unsafe {
                        CloseHandle(primary);
                    }
                }
                return Err(e);
            }
        };
        if !admin {
            if dup != 0 {
                unsafe {
                    CloseHandle(primary);
                }
            }
            return Err(PsexecRsError::Internal(
                "caller is not an administrator".into(),
            ));
        }
        if dup == 0 {
            return Err(PsexecRsError::win32_exit(
                "DuplicateTokenEx",
                EXIT_REMOTE_SPAWN,
            ));
        }
        Ok(Caller {
            sid,
            token: primary,
        })
    })();

    unsafe {
        RevertToSelf();
    }
    result
}

/// ストリーム接続の主体が制御パイプと同一か。
pub fn same_caller(expected: &Caller, pipe: HANDLE) -> Result<bool> {
    if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
        return Err(PsexecRsError::win32_exit(
            "ImpersonateNamedPipeClient",
            EXIT_REMOTE_SPAWN,
        ));
    }
    let r = (|| -> Result<bool> {
        let t = thread_token()?;
        let sid = sid_of(t);
        unsafe {
            CloseHandle(t);
        }
        Ok(sid? == expected.sid)
    })();
    unsafe {
        RevertToSelf();
    }
    r
}

/// 指定した特権を有効化する。LocalSystem でも既定で無効なものがある（例: SeTcbPrivilege）。
pub fn enable_privilege(name: windows_sys::core::PCWSTR) -> Result<()> {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        ) == 0
        {
            return Err(PsexecRsError::win32_exit(
                "OpenProcessToken",
                EXIT_REMOTE_SPAWN,
            ));
        }
        let mut luid: LUID = std::mem::zeroed();
        let found = LookupPrivilegeValueW(std::ptr::null(), name, &mut luid);
        let tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        // 第2引数 DisableAllPrivileges=0 なので、列挙した特権だけを変更する
        // （既存の有効特権は巻き込まない）。
        let set = if found != 0 {
            SetLastError(0);
            AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut())
        } else {
            0
        };
        // AdjustTokenPrivileges は一部未付与でも成功を返すため GetLastError を見る
        let err = crate::win::last_error();
        CloseHandle(token);
        if found == 0 || set == 0 || err != 0 {
            return Err(PsexecRsError::win32_exit(
                "AdjustTokenPrivileges",
                EXIT_REMOTE_SPAWN,
            ));
        }
        Ok(())
    }
}

/// `SeIncreaseBasePriorityPrivilege` を有効化する。`-high` 以上（Normal より高い優先度）の
/// 設定に要る。付与されていない場合は Err を返す（呼び出し側は続行してよい）。
pub fn enable_increase_base_priority() -> Result<()> {
    let name = Wide::new("SeIncreaseBasePriorityPrivilege");
    enable_privilege(name.pcwstr())
}

/// WTS のセッション一覧（SessionId, State）。失敗したら空。
fn enumerate_sessions() -> Vec<(u32, i32)> {
    let mut out = Vec::new();
    unsafe {
        let mut info: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
        let mut count = 0u32;
        if WTSEnumerateSessionsW(std::ptr::null_mut(), 0, 1, &mut info, &mut count) == 0 {
            return out;
        }
        for i in 0..count as usize {
            let s = &*info.add(i);
            out.push((s.SessionId, s.State));
        }
        WTSFreeMemory(info as *mut std::ffi::c_void);
    }
    out
}

/// 物理コンソールのセッション ID（`-i` の既定）。コンソールセッションが
/// 無ければ `u32::MAX` を返す。
pub fn active_console_session() -> u32 {
    unsafe { WTSGetActiveConsoleSessionId() }
}

/// コンソールセッションに**ログオン中のユーザーがいる**ときだけそのセッション ID を返す。
///
/// `WTSGetActiveConsoleSessionId` はセッションが存在するだけで ID を返すため、
/// ログオン画面のまま（ユーザー未ログオン）だと `WTSQueryUserToken` が
/// `ERROR_NO_TOKEN`(1008) で失敗する。`-l` の適応はその場合に寄せてはいけない。
pub fn console_user_session() -> Option<u32> {
    let sid = active_console_session();
    if sid == u32::MAX {
        return None;
    }
    unsafe {
        let mut raw: HANDLE = std::ptr::null_mut();
        if WTSQueryUserToken(sid, &mut raw) == 0 {
            return None;
        }
        CloseHandle(raw);
    }
    Some(sid)
}

/// セッション ID が存在するか。
pub fn session_exists(id: u32) -> bool {
    enumerate_sessions().iter().any(|(sid, _)| *sid == id)
}

/// サービス自身（SYSTEM）のトークンを複製し、セッション ID を差し替えて返す。
/// `-x` を `-i` と併用するとき、SYSTEM を対象セッションで動かすために使う。
pub fn system_token_in_session(session_id: u32) -> Result<HANDLE> {
    unsafe {
        let mut me: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut me) == 0 {
            return Err(PsexecRsError::win32_exit(
                "OpenProcessToken",
                EXIT_REMOTE_SPAWN,
            ));
        }
        let mut dup: HANDLE = std::ptr::null_mut();
        let ok = DuplicateTokenEx(
            me,
            TOKEN_ALL_ACCESS,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut dup,
        );
        CloseHandle(me);
        if ok == 0 {
            return Err(PsexecRsError::win32_exit(
                "DuplicateTokenEx",
                EXIT_REMOTE_SPAWN,
            ));
        }
        if SetTokenInformation(
            dup,
            TokenSessionId,
            &session_id as *const u32 as *const c_void,
            4,
        ) == 0
        {
            let err = crate::win::last_error();
            CloseHandle(dup);
            return Err(PsexecRsError::RemoteSpawn(format!(
                "SetTokenInformation(TokenSessionId): {}",
                std::io::Error::from_raw_os_error(err as i32)
            )));
        }
        Ok(dup)
    }
}

/// 指定セッションのユーザートークンを複製して返す（primary）。
pub fn session_user_token(session_id: u32) -> Result<HANDLE> {
    unsafe {
        let mut raw: HANDLE = std::ptr::null_mut();
        if WTSQueryUserToken(session_id, &mut raw) == 0 {
            return Err(PsexecRsError::win32_exit(
                "WTSQueryUserToken",
                EXIT_REMOTE_SPAWN,
            ));
        }
        let mut primary: HANDLE = std::ptr::null_mut();
        let ok = DuplicateTokenEx(
            raw,
            TOKEN_ALL_ACCESS,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        );
        CloseHandle(raw);
        if ok == 0 {
            return Err(PsexecRsError::win32_exit(
                "DuplicateTokenEx",
                EXIT_REMOTE_SPAWN,
            ));
        }
        Ok(primary)
    }
}

/// 自プロセスの primary トークンを開く（`-s -l` の制限トークン作成に使う）。
pub fn process_token() -> Result<HANDLE> {
    let mut t: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut t) } == 0 {
        return Err(PsexecRsError::win32_exit(
            "OpenProcessToken",
            EXIT_REMOTE_SPAWN,
        ));
    }
    Ok(t)
}

/// トークンが昇格済み（管理者の完全なトークン）か。
pub fn is_elevated(token: HANDLE) -> Result<bool> {
    let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut needed = 0u32;
    if unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            &mut elev as *mut TOKEN_ELEVATION as *mut c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut needed,
        )
    } == 0
    {
        return Err(PsexecRsError::win32_exit(
            "GetTokenInformation(TokenElevation)",
            EXIT_REMOTE_SPAWN,
        ));
    }
    Ok(elev.TokenIsElevated != 0)
}

/// `TokenElevationType` の値（`match` 用の定数）。
pub const ELEVATION_DEFAULT: TOKEN_ELEVATION_TYPE = TokenElevationTypeDefault;
pub const ELEVATION_FULL: TOKEN_ELEVATION_TYPE = TokenElevationTypeFull;
pub const ELEVATION_LIMITED: TOKEN_ELEVATION_TYPE = TokenElevationTypeLimited;

/// トークンの UAC 昇格種別（`TokenElevationType`）。
///
/// `Full` は昇格済み（管理者の完全なトークン）、`Limited` はフィルタ済み、
/// `Default` は UAC 無効または組込 Administrator（フィルタされない）。
pub fn elevation_type(token: HANDLE) -> Result<TOKEN_ELEVATION_TYPE> {
    let mut v: TOKEN_ELEVATION_TYPE = TokenElevationTypeDefault;
    let mut needed = 0u32;
    if unsafe {
        GetTokenInformation(
            token,
            TokenElevationType,
            &mut v as *mut TOKEN_ELEVATION_TYPE as *mut c_void,
            std::mem::size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut needed,
        )
    } == 0
    {
        return Err(PsexecRsError::win32_exit(
            "GetTokenInformation(TokenElevationType)",
            EXIT_REMOTE_SPAWN,
        ));
    }
    Ok(v)
}

/// 昇格種別から「どのトークンを使うか」を決める（純関数。単体テストで固定する）。
#[derive(Debug, PartialEq, Eq)]
pub enum TokenChoice {
    /// そのまま使う（Limited / Default / 未知）。
    AsIs,
    /// リンクトークン（フィルタ済み）へ差し替える（Full）。
    Linked,
}

pub fn decide_elevation(t: TOKEN_ELEVATION_TYPE) -> TokenChoice {
    if t == ELEVATION_FULL {
        TokenChoice::Linked
    } else {
        // Limited（フィルタ済み）・Default（UAC 無効/組込 Administrator）・未知は
        // そのまま使う。Default はリンクトークンを持たないので試さない。
        TokenChoice::AsIs
    }
}

/// `TokenElevationType` を人間向けの短い名前へ。
pub fn elevation_name(t: TOKEN_ELEVATION_TYPE) -> &'static str {
    if t == ELEVATION_FULL {
        "Full"
    } else if t == ELEVATION_LIMITED {
        "Limited"
    } else if t == ELEVATION_DEFAULT {
        "Default"
    } else {
        "Unknown"
    }
}

/// トークンの Administrators が deny-only（`SE_GROUP_USE_FOR_DENY_ONLY`）か。
/// Administrators がグループに無ければ `None`。
pub fn admin_is_deny_only(token: HANDLE) -> Result<Option<bool>> {
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenGroups, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(PsexecRsError::win32_exit(
            "GetTokenInformation(TokenGroups)",
            EXIT_REMOTE_SPAWN,
        ));
    }
    // 8 バイト境界を保証するため u64 単位で確保する。
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    if unsafe {
        GetTokenInformation(
            token,
            TokenGroups,
            buf.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        )
    } == 0
    {
        // サイズが変わった場合も含め、ここでは判定不能として返す。
        return Ok(None);
    }
    let groups = unsafe { &*(buf.as_ptr() as *const TOKEN_GROUPS) };
    let mut admin_sid = [0u8; SID_MAX];
    let mut sid_len = SID_MAX as u32;
    if unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            std::ptr::null_mut(),
            admin_sid.as_mut_ptr() as *mut c_void,
            &mut sid_len,
        )
    } == 0
    {
        return Err(PsexecRsError::win32_exit(
            "CreateWellKnownSid",
            EXIT_REMOTE_SPAWN,
        ));
    }
    let entries =
        unsafe { std::slice::from_raw_parts(groups.Groups.as_ptr(), groups.GroupCount as usize) };
    let admin_sid_ptr = admin_sid.as_mut_ptr() as *mut c_void;
    for e in entries {
        if sid_equal(e.Sid, admin_sid_ptr) {
            return Ok(Some(e.Attributes & SE_GROUP_USE_FOR_DENY_ONLY as u32 != 0));
        }
    }
    Ok(None)
}

/// 2 つの SID が同一か。長さが違う場合は `EqualSid` を呼ばずに false を返す。
fn sid_equal(a: *mut c_void, b: *mut c_void) -> bool {
    if a.is_null() || b.is_null() {
        return false;
    }
    unsafe {
        let la = GetLengthSid(a);
        let lb = GetLengthSid(b);
        la != 0 && la == lb && EqualSid(a, b) != 0
    }
}

/// UAC のリンク先（昇格）トークンを複製して返す。リンクが無ければ None。
pub fn linked_token(token: HANDLE) -> Result<Option<HANDLE>> {
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TokenLinkedToken,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
    }
    if needed == 0 {
        return Ok(None);
    }
    // 8 バイト境界を保証するため u64 単位で確保する。
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    if unsafe {
        GetTokenInformation(
            token,
            TokenLinkedToken,
            buf.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        )
    } == 0
    {
        return Ok(None);
    }
    let linked = unsafe { &*(buf.as_ptr() as *const TOKEN_LINKED_TOKEN) };
    if linked.LinkedToken.is_null() {
        return Ok(None);
    }
    let mut primary: HANDLE = std::ptr::null_mut();
    let ok = unsafe {
        DuplicateTokenEx(
            linked.LinkedToken,
            TOKEN_ALL_ACCESS,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        )
    };
    unsafe {
        CloseHandle(linked.LinkedToken);
    }
    if ok == 0 {
        return Err(PsexecRsError::win32_exit(
            "DuplicateTokenEx(linked)",
            EXIT_REMOTE_SPAWN,
        ));
    }
    Ok(Some(primary))
}

/// 制限トークンを作り、整合性を Low にする。
///
/// フラグは `DISABLE_MAX_PRIVILEGE` のみ。`LUA_TOKEN` や `SidsToDisable` で
/// Administrators を deny-only にすると、呼び出し元がネットワークログオンの
/// トークンのとき子プロセスの初期化に失敗する（`0xC0000142`）。サービス用
/// ウィンドウステーション（`Service-0x0-3e7$`）の DACL が SYSTEM と
/// Administrators しか許さないためで、deny-only が成立するのはユーザー側の
/// デスクトップを使う `-i` か、SYSTEM を保持する `-s` のときだけ。
pub fn restricted_low_token(base: HANDLE) -> Result<HANDLE> {
    let mut restricted: HANDLE = std::ptr::null_mut();
    if unsafe {
        CreateRestrictedToken(
            base,
            DISABLE_MAX_PRIVILEGE,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            &mut restricted,
        )
    } == 0
    {
        return Err(PsexecRsError::win32_exit(
            "CreateRestrictedToken",
            EXIT_REMOTE_SPAWN,
        ));
    }

    // Low 整合性ラベル SID を作り、TOKEN_MANDATORY_LABEL の直後に置く。
    let mut sid = [0u8; 32];
    let mut sid_len = sid.len() as u32;
    if unsafe {
        CreateWellKnownSid(
            WinLowLabelSid,
            std::ptr::null_mut(),
            sid.as_mut_ptr() as *mut c_void,
            &mut sid_len,
        )
    } == 0
    {
        unsafe {
            CloseHandle(restricted);
        }
        return Err(PsexecRsError::win32_exit(
            "CreateWellKnownSid(WinLowLabelSid)",
            EXIT_REMOTE_SPAWN,
        ));
    }
    let label_size = std::mem::size_of::<TOKEN_MANDATORY_LABEL>();
    // SID を構造体の直後に置く。SID 全体が収まる領域を確保する（`- sizeof(DWORD)` だと
    // SID の書き込みが領域外になる）。
    let alloc = label_size + sid_len as usize;
    let mut buf = vec![0u64; alloc.div_ceil(8)];
    unsafe {
        let label = buf.as_mut_ptr() as *mut TOKEN_MANDATORY_LABEL;
        (*label).Label.Attributes = SE_GROUP_INTEGRITY as u32;
        let sid_dst = (buf.as_mut_ptr() as *mut u8).add(label_size);
        std::ptr::copy_nonoverlapping(sid.as_ptr(), sid_dst, sid_len as usize);
        (*label).Label.Sid = sid_dst as *mut c_void;
    }
    if unsafe {
        SetTokenInformation(
            restricted,
            TokenIntegrityLevel,
            buf.as_ptr() as *const c_void,
            alloc as u32,
        )
    } == 0
    {
        unsafe {
            CloseHandle(restricted);
        }
        return Err(PsexecRsError::win32_exit(
            "SetTokenInformation(TokenIntegrityLevel)",
            EXIT_REMOTE_SPAWN,
        ));
    }
    Ok(restricted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_elevation_covers_all_three_types() {
        assert_eq!(decide_elevation(ELEVATION_FULL), TokenChoice::Linked);
        assert_eq!(decide_elevation(ELEVATION_LIMITED), TokenChoice::AsIs);
        assert_eq!(decide_elevation(ELEVATION_DEFAULT), TokenChoice::AsIs);
        // 未知値は「そのまま使う」に倒す（リンクトークンを試さない）。
        assert_eq!(decide_elevation(99), TokenChoice::AsIs);
    }

    #[test]
    fn elevation_name_maps_known_values() {
        assert_eq!(elevation_name(ELEVATION_FULL), "Full");
        assert_eq!(elevation_name(ELEVATION_LIMITED), "Limited");
        assert_eq!(elevation_name(ELEVATION_DEFAULT), "Default");
        assert_eq!(elevation_name(99), "Unknown");
    }

    #[test]
    fn sid_equal_rejects_length_mismatch_and_null() {
        use windows_sys::Win32::Security::WinWorldSid;
        unsafe {
            let mut admin = [0u8; SID_MAX];
            let mut admin_len = SID_MAX as u32;
            assert_ne!(
                CreateWellKnownSid(
                    WinBuiltinAdministratorsSid,
                    std::ptr::null_mut(),
                    admin.as_mut_ptr() as *mut c_void,
                    &mut admin_len,
                ),
                0
            );
            let mut world = [0u8; SID_MAX];
            let mut world_len = SID_MAX as u32;
            assert_ne!(
                CreateWellKnownSid(
                    WinWorldSid,
                    std::ptr::null_mut(),
                    world.as_mut_ptr() as *mut c_void,
                    &mut world_len,
                ),
                0
            );
            let admin_ptr = admin.as_mut_ptr() as *mut c_void;
            let world_ptr = world.as_mut_ptr() as *mut c_void;
            assert!(sid_equal(admin_ptr, admin_ptr));
            assert!(!sid_equal(admin_ptr, world_ptr));
            assert!(!sid_equal(std::ptr::null_mut(), admin_ptr));
        }
    }
}
