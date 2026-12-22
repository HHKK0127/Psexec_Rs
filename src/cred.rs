//! `cred` サブコマンド: Windows Credential Manager への保存・削除・一覧。
//!
//! MCP からは `--profile` 経由で参照する。パスワードを argv に載せないための入口。

use windows_sys::Win32::Security::Credentials::{
    CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW, CREDENTIALW,
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
};

use crate::consts::CRED_PREFIX;
use crate::error::EXIT_ARGS;
use crate::win::{from_wide_ptr, last_error, Wide};

/// Credential Manager のターゲット名（`psexec_rs/<profile>`）。
pub fn target_name(profile: &str) -> String {
    format!("{}{}", CRED_PREFIX, profile)
}

/// `cred` サブコマンド本体。argv[1..] を受ける。
pub fn main(args: &[String]) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("set") => set(args.get(1).map(|s| s.as_str())),
        Some("del") | Some("delete") | Some("rm") => del(args.get(1).map(|s| s.as_str())),
        Some("list") | Some("ls") => list(),
        _ => {
            teprintln!("usage: psexec_rs cred <set|del|list> [profile]");
            EXIT_ARGS
        }
    }
}

fn set(profile: Option<&str>) -> i32 {
    let Some(profile) = profile.filter(|p| !p.is_empty()) else {
        teprintln!("[!] cred set: profile を指定してください");
        return EXIT_ARGS;
    };
    let password = match crate::client::prompt_password() {
        Ok(p) => zeroize::Zeroizing::new(p),
        Err(e) => {
            teprintln!("[!] {}", e);
            return e.code();
        }
    };
    if password.is_empty() {
        teprintln!("[!] cred set: パスワードが空です");
        return EXIT_ARGS;
    }
    if write(profile, password.as_str()) {
        teprintln!("[+] cred set: {}", target_name(profile));
        0
    } else {
        teprintln!(
            "[!] cred set: CredWrite に失敗しました (os error {})",
            last_error()
        );
        -1
    }
}

fn del(profile: Option<&str>) -> i32 {
    let Some(profile) = profile.filter(|p| !p.is_empty()) else {
        teprintln!("[!] cred del: profile を指定してください");
        return EXIT_ARGS;
    };
    let target = Wide::new(&target_name(profile));
    if unsafe { CredDeleteW(target.pcwstr(), CRED_TYPE_GENERIC, 0) } != 0 {
        teprintln!("[+] cred del: {}", target_name(profile));
        0
    } else {
        teprintln!("[!] cred del: 見つかりません (os error {})", last_error());
        -1
    }
}

fn list() -> i32 {
    let filter = Wide::new(&format!("{}*", CRED_PREFIX));
    let mut count: u32 = 0;
    let mut ptr: *mut *mut CREDENTIALW = std::ptr::null_mut();
    // 0 件だと ERROR_NOT_FOUND で失敗するため、その場合は無言で 0。
    if unsafe { CredEnumerateW(filter.pcwstr(), 0, &mut count, &mut ptr) } == 0 || ptr.is_null() {
        return 0;
    }
    unsafe {
        for i in 0..count as usize {
            let cred = *ptr.add(i);
            if cred.is_null() {
                continue;
            }
            let name = from_wide_ptr((*cred).TargetName);
            if let Some(p) = name.strip_prefix(CRED_PREFIX) {
                tprintln!("{}", p);
            }
        }
        CredFree(ptr as *const _);
    }
    0
}

/// `--profile` 用にパスワードを読む。見つからなければ None。
pub fn read(profile: &str) -> Option<zeroize::Zeroizing<String>> {
    let target = Wide::new(&target_name(profile));
    let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
    if unsafe { CredReadW(target.pcwstr(), CRED_TYPE_GENERIC, 0, &mut ptr) } == 0 || ptr.is_null() {
        return None;
    }
    let cred = unsafe { &*ptr };
    let bytes: &[u8] = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize) }
    };
    let s = String::from_utf8_lossy(bytes).into_owned();
    unsafe {
        CredFree(ptr as *const _);
    }
    Some(zeroize::Zeroizing::new(s))
}

fn write(profile: &str, password: &str) -> bool {
    let mut target = Wide::new(&target_name(profile));
    let mut user = Wide::new("");
    let mut blob = password.as_bytes().to_vec();
    let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
    cred.Type = CRED_TYPE_GENERIC;
    cred.TargetName = target.pwstr();
    cred.CredentialBlobSize = blob.len() as u32;
    cred.CredentialBlob = blob.as_mut_ptr();
    cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
    cred.UserName = user.pwstr();
    let ok = unsafe { CredWriteW(&cred, 0) } != 0;
    // 平文をゼロ化する
    for b in blob.iter_mut() {
        *b = 0;
    }
    ok
}
