// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::error::{PsexecRsError, Result};
use crate::win::{self, Wide};

/// ドメイン列挙の失敗。CLI の文言は `enumerate_hosts` が組み立てる（CLI の出力を変えない）。
#[derive(Debug, Clone)]
#[cfg_attr(not(feature = "mcp"), allow(dead_code))]
pub(crate) enum HostEnumError {
    /// 参加状態を取得できない、またはドメイン非参加。
    NotJoined(&'static str),
    /// Win32 呼び出しの失敗。`context` は失敗した API 名、`code` はその戻り値。
    Win32 {
        context: &'static str,
        code: u32,
        message: &'static str,
    },
}

/// ドメイン列挙の結果。`partial` は**列挙が途中で失敗した**ときだけ Some（部分結果）。
/// `limit` による切り捨てとは別物（こちらは `truncated`）。
#[derive(Clone)]
#[cfg_attr(not(feature = "mcp"), allow(dead_code))]
pub(crate) struct HostEnum {
    pub hosts: Vec<String>,
    pub partial: Option<HostEnumError>,
}

/// `\\*` 用にドメイン内のコンピュータアカウントを列挙する（昇順・重複排除）。
/// Computer Browser には依存せず、DC の SAM を `NetQueryDisplayInformation` で引く。
/// **0 件は成功**（`hosts` が空）。CLI 向けの「0 件はエラー」は `enumerate_hosts` が担う。
pub(crate) fn enumerate_domain_hosts() -> std::result::Result<HostEnum, HostEnumError> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_SUCH_DOMAIN};
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        NERR_Success, NetApiBufferFree, NetGetJoinInformation, NetQueryDisplayInformation,
        NetSetupDomainName, MAX_PREFERRED_LENGTH, NET_DISPLAY_MACHINE, UF_ACCOUNTDISABLE,
    };
    use windows_sys::Win32::Networking::ActiveDirectory::{DsGetDcNameW, DOMAIN_CONTROLLER_INFOW};

    unsafe {
        // 参加状態を確認する。ワークグループでは列挙しない。
        let mut name_buf: *mut u16 = std::ptr::null_mut();
        let mut join: i32 = 0;
        if NetGetJoinInformation(std::ptr::null(), &mut name_buf, &mut join) != NERR_Success {
            return Err(HostEnumError::NotJoined(
                "参加状態を取得できません。\\\\* は使えません",
            ));
        }
        let domain = if name_buf.is_null() {
            String::new()
        } else {
            let s = win::from_wide_ptr(name_buf);
            NetApiBufferFree(name_buf as *const c_void);
            s
        };
        if join != NetSetupDomainName {
            return Err(HostEnumError::NotJoined(
                "ドメインに参加していません。\\\\* は使えません",
            ));
        }

        // DC を DNS 経由で引く（Computer Browser には依存しない）
        let domain_w = Wide::new(&domain);
        let mut dci: *mut DOMAIN_CONTROLLER_INFOW = std::ptr::null_mut();
        let dc_rc = DsGetDcNameW(
            std::ptr::null(),
            domain_w.pcwstr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut dci,
        );
        if dc_rc != NERR_Success || dci.is_null() {
            // 1355 = ERROR_NO_SUCH_DOMAIN（DC 不達・DNS の SRV が引けない）
            let msg = if dc_rc == ERROR_NO_SUCH_DOMAIN {
                "ドメインコントローラに到達できません（DC 不達）。\\\\* は使えません"
            } else {
                "DC が見つかりません。\\\\* は使えません"
            };
            return Err(HostEnumError::Win32 {
                context: "DsGetDcNameW",
                code: dc_rc,
                message: msg,
            });
        }
        let dc = win::from_wide_ptr((*dci).DomainControllerName);
        NetApiBufferFree(dci as *const c_void);

        // DC の SAM を引く。level 2 = NET_DISPLAY_MACHINE。1 ページ 200 件、最大 50 ページ。
        let dc_w = Wide::new(&dc);
        let mut names: Vec<String> = Vec::new();
        let mut partial: Option<HostEnumError> = None;
        let mut index: u32 = 0;
        for _ in 0..50 {
            let mut buf: *mut c_void = std::ptr::null_mut();
            let mut read: u32 = 0;
            let rc = NetQueryDisplayInformation(
                dc_w.pcwstr(),
                2,
                index,
                200,
                MAX_PREFERRED_LENGTH,
                &mut read,
                &mut buf,
            );
            if rc != NERR_Success && rc != ERROR_MORE_DATA {
                // 部分成功で確定して続行する。ただし「途中で切れた」ことを記録する
                // （無言の切り捨てにしない。CLI の出力は変えない）。
                if !buf.is_null() {
                    NetApiBufferFree(buf as *const c_void);
                }
                partial = Some(HostEnumError::Win32 {
                    context: "NetQueryDisplayInformation",
                    code: rc,
                    message: "列挙が途中で中断しました（部分結果）",
                });
                break;
            }
            if read == 0 || buf.is_null() {
                if !buf.is_null() {
                    NetApiBufferFree(buf as *const c_void);
                }
                break;
            }
            let arr = buf as *const NET_DISPLAY_MACHINE;
            let mut next = index;
            for i in 0..read as usize {
                let e = &*arr.add(i);
                next = e.usri2_next_index;
                // 無効アカウントは除外
                if e.usri2_name.is_null() || e.usri2_flags & UF_ACCOUNTDISABLE != 0 {
                    continue;
                }
                // コンピュータアカウントは末尾が `$`
                let mut name = win::from_wide_ptr(e.usri2_name);
                if let Some(stripped) = name.strip_suffix('$') {
                    name = stripped.to_string();
                }
                if !name.is_empty() && !name.eq_ignore_ascii_case(&domain) {
                    names.push(name);
                }
            }
            NetApiBufferFree(buf as *const c_void);
            if next == index {
                // NextIndex が進まない → 無限ループ回避
                break;
            }
            index = next;
            if rc != ERROR_MORE_DATA {
                break;
            }
        }

        Ok(HostEnum {
            hosts: normalize_hosts(names, &domain),
            partial,
        })
    }
}

/// CLI の `\\*` 用。0 件・非参加・DC 不達を Args（-2）にまとめる（既存の文言を維持）。
/// 部分結果（`partial`）は従来どおり黙って使う（CLI の出力を変えない）。
pub(crate) fn enumerate_hosts() -> Result<Vec<String>> {
    match enumerate_domain_hosts() {
        Ok(e) if e.hosts.is_empty() => Err(PsexecRsError::Args(
            "列挙できませんでした。\\\\* は使えません".into(),
        )),
        Ok(e) => Ok(e.hosts),
        Err(HostEnumError::NotJoined(m)) => Err(PsexecRsError::Args(m.into())),
        Err(HostEnumError::Win32 { message, .. }) => Err(PsexecRsError::Args(message.into())),
    }
}

/// 列挙結果から空文字とドメイン名自身を除き、昇順・重複排除する。
fn normalize_hosts(raw: Vec<String>, domain: &str) -> Vec<String> {
    let mut names: Vec<String> = raw
        .into_iter()
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(domain))
        .collect();
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_hosts_sorts_and_dedupes() {
        let raw = vec!["B", "a", "DOMAIN", "", "A", "a"]
            .into_iter()
            .map(String::from)
            .collect();
        // 空文字とドメイン名自身（大文字小文字を問わず）を除き、昇順・重複排除
        assert_eq!(normalize_hosts(raw, "DOMAIN"), vec!["A", "B", "a"]);
    }
}
