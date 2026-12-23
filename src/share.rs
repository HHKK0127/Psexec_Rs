use std::ffi::c_void;
use std::io::Read;
use std::mem::size_of;
use std::path::Path;

use sha2::{Digest, Sha256};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BAD_NETPATH, ERROR_LOGON_FAILURE, ERROR_NETWORK_UNREACHABLE,
    ERROR_SESSION_CREDENTIAL_CONFLICT,
};
use windows_sys::Win32::NetworkManagement::NetManagement::NetApiBufferFree;
use windows_sys::Win32::NetworkManagement::WNet::{
    WNetAddConnection2W, WNetCancelConnection2W, NETRESOURCEW, RESOURCETYPE_ANY, RESOURCETYPE_DISK,
};
use windows_sys::Win32::Storage::FileSystem::{
    CopyFileW, DeleteFileW, GetFileAttributesExW, GetFileExInfoStandard, GetFileVersionInfoSizeW,
    GetFileVersionInfoW, NetShareGetInfo, VerQueryValueW, SHARE_INFO_2, VS_FIXEDFILEINFO,
    WIN32_FILE_ATTRIBUTE_DATA,
};

use crate::error::{PsexecRsError, Result, EXIT_CONNECT_TIMEOUT};
use crate::win::{from_wide_ptr, Wide};

/// ホスト名として許可する文字（英数字・`-`・`.`・`_`・`:`）。`\` `/` `,` 空白・制御文字は拒否。
pub(crate) fn valid_host_name(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b':'))
}

/// 最終更新時刻（ftLastWriteTime）。無ければ None。
fn write_time(path: &str) -> Option<u64> {
    let w = Wide::new(path);
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    if unsafe {
        GetFileAttributesExW(
            w.pcwstr(),
            GetFileExInfoStandard,
            &mut data as *mut WIN32_FILE_ATTRIBUTE_DATA as *mut c_void,
        )
    } == 0
    {
        return None;
    }
    Some(
        ((data.ftLastWriteTime.dwHighDateTime as u64) << 32)
            | data.ftLastWriteTime.dwLowDateTime as u64,
    )
}

/// バージョン資源の FileVersion (MS, LS)。無ければ None。
fn file_version(path: &str) -> Option<(u32, u32)> {
    let w = Wide::new(path);
    let mut handle = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(w.pcwstr(), &mut handle) };
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(w.pcwstr(), 0, size, buf.as_mut_ptr() as *mut c_void) } == 0 {
        return None;
    }
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let sub = Wide::new("\\");
    if unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const c_void,
            sub.pcwstr(),
            &mut ptr,
            &mut len,
        )
    } == 0
        || ptr.is_null()
        || len < size_of::<VS_FIXEDFILEINFO>() as u32
    {
        return None;
    }
    let info = unsafe { &*(ptr as *const VS_FIXEDFILEINFO) };
    Some((info.dwFileVersionMS, info.dwFileVersionLS))
}

/// ローカルの方が新しいか。バージョン優先、無ければ更新日時で判定する。
fn local_newer(local: &str, remote: &str) -> bool {
    match (file_version(local), file_version(remote)) {
        (Some(a), Some(b)) => a > b,
        _ => match (write_time(local), write_time(remote)) {
            (Some(a), Some(b)) => a > b,
            // 判定できないときはコピーする
            _ => true,
        },
    }
}

/// ホストへのセッション。Drop で切断する。
pub struct Session {
    pub host: String,
    connected: Vec<String>,
}

impl Drop for Session {
    fn drop(&mut self) {
        for path in self.connected.drain(..) {
            let w = Wide::new(&path);
            unsafe {
                WNetCancelConnection2W(w.pcwstr(), 0, 1);
            }
        }
    }
}

/// `WNetAddConnection2W` が 1219（既存セッションの資格情報競合）を返したときの扱い。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conflict1219 {
    /// 資格情報を明示していないので、既存セッションの identity のまま続行する。
    Allow,
    /// `-u` を明示したので、既存セッションの identity で走らせず認証失敗にする。
    AuthFail,
}

impl Conflict1219 {
    fn result(self, host: &str) -> Result<()> {
        match self {
            Self::Allow => Ok(()),
            Self::AuthFail => Err(PsexecRsError::Auth(format!(
                "既存の SMB セッションが別の資格情報で張られています (1219)。\n    net use \\\\{}\\IPC$ /delete してから再実行してください。",
                host
            ))),
        }
    }
}

/// 1219 の判定。`-u` 明示時だけ失敗にする。
///
/// `WNetCancelConnection2W` で張り直す案は採らない。ユーザーが自分で張った
/// 既存セッションを黙って切ることになり、別の事故になるため。
fn classify_1219(explicit_cred: bool) -> Conflict1219 {
    if explicit_cred {
        Conflict1219::AuthFail
    } else {
        Conflict1219::Allow
    }
}

fn connect_one(
    host: &str,
    share: &str,
    user: Option<&str>,
    pass: Option<&str>,
    kind: u32,
) -> Result<(String, bool)> {
    let mut remote = Wide::new(&format!("\\\\{}\\{}", host, share));
    let user_w = user.map(Wide::new);
    // drop でゼロ化される（早期 return でも潰れる）
    let pass_w = pass.map(|p| zeroize::Zeroizing::new(Wide::new(p)));

    let nr = NETRESOURCEW {
        dwScope: 0,
        dwType: kind,
        dwDisplayType: 0,
        dwUsage: 0,
        lpLocalName: std::ptr::null_mut(),
        lpRemoteName: remote.pwstr(),
        lpComment: std::ptr::null_mut(),
        lpProvider: std::ptr::null_mut(),
    };

    let rc = unsafe {
        WNetAddConnection2W(
            &nr,
            pass_w
                .as_ref()
                .map(|w| w.pcwstr())
                .unwrap_or(std::ptr::null()),
            user_w
                .as_ref()
                .map(|w| w.pcwstr())
                .unwrap_or(std::ptr::null()),
            0,
        )
    };

    let path = format!("\\\\{}\\{}", host, share);
    if rc == 0 {
        Ok((path, true))
    } else if rc == ERROR_SESSION_CREDENTIAL_CONFLICT {
        classify_1219(user.is_some()).result(host)?;
        // 既存セッションを利用しただけで、こちらで張った接続ではない。
        // Drop で WNetCancelConnection2W を呼ぶと、ユーザーが自分で張った
        // 既存セッションを切ってしまうため、後始末の対象にしない。
        Ok((path, false))
    } else if rc == ERROR_LOGON_FAILURE || rc == ERROR_ACCESS_DENIED {
        // 認証失敗（資格情報が違う / アクセス権不足）。5 も返るため断定はしない。
        Err(PsexecRsError::Auth(format!(
            "WNetAddConnection2({}) failed (os error {})",
            share, rc
        )))
    } else {
        let msg = format!(
            "WNetAddConnection2({}) failed: {}",
            share,
            std::io::Error::from_raw_os_error(rc as i32)
        );
        Err(match rc {
            // 到達不能
            ERROR_NETWORK_UNREACHABLE => PsexecRsError::ConnectTimeout(msg),
            // 共有が見つからない（53）はコピー失敗、その他も既定でコピー失敗扱い
            ERROR_BAD_NETPATH => PsexecRsError::CopySelf(msg),
            _ => PsexecRsError::CopySelf(msg),
        })
    }
}

/// 対象の TCP 445 に接続できるか、timeout_secs 秒で判定する。
/// 接続できたら Ok、名前解決不能・タイムアウト・全滅なら ConnectTimeout。
/// プローブ用ソケットは閉じるので、直後に WNetAddConnection2W で認証する。
pub fn probe_smb(host: &str, timeout_secs: u32) -> Result<()> {
    use std::ffi::CString;
    use windows_sys::Win32::Networking::WinSock::{
        closesocket, connect, freeaddrinfo, getaddrinfo, getsockopt, ioctlsocket, select, socket,
        WSACleanup, WSAGetLastError, WSAStartup, ADDRINFOA, FD_SET, FIONBIO, INVALID_SOCKET,
        SOL_SOCKET, SO_ERROR, TIMEVAL, WSADATA, WSAEWOULDBLOCK,
    };

    struct WsaGuard;
    impl Drop for WsaGuard {
        fn drop(&mut self) {
            unsafe {
                WSACleanup();
            }
        }
    }

    unsafe {
        let mut data: WSADATA = std::mem::zeroed();
        if WSAStartup(0x0202, &mut data) != 0 {
            return Err(PsexecRsError::win32_exit(
                "WSAStartup",
                EXIT_CONNECT_TIMEOUT,
            ));
        }
        let _wsa = WsaGuard;

        let node = CString::new(host).map_err(|_| PsexecRsError::Args("invalid host".into()))?;
        let service = CString::new("445").unwrap();
        let hints = ADDRINFOA {
            ai_family: windows_sys::Win32::Networking::WinSock::AF_UNSPEC as i32,
            ai_socktype: windows_sys::Win32::Networking::WinSock::SOCK_STREAM,
            ..Default::default()
        };
        let mut res: *mut ADDRINFOA = std::ptr::null_mut();
        if getaddrinfo(
            node.as_ptr() as *const u8,
            service.as_ptr() as *const u8,
            &hints,
            &mut res,
        ) != 0
            || res.is_null()
        {
            // 名前解決できない → 即タイムアウト扱い
            return Err(PsexecRsError::ConnectTimeout(host.to_string()));
        }

        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs as u64);
        let mut cur = res;
        let mut ok = false;
        while !cur.is_null() {
            let ai = &*cur;
            let s = socket(ai.ai_family, ai.ai_socktype, ai.ai_protocol);
            if s != INVALID_SOCKET {
                let mut mode: u32 = 1;
                ioctlsocket(s, FIONBIO, &mut mode);
                let mut connected = connect(s, ai.ai_addr, ai.ai_addrlen as i32) == 0;
                if !connected && WSAGetLastError() == WSAEWOULDBLOCK {
                    let rem = deadline.saturating_duration_since(std::time::Instant::now());
                    if !rem.is_zero() {
                        let tv = TIMEVAL {
                            tv_sec: rem.as_secs() as i32,
                            tv_usec: rem.subsec_micros() as i32,
                        };
                        let mut wset = FD_SET {
                            fd_count: 1,
                            fd_array: [0; 64],
                        };
                        wset.fd_array[0] = s;
                        let n = select(
                            0,
                            std::ptr::null_mut(),
                            &mut wset,
                            std::ptr::null_mut(),
                            &tv,
                        );
                        if n > 0 {
                            let mut err: i32 = 0;
                            let mut len = size_of::<i32>() as i32;
                            getsockopt(
                                s,
                                SOL_SOCKET,
                                SO_ERROR,
                                &mut err as *mut i32 as *mut u8,
                                &mut len,
                            );
                            connected = err == 0;
                        }
                    }
                }
                closesocket(s);
                if connected {
                    ok = true;
                    break;
                }
            }
            cur = ai.ai_next;
        }
        freeaddrinfo(res);

        if ok {
            Ok(())
        } else {
            Err(PsexecRsError::ConnectTimeout(host.to_string()))
        }
    }
}

/// SCM 用に IPC$、コピー用に ADMIN$ へ接続する。
pub fn open(host: &str, user: Option<&str>, pass: Option<&str>) -> Result<Session> {
    let mut s = Session {
        host: host.to_string(),
        connected: Vec::new(),
    };
    let (ipc, added_ipc) = connect_one(host, "IPC$", user, pass, RESOURCETYPE_ANY)?;
    if added_ipc {
        s.connected.push(ipc);
    }
    let (admin, added_admin) = connect_one(host, "ADMIN$", user, pass, RESOURCETYPE_DISK)?;
    if added_admin {
        s.connected.push(admin);
    }
    Ok(s)
}

/// ファイルの SHA-256。UNC パス（ADMIN$ 経由）も読める。
pub(crate) fn sha256_file(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let out = hasher.finalize();
    let mut h = [0u8; 32];
    h.copy_from_slice(&out);
    Ok(h)
}

/// 16 進表記（trace 用）。
pub(crate) fn hex32(h: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in h {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// リモート（UNC）のファイルサイズ。無ければ None。
fn remote_size(unc: &str) -> Option<u64> {
    let w = Wide::new(unc);
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    if unsafe {
        GetFileAttributesExW(
            w.pcwstr(),
            GetFileExInfoStandard,
            &mut data as *mut WIN32_FILE_ATTRIBUTE_DATA as *mut c_void,
        )
    } == 0
    {
        return None;
    }
    Some(((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64)
}

/// リモート（UNC）のファイルを削除する（照合失敗時の後始末）。
fn delete_remote_path(unc: &str) {
    let w = Wide::new(unc);
    unsafe {
        DeleteFileW(w.pcwstr());
    }
}

impl Session {
    /// ADMIN$ が指す実パス（通常 C:\Windows）。失敗は呼び出し側が -4 / -8 に振り分ける。
    fn admin_dir_raw(&self) -> std::result::Result<String, String> {
        let server = Wide::new(&format!("\\\\{}", self.host));
        let name = Wide::new("ADMIN$");
        let mut buf: *mut u8 = std::ptr::null_mut();

        let rc = unsafe { NetShareGetInfo(server.pcwstr(), name.pcwstr(), 2, &mut buf) };
        if rc != 0 {
            return Err(format!(
                "NetShareGetInfo(ADMIN$) failed: {}",
                std::io::Error::from_raw_os_error(rc as i32)
            ));
        }

        let path = unsafe {
            let info = &*(buf as *const SHARE_INFO_2);
            from_wide_ptr(info.shi2_path)
        };
        unsafe { NetApiBufferFree(buf as *const c_void) };
        Ok(path)
    }

    /// ADMIN$ が指す実パス（通常 C:\Windows）。自分自身のコピー用（失敗は -4）。
    pub fn admin_dir(&self) -> Result<String> {
        self.admin_dir_raw().map_err(PsexecRsError::CopySelf)
    }

    /// `-c` のアプリ転送用（失敗は -8）。
    fn admin_dir_app(&self) -> Result<String> {
        self.admin_dir_raw().map_err(PsexecRsError::CopyApp)
    }

    /// ローカルファイルを ADMIN$ 直下へコピーし、サイズと SHA-256 を検証する。
    /// `as_app` が真（`-c` のアプリ転送）なら失敗を `-8`、偽（自分自身）なら `-4` にする。
    fn copy_file(
        &self,
        local: &Path,
        file_name: &str,
        as_app: bool,
        expect_hash: Option<[u8; 32]>,
    ) -> Result<()> {
        let mk = |m: String| {
            if as_app {
                PsexecRsError::CopyApp(m)
            } else {
                PsexecRsError::CopySelf(m)
            }
        };
        let unc = format!("\\\\{}\\ADMIN$\\{}", self.host, file_name);

        // コピー前にローカルのサイズを計算する。
        let expect_size = std::fs::metadata(local)
            .map_err(|e| mk(e.to_string()))?
            .len();
        // SHA-256 は呼び出し側が計算済みなら使う（並列で同じファイルを N 回計算しない）。
        let expect_hash = match expect_hash {
            Some(h) => h,
            None => sha256_file(local).map_err(|e| mk(e.to_string()))?,
        };

        let local_w = Wide::from_path(local);
        let unc_w = Wide::new(&unc);
        if unsafe { CopyFileW(local_w.pcwstr(), unc_w.pcwstr(), 0) } == 0 {
            return Err(mk(format!(
                "CopyFileW: {}",
                PsexecRsError::win32("CopyFileW")
            )));
        }

        // サイズ照合（部分コピーを弾く）。
        let got_size = remote_size(&unc)
            .ok_or_else(|| mk("copy 後のリモートファイルが見つかりません".into()))?;
        if got_size != expect_size {
            delete_remote_path(&unc);
            return Err(mk(format!(
                "size mismatch after copy: {} != {}",
                got_size, expect_size
            )));
        }

        // SHA-256 照合（内容の完全性）。不一致・読み取り失敗ならリモートを消して -8/-4。
        let got_hash = match sha256_file(Path::new(&unc)) {
            Ok(h) => h,
            Err(e) => {
                delete_remote_path(&unc);
                return Err(mk(e.to_string()));
            }
        };
        if got_hash != expect_hash {
            delete_remote_path(&unc);
            return Err(mk(format!(
                "hash mismatch after copy: remote={} local={}",
                hex32(&got_hash),
                hex32(&expect_hash)
            )));
        }
        Ok(())
    }

    /// リモートの Windows ディレクトリへコピーし、リモート側のフルパスを返す。
    pub fn copy_to_windows_dir(&self, local: &Path, file_name: &str) -> Result<String> {
        let dir = self.admin_dir()?;
        self.copy_file(local, file_name, false, None)?;
        Ok(format!("{}\\{}", dir.trim_end_matches('\\'), file_name))
    }

    /// `-c`: ローカルのアプリを ADMIN$ 直下へ転送し、(リモートフルパス, コピーしたか) を返す。
    ///
    /// 既定は同名が既にあればコピーしない。`force` で常に上書き、`version_check` で
    /// ローカルの方が新しいときだけコピーする。
    pub fn copy_app(
        &self,
        local: &Path,
        remote_name: &str,
        force: bool,
        version_check: bool,
        expect_hash: Option<[u8; 32]>,
    ) -> Result<(String, bool)> {
        let local_str = local.to_string_lossy().into_owned();
        let unc = format!("\\\\{}\\ADMIN$\\{}", self.host, remote_name);
        let exists = write_time(&unc).is_some();

        let mut need_copy = force || !exists || (version_check && local_newer(&local_str, &unc));

        if !need_copy {
            // 再利用: サイズと SHA-256 を照合する。不一致なら -f と同じく再コピーする。
            let expect_size = std::fs::metadata(local)
                .map_err(|e| PsexecRsError::CopyApp(e.to_string()))?
                .len();
            let got = remote_size(&unc).ok_or_else(|| {
                PsexecRsError::CopyApp(format!("再利用対象が見つかりません: {}", unc))
            })?;
            if got != expect_size {
                return Err(PsexecRsError::CopyApp(format!(
                    "size mismatch (reuse): {} != {}",
                    got, expect_size
                )));
            }
            let local_hash = match expect_hash {
                Some(h) => h,
                None => sha256_file(local).map_err(|e| PsexecRsError::CopyApp(e.to_string()))?,
            };
            let remote_hash = sha256_file(Path::new(&unc)).ok();
            if remote_hash != Some(local_hash) {
                crate::log_info!("[i] -c: hash mismatch on reuse; recopying {}", remote_name);
                self.copy_file(local, remote_name, true, Some(local_hash))?;
                need_copy = true;
            }
        } else {
            self.copy_file(local, remote_name, true, expect_hash)?;
        }
        let dir = self.admin_dir_app()?;
        Ok((
            format!("{}\\{}", dir.trim_end_matches('\\'), remote_name),
            need_copy,
        ))
    }

    pub fn delete_remote(&self, file_name: &str) {
        let unc = Wide::new(&format!("\\\\{}\\ADMIN$\\{}", self.host, file_name));
        unsafe {
            DeleteFileW(unc.pcwstr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_host_name_allows_only_safe_characters() {
        assert!(valid_host_name("srv01"));
        assert!(valid_host_name("srv-01.example_2:fe80::1"));
        assert!(valid_host_name("127.0.0.1"));
        for bad in [
            "",
            "host,other",
            "host\\share",
            "host/share",
            "host name",
            "host\t",
            "host\n",
        ] {
            assert!(!valid_host_name(bad), "must reject {bad:?}");
        }
    }

    #[test]
    fn classify_1219_with_explicit_cred_is_auth_failure() {
        let c = classify_1219(true);
        assert_eq!(c, Conflict1219::AuthFail);
        let err = c.result("srv01").unwrap_err();
        assert_eq!(err.code(), crate::error::EXIT_AUTH);
        let msg = err.to_string();
        assert!(msg.contains("1219"), "msg={msg}");
        assert!(msg.contains("srv01"), "msg={msg}");
        assert!(msg.contains("net use \\\\srv01\\IPC$ /delete"), "msg={msg}");
    }

    #[test]
    fn classify_1219_without_explicit_cred_is_allowed() {
        let c = classify_1219(false);
        assert_eq!(c, Conflict1219::Allow);
        assert!(c.result("srv01").is_ok());
    }

    #[test]
    fn sha256_of_known_bytes() {
        let p = std::env::temp_dir().join(format!("psexec_sha_test_{}.bin", rand::random::<u64>()));
        std::fs::write(&p, b"abc").unwrap();
        let h = sha256_file(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        // SHA-256("abc")
        assert_eq!(
            hex32(&h),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
