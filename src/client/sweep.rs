// SPDX-License-Identifier: MIT OR Apache-2.0
use std::time::Duration;

use crate::consts::SERVICE_PREFIX;
use crate::win::{self, Wide};
use windows_sys::Win32::Storage::FileSystem::DeleteFileW;

/// `\\host\ADMIN$` の古い転送ファイル（`psexec_rs_*_*`、作成から 1 時間より前）を削除する。
/// 削除失敗は無視する。1 個以上消したら stderr に 1 行出す。
///
/// サービス本体 `psexec_rs_<hex>.exe` は `_` を含まないためパターンに一致せず対象外。
pub(super) fn sweep_old_files(host: &str) {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        DeleteFileW, FindClose, FindFirstFileW, FindNextFileW, WIN32_FIND_DATAW,
    };

    let pattern = format!("\\\\{}\\ADMIN$\\{}*_*", host, SERVICE_PREFIX);
    let pattern_w = Wide::new(&pattern);
    // 1 時間 = 3600 * 10^7 (100ns 単位)
    let threshold = now_filetime().saturating_sub(3600 * 10_000_000);

    let mut count = 0u32;
    unsafe {
        let mut fd: WIN32_FIND_DATAW = std::mem::zeroed();
        let h = FindFirstFileW(pattern_w.pcwstr(), &mut fd);
        if h == INVALID_HANDLE_VALUE {
            return;
        }
        loop {
            // CopyFileW は元ファイルの mtime を引き継ぐため、作成時刻で判定する。
            if filetime_u64(fd.ftCreationTime) < threshold {
                let name = win::from_wide_ptr(fd.cFileName.as_ptr());
                let path = format!("\\\\{}\\ADMIN$\\{}", host, name);
                let path_w = Wide::new(&path);
                if DeleteFileW(path_w.pcwstr()) != 0 {
                    count += 1;
                }
                // 失敗（使用中・権限なし・読み取り専用）は無視する
            }
            if FindNextFileW(h, &mut fd) == 0 {
                break;
            }
        }
        FindClose(h);
    }

    if count > 0 {
        crate::log_debug!("[debug] old transfer files deleted: {}", count);
    }
}

/// サービス本体の exe 名（`psexec_rs_<8hex>.exe` / `psexec_rs_d_<8hex>.exe`）か。
/// `-c` のアプリ転送（`psexec_rs_<hash>_<name>`）を巻き込まないために厳密に判定する。
fn is_service_exe_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix(SERVICE_PREFIX) else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(".exe") else {
        return false;
    };
    let rest = rest.strip_prefix("d_").unwrap_or(rest);
    rest.len() == 8 && rest.bytes().all(|b| b.is_ascii_hexdigit())
}

/// サービス本体の孤児 exe（`psexec_rs_*.exe`）を掃除する。
///
/// 失敗した run が copy 直後（`known.txt` 追記前）に中断すると、known に載らない
/// サービス exe が残る。作成から `ORPHAN_EXE_GRACE_SECS` 以上経ったものを対象にし、
/// 実行中で削除できないファイル（アクセス拒否）は無視する。
/// 1 個以上消したら削除件数を返す。
pub(super) fn sweep_orphan_service_exes(host: &str, now_ft: u64) -> u32 {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        DeleteFileW, FindClose, FindFirstFileW, FindNextFileW, WIN32_FIND_DATAW,
    };

    let host = host.trim_start_matches('\\');
    let pattern = format!("\\\\{}\\ADMIN$\\{}*.exe", host, SERVICE_PREFIX);
    let pattern_w = Wide::new(&pattern);
    let age_ticks = ORPHAN_EXE_GRACE_SECS.saturating_mul(10_000_000);
    let cutoff = now_ft.saturating_sub(age_ticks);
    let mut count = 0u32;
    unsafe {
        let mut fd: WIN32_FIND_DATAW = std::mem::zeroed();
        let h = FindFirstFileW(pattern_w.pcwstr(), &mut fd);
        if h == INVALID_HANDLE_VALUE {
            return 0;
        }
        loop {
            let name = win::from_wide_ptr(fd.cFileName.as_ptr());
            if is_service_exe_name(&name) && filetime_u64(fd.ftCreationTime) <= cutoff {
                let path = format!("\\\\{}\\ADMIN$\\{}", host, name);
                let path_w = Wide::new(&path);
                if DeleteFileW(path_w.pcwstr()) != 0 {
                    count += 1;
                }
                // 実行中（アクセス拒否）・権限なし等は無視する。
            }
            if FindNextFileW(h, &mut fd) == 0 {
                break;
            }
        }
        FindClose(h);
    }
    if count > 0 {
        crate::log_debug!("[debug] orphan service exes deleted: {}", count);
    }
    count
}

/// `ADMIN$` の実パス（通常 `C:\Windows`）からシステムドライブを判定し、
/// 既知サービス名リストの置き場 `\\host\<drive>$\ProgramData\psexec_rs` を作る。
/// C ドライブ固定を避けるため、ドライブレターは `admin_dir` の先頭から取る。
/// ACL は SYSTEM と Administrators のみ。
pub(super) fn known_root(host: &str, admin_dir: &str) -> String {
    let bytes = admin_dir.as_bytes();
    let drive = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        (bytes[0] as char).to_ascii_uppercase()
    } else {
        'C'
    };
    format!(
        "\\\\{}\\{}$\\ProgramData\\psexec_rs",
        host.trim_start_matches('\\'),
        drive
    )
}

fn known_path(root: &str) -> String {
    format!("{}\\known.txt", root)
}

/// パスに SYSTEM / Builtin Administrators のみの保護 DACL を設定する（失敗は無視）。
fn restrict_known_dacl(path: &str, sddl: &str) -> bool {
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION,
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

fn restrict_known_dir_acl(dir: &str) {
    let _ = restrict_known_dacl(dir, "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
}

fn restrict_known_file_acl(path: &str) {
    let _ = restrict_known_dacl(path, "D:P(A;;FA;;;SY)(A;;FA;;;BA)");
}

/// 既知リストの有効期限（ファイル更新時刻から 24 時間、UTC の絶対時刻で比較）。
const KNOWN_TTL_SECS: u64 = 24 * 3600;

pub(super) fn read_known(root: &str) -> Vec<String> {
    let path = known_path(root);
    use std::io::Read;
    // SMB 越しの往復を減らすため、open は 1 回だけにする。
    let mut f = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                crate::log_debug!("[debug] known.txt open failed path={}: {}", path, e);
            }
            return Vec::new();
        }
    };
    // ファイル更新時刻から 24 時間を超えたら行を使わない（UTC の絶対時刻で比較）。
    let stale = f
        .metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .map(|m| {
            std::time::SystemTime::now()
                .duration_since(m)
                .map(|d| d > Duration::from_secs(KNOWN_TTL_SECS))
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if stale {
        return Vec::new();
    }
    let mut text = String::new();
    let _ = f.read_to_string(&mut text);
    text.lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// 既知リストを書き直す。空になったらファイルを消す（空行を残さない）。
pub(super) fn write_known(root: &str, names: &[String]) {
    let path = known_path(root);
    if names.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    if let Err(e) = std::fs::create_dir_all(root) {
        crate::log_debug!("[debug] known.txt create_dir failed path={}: {}", root, e);
        return;
    }
    restrict_known_dir_acl(root);
    let mut body = String::new();
    for n in names {
        let t = n.trim();
        if t.is_empty() {
            continue;
        }
        body.push_str(t);
        body.push('\n');
    }
    if let Err(e) = std::fs::write(&path, body) {
        crate::log_debug!("[debug] known.txt write failed path={}: {}", path, e);
    } else {
        restrict_known_file_acl(&path);
    }
}

/// サービス作成成功後に名前を 1 行追記する。書けなくても実行は続ける。
pub(super) fn append_known_service(root: &str, name: &str) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    let path = known_path(root);
    if let Err(e) = std::fs::create_dir_all(root) {
        crate::log_debug!("[debug] known.txt create_dir failed path={}: {}", root, e);
        return;
    }
    restrict_known_dir_acl(root);
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if !lines.iter().any(|l| l.eq_ignore_ascii_case(name)) {
        lines.push(name.to_string());
    }
    let mut body = String::new();
    for l in lines {
        body.push_str(&l);
        body.push('\n');
    }
    if let Err(e) = std::fs::write(&path, body) {
        crate::log_debug!("[debug] known.txt append failed path={}: {}", path, e);
    } else {
        restrict_known_file_acl(&path);
    }
}

/// 孤児 exe 掃除の猶予（リモート作成時刻から 60 秒）。並列実行中の転送を巻き込まない。
/// `CopyFileW` は転送元の古い mtime を引き継ぐため、転送時刻を表す作成時刻を使う。
const ORPHAN_EXE_GRACE_SECS: u64 = 60;

/// known.txt の行をサービス名として安全にファイル名へ使えるか。
pub(super) fn safe_known_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && n.len() <= 256
        && n != "."
        && n != ".."
        && !n.chars().any(|c| {
            c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
}

/// known 行に対応する孤児 exe の後始末結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KnownExeOutcome {
    /// exe が無い（known 行だけ残っていた）→ 行を消す。
    Absent,
    /// exe が若い / 削除失敗 → exe と行の両方を残す。
    Keep,
    /// 作成から 60 秒以上経った exe を削除できた → 行も消す。
    Deleted,
}

/// known 名 `<name>` に対応する `\\host\ADMIN$\<name>.exe` を調べる。
/// サービスが既に無い行だけ呼ぶ。作成から 60 秒以上なら削除し、削除成功時だけ行を消す。
pub(super) fn sweep_known_exe(host: &str, name: &str, now_ft: u64) -> KnownExeOutcome {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesExW, GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA,
    };

    let path = format!(
        "\\\\{}\\ADMIN$\\{}.exe",
        host.trim_start_matches('\\'),
        name
    );
    let w = Wide::new(&path);
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    let ok = unsafe {
        GetFileAttributesExW(
            w.pcwstr(),
            GetFileExInfoStandard,
            &mut data as *mut WIN32_FILE_ATTRIBUTE_DATA as *mut std::ffi::c_void,
        )
    };
    if ok == 0 {
        let code = crate::win::last_error();
        return if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
            KnownExeOutcome::Absent
        } else {
            // 一時的な SMB エラー等で行を失わない（次回再試行）。
            KnownExeOutcome::Keep
        };
    }
    let age_ticks = ORPHAN_EXE_GRACE_SECS.saturating_mul(10_000_000);
    let old = filetime_u64(data.ftCreationTime) <= now_ft.saturating_sub(age_ticks);
    if !old {
        return KnownExeOutcome::Keep;
    }
    if unsafe { DeleteFileW(w.pcwstr()) } != 0 {
        KnownExeOutcome::Deleted
    } else {
        KnownExeOutcome::Keep
    }
}

fn filetime_u64(ft: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// 現在時刻を FILETIME（1601-01-01 からの 100ns 単位）で返す。
pub(super) fn now_filetime() -> u64 {
    const EPOCH_DIFF: u64 = 116_444_736_000_000_000; // 1601 -> 1970
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    d.as_secs() * 10_000_000 + (d.subsec_nanos() as u64) / 100 + EPOCH_DIFF
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_exe_name_filter_excludes_app_copies() {
        assert!(is_service_exe_name("psexec_rs_deadbeef.exe"));
        assert!(is_service_exe_name("psexec_rs_d_deadbeef.exe"));
        assert!(!is_service_exe_name("psexec_rs_12345678_cmd.exe"));
        assert!(!is_service_exe_name("psexec_rs_orphanunk03.exe"));
    }

    #[test]
    fn known_root_follows_admin_dir_drive() {
        assert_eq!(
            known_root("\\\\srv01", "C:\\Windows"),
            "\\\\srv01\\C$\\ProgramData\\psexec_rs"
        );
        assert_eq!(
            known_root("srv01", "D:\\Windows"),
            "\\\\srv01\\D$\\ProgramData\\psexec_rs"
        );
        // 想定外の形式は C にフォールバックする。
        assert_eq!(
            known_root("srv01", "relative"),
            "\\\\srv01\\C$\\ProgramData\\psexec_rs"
        );
        assert_eq!(
            known_path("\\\\srv01\\C$\\ProgramData\\psexec_rs"),
            "\\\\srv01\\C$\\ProgramData\\psexec_rs\\known.txt"
        );
    }

    #[test]
    fn known_name_rejects_path_and_control_characters() {
        assert!(safe_known_name("psexec_rs_deadbeef"));
        assert!(safe_known_name("  psexec_rs_deadbeef  "));
        assert!(!safe_known_name(""));
        assert!(!safe_known_name(".."));
        assert!(!safe_known_name("a\\b"));
        assert!(!safe_known_name("a/b"));
        assert!(!safe_known_name("a:b"));
        assert!(!safe_known_name("a*b"));
        assert!(!safe_known_name("a\nb"));
        assert!(!safe_known_name(&"a".repeat(257)));
    }
}
