//! `PendingFileRenameOperations` の選択掃除。
//!
//! 対象機のサービスが `MoveFileExW(MOVEFILE_DELAY_UNTIL_REBOOT)` で登録した
//! 再起動時削除のうち、対応ファイルが既に存在しない（＝無意味な）エントリだけを
//! 取り除く。他製品のエントリや順序は変えない。

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_QUERY_VALUE, KEY_SET_VALUE, REG_MULTI_SZ,
};

use crate::win::Wide;

const SUBKEY: &str = "SYSTEM\\CurrentControlSet\\Control\\Session Manager";
const VALUE: &str = "PendingFileRenameOperations";
/// 我々が転送・配置するファイルの接頭辞（`\??\` を除いた形）のフォールバック。
const PREFIX: &str = "C:\\Windows\\psexec_rs_";

fn windows_prefix() -> String {
    std::env::var("SystemRoot")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| format!("{}\\psexec_rs_", s.trim_end_matches('\\')))
        .unwrap_or_else(|| PREFIX.to_string())
}

/// 無意味になった自ツールの再起動時削除エントリを取り除く。失敗は無視する。
pub fn sweep() {
    unsafe {
        let sub = Wide::new(SUBKEY);
        let mut key: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            sub.pcwstr(),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return;
        }
        let name = Wide::new(VALUE);

        // サイズと型を取得する。存在しなければ何もしない。
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        if RegQueryValueExW(
            key,
            name.pcwstr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        ) != ERROR_SUCCESS
            || ty != REG_MULTI_SZ
            || len < 2
        {
            RegCloseKey(key);
            return;
        }

        let mut buf = vec![0u8; len as usize];
        if RegQueryValueExW(
            key,
            name.pcwstr(),
            std::ptr::null(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut len,
        ) != ERROR_SUCCESS
            || ty != REG_MULTI_SZ
        {
            RegCloseKey(key);
            return;
        }

        let wide: &[u16] = std::slice::from_raw_parts(buf.as_ptr() as *const u16, len as usize / 2);
        let (kept, removed) = filter_pairs(wide);
        if removed > 0 {
            // 末尾の二重 NUL を含めたバイト数を渡す。
            let bytes = (kept.len() * 2) as u32;
            let _ = RegSetValueExW(
                key,
                name.pcwstr(),
                0,
                REG_MULTI_SZ,
                kept.as_ptr() as *const u8,
                bytes,
            );
        }
        RegCloseKey(key);
    }
}

/// 生の MULTI_SZ（u16 列）をペア単位で読み、無意味な自ツールの削除ペアを除いた
/// u16 列を返す。返り値は (新しい列, 除去したペア数)。除去 0 件なら列は元と同一。
///
/// delete エントリの dest は空文字なので、通常の MULTI_SZ パーサのように
/// 空文字で打ち切ってはいけない。
fn filter_pairs(wide: &[u16]) -> (Vec<u16>, usize) {
    let mut kept: Vec<u16> = Vec::new();
    let mut removed = 0usize;
    let mut pos = 0usize;
    let n = wide.len();
    while pos < n {
        // source
        let s0 = pos;
        while pos < n && wide[pos] != 0 {
            pos += 1;
        }
        if pos >= n {
            break;
        }
        let src = String::from_utf16_lossy(&wide[s0..pos]);
        pos += 1;
        // destination（空を許す）
        let d0 = pos;
        while pos < n && wide[pos] != 0 {
            pos += 1;
        }
        let dst = String::from_utf16_lossy(&wide[d0..pos]);
        if pos < n {
            pos += 1;
        }
        if should_remove(&src) {
            removed += 1;
        } else {
            push_str(&mut kept, &src);
            push_str(&mut kept, &dst);
        }
        // リスト終端（次が空文字）なら止める
        if pos < n && wide[pos] == 0 {
            break;
        }
    }
    // MULTI_SZ の終端（二重 NUL）。全削除で空になった場合も [0, 0] にする。
    if kept.is_empty() {
        kept.push(0);
    }
    kept.push(0);
    (kept, removed)
}

fn push_str(v: &mut Vec<u16>, s: &str) {
    v.extend(s.encode_utf16());
    v.push(0);
}

/// 自ツールの再起動時削除で、対応ファイルが既に存在しないものか。
fn should_remove(src: &str) -> bool {
    // MoveFileExW は対象が存在する時点で `*1` を前置する。
    let s = src
        .strip_prefix("*1")
        .or_else(|| src.strip_prefix('*'))
        .unwrap_or(src);
    let Some(path) = s.strip_prefix("\\??\\") else {
        return false;
    };
    // パスは大文字小文字を問わない。Windows ディレクトリは SystemRoot に従う。
    let prefix = windows_prefix();
    let Some(head) = path.get(..prefix.len()) else {
        return false;
    };
    if !head.eq_ignore_ascii_case(&prefix) {
        return false;
    }
    let w = Wide::new(path);
    let attrs = unsafe { GetFileAttributesW(w.pcwstr()) };
    if attrs != INVALID_FILE_ATTRIBUTES {
        return false;
    }
    // アクセス拒否などで属性を取得できない場合は、存在しないと断定しない。
    matches!(
        crate::win::last_error(),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn multi(items: &[&str]) -> Vec<u16> {
        let mut v = Vec::new();
        for s in items {
            v.extend(s.encode_utf16());
            v.push(0);
        }
        v.push(0);
        v
    }

    #[test]
    fn test_filter_pairs_removes_only_missing_psexec_files() {
        // 存在しない自ツール削除（`*1` 前置）だけ除去し、他は順序ごと残す
        let input = multi(&[
            "*1\\??\\C:\\Windows\\psexec_rs_dead_unittest_zzz.exe",
            "",
            "\\??\\C:\\Temp\\foo.tmp",
            "\\??\\C:\\Temp\\bar.tmp",
        ]);
        let (kept, removed) = filter_pairs(&input);
        assert_eq!(removed, 1);
        assert_eq!(
            kept,
            multi(&["\\??\\C:\\Temp\\foo.tmp", "\\??\\C:\\Temp\\bar.tmp"])
        );
    }

    #[test]
    fn test_filter_pairs_all_removed_is_empty_double_nul() {
        let input = multi(&["*1\\??\\C:\\Windows\\psexec_rs_dead_unittest_zzz.exe", ""]);
        let (kept, removed) = filter_pairs(&input);
        assert_eq!(removed, 1);
        assert_eq!(kept, vec![0, 0]);
    }

    #[test]
    fn test_filter_pairs_no_change_is_identical() {
        let input = multi(&["\\??\\C:\\Temp\\foo.tmp", "\\??\\C:\\Temp\\bar.tmp"]);
        let (kept, removed) = filter_pairs(&input);
        assert_eq!(removed, 0);
        assert_eq!(kept, input);
    }
}
