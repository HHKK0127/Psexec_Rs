//! Win32 名前付きパイプ操作（作成・接続・メッセージ/生バイトの送受信）。
//!
//! 公開関数は呼び出し側が管理する有効な HANDLE を受け取る。`unsafe fn` にすると
//! 同じ前提を全呼び出し元の `unsafe` ブロックへ押し広げるだけで、実際の安全境界は
//! 変わらないため、このモジュールでは lint を許可する。
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::mem::size_of;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_MORE_DATA, ERROR_PIPE_CONNECTED, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::{
    AddAccessAllowedAce, CreateWellKnownSid, InitializeAcl, InitializeSecurityDescriptor,
    SetSecurityDescriptorDacl, WinBuiltinAdministratorsSid, WinLocalSystemSid, ACL, ACL_REVISION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PeekNamedPipe, WaitNamedPipeW,
    NAMED_PIPE_MODE, PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::SystemServices::SECURITY_DESCRIPTOR_REVISION;

use crate::error::{PsexecRsError, Result, EXIT_PIPE_COMM};
use crate::proto::{DecodeError, RemMsg, MAX_MESSAGE_LEN, MAX_PAYLOAD};
use crate::win::Wide;

const BUF: usize = 64 * 1024;
/// 制御メッセージの上限。超えたら切断して致命的エラーにする。
/// 制御パイプ（メッセージモード）の送受信バッファ。MAX_PAYLOAD の本文に
/// ヘッダを足した 1 メッセージが収まる大きさにする（64KB だと WriteFile が
/// ERROR_MORE_DATA になり得る）。
const CONTROL_BUF: u32 = (MAX_PAYLOAD + 1024) as u32;
const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
const SID_MAX: usize = 68;

#[derive(Clone, Copy, PartialEq)]
pub enum Direction {
    ToService,
    FromService,
    Duplex,
}

/// SECURITY_DESCRIPTOR と ACL を 8 バイト境界に保つ所有者。
pub struct PipeSd {
    words: Vec<u64>,
}

impl PipeSd {
    pub fn new() -> Result<Self> {
        let sd_len = size_of::<SECURITY_DESCRIPTOR>();
        let sd_area = (sd_len + 7) & !7;
        let acl_len = size_of::<ACL>()
            + 2 * size_of::<windows_sys::Win32::Security::ACCESS_ALLOWED_ACE>()
            + 64;
        let total = sd_area + ((acl_len + 7) & !7);

        let mut words = vec![0u64; total / 8];
        let mut system = [0u64; 9];
        let mut admins = [0u64; 9];
        let mut n = SID_MAX as u32;

        let base = words.as_mut_ptr() as *mut u8;
        let sd = base as PSECURITY_DESCRIPTOR;
        let acl = unsafe { base.add(sd_area) } as *mut ACL;

        unsafe {
            if CreateWellKnownSid(
                WinLocalSystemSid,
                std::ptr::null_mut(),
                system.as_mut_ptr() as PSID,
                &mut n,
            ) == 0
            {
                return Err(PsexecRsError::win32_exit(
                    "CreateWellKnownSid(SYSTEM)",
                    EXIT_PIPE_COMM,
                ));
            }
            n = SID_MAX as u32;
            if CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                std::ptr::null_mut(),
                admins.as_mut_ptr() as PSID,
                &mut n,
            ) == 0
            {
                return Err(PsexecRsError::win32_exit(
                    "CreateWellKnownSid(Admins)",
                    EXIT_PIPE_COMM,
                ));
            }
            if InitializeSecurityDescriptor(sd, SECURITY_DESCRIPTOR_REVISION) == 0 {
                return Err(PsexecRsError::win32_exit(
                    "InitializeSecurityDescriptor",
                    EXIT_PIPE_COMM,
                ));
            }
            if InitializeAcl(acl, acl_len as u32, ACL_REVISION) == 0 {
                return Err(PsexecRsError::win32_exit("InitializeAcl", EXIT_PIPE_COMM));
            }
            if AddAccessAllowedAce(
                acl,
                ACL_REVISION,
                FILE_ALL_ACCESS,
                system.as_mut_ptr() as PSID,
            ) == 0
            {
                return Err(PsexecRsError::win32_exit(
                    "AddAccessAllowedAce(SYSTEM)",
                    EXIT_PIPE_COMM,
                ));
            }
            if AddAccessAllowedAce(
                acl,
                ACL_REVISION,
                FILE_ALL_ACCESS,
                admins.as_mut_ptr() as PSID,
            ) == 0
            {
                return Err(PsexecRsError::win32_exit(
                    "AddAccessAllowedAce(Admins)",
                    EXIT_PIPE_COMM,
                ));
            }
            if SetSecurityDescriptorDacl(sd, 1, acl as *const ACL, 0) == 0 {
                return Err(PsexecRsError::win32_exit(
                    "SetSecurityDescriptorDacl",
                    EXIT_PIPE_COMM,
                ));
            }
        }

        Ok(Self { words })
    }

    fn as_ptr(&mut self) -> *mut c_void {
        self.words.as_mut_ptr() as *mut c_void
    }
}

pub fn create(name: &str, dir: Direction, sd: &mut PipeSd) -> Result<HANDLE> {
    let w = Wide::new(name);
    let access = match dir {
        Direction::ToService => PIPE_ACCESS_INBOUND,
        Direction::FromService => PIPE_ACCESS_OUTBOUND,
        Direction::Duplex => PIPE_ACCESS_DUPLEX,
    };
    let mode: NAMED_PIPE_MODE = match dir {
        Direction::Duplex => PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
        _ => 0,
    };

    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_ptr(),
        // 制御パイプ（Duplex）は子プロセスへ継承させない。stdin/stdout/stderr だけが
        // CreateProcess に継承される必要がある。
        bInheritHandle: if dir == Direction::Duplex { 0 } else { 1 },
    };

    let buf_size = if dir == Direction::Duplex {
        CONTROL_BUF
    } else {
        BUF as u32
    };
    let h = unsafe {
        CreateNamedPipeW(
            w.pcwstr(),
            access,
            mode,
            PIPE_UNLIMITED_INSTANCES,
            buf_size,
            buf_size,
            0,
            &sa,
        )
    };

    if h == INVALID_HANDLE_VALUE {
        return Err(PsexecRsError::win32_exit(
            "CreateNamedPipeW",
            EXIT_PIPE_COMM,
        ));
    }
    Ok(h)
}

pub fn connect_server(h: HANDLE) -> Result<()> {
    if unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } != 0 {
        return Ok(());
    }
    if unsafe { GetLastError() } == ERROR_PIPE_CONNECTED {
        Ok(())
    } else {
        Err(PsexecRsError::win32_exit(
            "ConnectNamedPipe",
            EXIT_PIPE_COMM,
        ))
    }
}

/// `connect_server` に時間上限を付ける。時間内にクライアントが接続しなければ
/// エラーを返し、サービス側は待ち続けず終了できる。
/// ブロッキング `ConnectNamedPipe` は呼び出しスレッドで実行し、監視スレッドが
/// 上限超過時に `CancelSynchronousIo` で取り消す。
pub fn connect_server_timeout(h: HANDLE, timeout: Duration) -> Result<()> {
    use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
    use windows_sys::Win32::System::IO::CancelSynchronousIo;

    let mut thread_handle: HANDLE = std::ptr::null_mut();
    let dup_ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentThread(),
            GetCurrentProcess(),
            &mut thread_handle,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    if !dup_ok {
        return connect_server(h);
    }
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let raw = thread_handle as isize;
    let watchdog = std::thread::spawn(move || {
        let canceled = matches!(
            rx.recv_timeout(timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        if canceled {
            unsafe {
                CancelSynchronousIo(raw as HANDLE);
            }
        }
        unsafe {
            CloseHandle(raw as HANDLE);
        }
        canceled
    });
    let res = connect_server(h);
    let _ = tx.send(());
    let canceled = watchdog.join().unwrap_or(false);
    if res.is_ok() {
        Ok(())
    } else if canceled {
        Err(PsexecRsError::PipeComm("ConnectNamedPipe timed out".into()))
    } else {
        res
    }
}

pub fn connect_client(name: &str, dir: Direction, timeout: Duration) -> Result<HANDLE> {
    let w = Wide::new(name);
    let access = match dir {
        Direction::ToService => 0x4000_0000,
        Direction::FromService => 0x8000_0000,
        Direction::Duplex => 0xC000_0000,
    };

    let deadline = Instant::now() + timeout;
    loop {
        unsafe {
            if WaitNamedPipeW(w.pcwstr(), 1_000) != 0 {
                let h = CreateFileW(
                    w.pcwstr(),
                    access,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    std::ptr::null_mut(),
                );
                if h != INVALID_HANDLE_VALUE {
                    return Ok(h);
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(PsexecRsError::ConnectTimeout(name.to_string()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 読み取り可能なバイト数。パイプが切断されていれば None。
///
/// ブロッキング `ReadFile` を保留させると同一ハンドルの `WriteFile` が
/// ERROR_NO_DATA で失敗するため、読み取り前にこれで可用性を確認する。
pub fn peek_available(h: HANDLE) -> Option<u32> {
    let mut avail = 0u32;
    if unsafe {
        PeekNamedPipe(
            h,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut avail,
            std::ptr::null_mut(),
        )
    } != 0
    {
        Some(avail)
    } else {
        None
    }
}

pub fn read_msg(h: HANDLE) -> Result<RemMsg> {
    let mut buf: Vec<u8> = Vec::with_capacity(BUF);
    let mut chunk = vec![0u8; BUF];

    loop {
        let mut n = 0u32;
        let r = unsafe {
            ReadFile(
                h,
                chunk.as_mut_ptr(),
                BUF as u32,
                &mut n,
                std::ptr::null_mut(),
            )
        };
        if buf.len().saturating_add(n as usize) > MAX_MESSAGE_LEN {
            // 上限を超えた。続きを読まずに切断して、呼び出し側を致命的エラーにする。
            crate::win::trace(&format!(
                "read_msg: message exceeds {} bytes; fatal",
                MAX_MESSAGE_LEN
            ));
            disconnect(h);
            return Err(PsexecRsError::PipeComm(format!(
                "message exceeds {} bytes",
                MAX_MESSAGE_LEN
            )));
        }
        buf.extend_from_slice(&chunk[..n as usize]);

        if r != 0 {
            break;
        }
        match unsafe { GetLastError() } {
            ERROR_MORE_DATA => continue,
            ERROR_BROKEN_PIPE => return Err(PsexecRsError::PipeComm("broken pipe".into())),
            _ => return Err(PsexecRsError::win32_exit("ReadFile", EXIT_PIPE_COMM)),
        }
    }

    match RemMsg::decode(&buf) {
        Ok(m) => Ok(m),
        Err(DecodeError::Malformed) => Err(PsexecRsError::PipeComm("malformed message".into())),
        Err(DecodeError::TooLarge) => {
            crate::win::trace(&format!(
                "read_msg: payload exceeds {} bytes; fatal",
                MAX_PAYLOAD
            ));
            disconnect(h);
            Err(PsexecRsError::PipeComm(format!(
                "message exceeds {} bytes",
                MAX_PAYLOAD
            )))
        }
    }
}

pub fn write_msg(h: HANDLE, msg: &RemMsg) -> Result<()> {
    let data = msg.encode();
    let mut n = 0u32;
    if unsafe {
        WriteFile(
            h,
            data.as_ptr(),
            data.len() as u32,
            &mut n,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(PsexecRsError::win32_exit("WriteFile", EXIT_PIPE_COMM));
    }
    Ok(())
}

/// `buf` 全体を書き切る（部分書き込みを繰り返す）。
pub fn write_raw_all(h: HANDLE, buf: &[u8]) -> Result<()> {
    let mut off = 0;
    while off < buf.len() {
        let n = write_raw(h, &buf[off..])?;
        if n == 0 {
            return Err(PsexecRsError::PipeComm("short write".into()));
        }
        off += n;
    }
    Ok(())
}

/// `buf` 全体を timeout 以内に読み切る。ストリーム認証タグの読み取り用。
/// パイプが切断されたらエラー、時間切れもエラーにする。
pub fn read_exact_timeout(h: HANDLE, buf: &mut [u8], timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let mut got = 0;
    while got < buf.len() {
        match peek_available(h) {
            None => return Err(PsexecRsError::PipeComm("broken pipe".into())),
            Some(0) => {
                if Instant::now() >= deadline {
                    return Err(PsexecRsError::PipeComm(
                        "timed out waiting for stream authentication".into(),
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Some(_) => {
                let n = read_raw(h, &mut buf[got..])?;
                if n == 0 {
                    return Err(PsexecRsError::PipeComm("broken pipe".into()));
                }
                got += n;
            }
        }
    }
    Ok(())
}

pub fn read_raw(h: HANDLE, buf: &mut [u8]) -> Result<usize> {
    let mut n = 0u32;
    let r = unsafe {
        ReadFile(
            h,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut n,
            std::ptr::null_mut(),
        )
    };
    if r == 0 {
        return match unsafe { GetLastError() } {
            ERROR_BROKEN_PIPE => Ok(0),
            _ => Err(PsexecRsError::win32_exit("ReadFile", EXIT_PIPE_COMM)),
        };
    }
    Ok(n as usize)
}

pub fn write_raw(h: HANDLE, buf: &[u8]) -> Result<usize> {
    let mut n = 0u32;
    if unsafe {
        WriteFile(
            h,
            buf.as_ptr(),
            buf.len() as u32,
            &mut n,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(PsexecRsError::win32_exit("WriteFile", EXIT_PIPE_COMM));
    }
    Ok(n as usize)
}

pub fn disconnect(h: HANDLE) {
    unsafe {
        DisconnectNamedPipe(h);
    }
}

pub fn close(h: HANDLE) {
    if !h.is_null() && h != INVALID_HANDLE_VALUE {
        unsafe {
            CloseHandle(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn unique_pipe(prefix: &str) -> String {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        format!(
            "\\\\.\\pipe\\psexec_rs_test_{}_{}_{}",
            prefix,
            std::process::id(),
            n
        )
    }

    /// テスト用の制御パイプ。PipeSd は SYSTEM/Administrators のみ許可するため、
    /// 非昇格のテストプロセスから接続できるよう既定のセキュリティ記述子を使う。
    fn create_test_pipe(name: &str) -> HANDLE {
        let w = Wide::new(name);
        let mode = PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT;
        let h = unsafe {
            CreateNamedPipeW(
                w.pcwstr(),
                PIPE_ACCESS_DUPLEX,
                mode,
                PIPE_UNLIMITED_INSTANCES,
                CONTROL_BUF,
                CONTROL_BUF,
                0,
                std::ptr::null_mut(),
            )
        };
        assert!(h != INVALID_HANDLE_VALUE, "CreateNamedPipeW failed");
        h
    }

    #[test]
    fn connect_server_timeout_without_client() {
        let name = unique_pipe("srv_timeout");
        let server = create_test_pipe(&name);
        let r = connect_server_timeout(server, Duration::from_millis(100));
        assert!(r.is_err(), "unconnected server pipe must time out");
        close(server);
    }

    #[test]
    fn round_trip_message_larger_than_64k() {
        let name = unique_pipe("big_ok");
        let server = create_test_pipe(&name);
        let client_name = name.clone();
        let t = std::thread::spawn(move || {
            let c =
                connect_client(&client_name, Direction::Duplex, Duration::from_secs(5)).unwrap();
            let mut m = RemMsg::new(77, 0);
            m.writer().str(&"a".repeat(200 * 1024));
            write_msg(c, &m).unwrap();
            close(c);
        });
        connect_server(server).unwrap();
        let m = read_msg(server).unwrap();
        assert_eq!(m.msg_id, 77);
        let s = m.reader().str().unwrap();
        assert_eq!(s.len(), 200 * 1024);
        t.join().unwrap();
        close(server);
    }

    #[test]
    fn max_payload_message_is_accepted() {
        let name = unique_pipe("max_ok");
        let server = create_test_pipe(&name);
        let client_name = name.clone();
        let t = std::thread::spawn(move || {
            let c =
                connect_client(&client_name, Direction::Duplex, Duration::from_secs(5)).unwrap();
            let mut m = RemMsg::new(89, 0);
            m.writer().str(&"c".repeat(MAX_PAYLOAD - 4));
            write_msg(c, &m).unwrap();
            close(c);
        });
        connect_server(server).unwrap();
        let m = read_msg(server).unwrap();
        assert_eq!(m.msg_id, 89);
        assert_eq!(m.reader().str().unwrap().len(), MAX_PAYLOAD - 4);
        t.join().unwrap();
        close(server);
    }

    #[test]
    fn oversized_message_is_fatal_and_disconnects() {
        let name = unique_pipe("big_over");
        let server = create_test_pipe(&name);
        let client_name = name.clone();
        let t = std::thread::spawn(move || {
            let c =
                connect_client(&client_name, Direction::Duplex, Duration::from_secs(5)).unwrap();
            let mut m = RemMsg::new(88, 0);
            m.writer().str(&"b".repeat(MAX_PAYLOAD));
            // 本文 = 4 + MAX_PAYLOAD で上限を超える。バッファには収まる。
            write_msg(c, &m).unwrap();
            close(c);
        });
        connect_server(server).unwrap();
        let r = read_msg(server);
        let err = r.expect_err("oversized message must be a fatal error");
        assert!(
            err.to_string().contains("exceeds"),
            "unexpected error: {}",
            err
        );
        assert!(
            peek_available(server).is_none(),
            "pipe must be disconnected after oversize"
        );
        t.join().unwrap();
        close(server);
    }
}
