#![allow(dead_code)]

use std::ffi::c_void;
use std::mem::size_of;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessW, ResumeThread, SetPriorityClass,
    SetProcessAffinityMask, TerminateProcess, WaitForSingleObject, CREATE_NEW_CONSOLE,
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
    STARTUPINFOW,
};

use crate::agent::job::Job;
use crate::error::{PsexecRsError, Result};
use crate::win::Wide;

pub struct Spawned {
    pub process: HANDLE,
    pub pid: u32,
}

pub struct SpawnArgs<'a> {
    pub app: &'a str,
    pub args: &'a str,
    pub working_dir: &'a str,
    pub stdin: HANDLE,
    pub stdout: HANDLE,
    pub stderr: HANDLE,
    pub priority_class: u32,
    pub affinity_mask: usize,
    pub no_profile: bool,
    pub interactive: bool,
    pub token: Option<HANDLE>,
    pub job: Option<&'a Job>,
}

pub fn spawn(a: &SpawnArgs<'_>) -> Result<Spawned> {
    let mut cmdline = Wide::new(&format!("\"{}\" {}", a.app, a.args));
    let cwd = Wide::new(if a.working_dir.is_empty() { "." } else { a.working_dir });
    let mut desktop = Wide::new("winsta0\\default");

    let mut si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: a.stdin,
        hStdOutput: a.stdout,
        hStdError: a.stderr,
        ..Default::default()
    };
    if a.interactive {
        si.lpDesktop = desktop.pwstr();
    }

    let mut flags = CREATE_NEW_CONSOLE | CREATE_SUSPENDED;
    if !a.no_profile {
        flags |= CREATE_UNICODE_ENVIRONMENT;
    }

    let mut pi = PROCESS_INFORMATION::default();

    let r = unsafe {
        // lpApplicationName は拡張子とパスを要求し "cmd" では解決できない。
        // NULL にして lpCommandLine の先頭トークンから PATH 探索させる。
        match a.token {
            Some(t) => CreateProcessAsUserW(
                t, std::ptr::null(), cmdline.pwstr(),
                std::ptr::null(), std::ptr::null(), 1, flags,
                std::ptr::null(), cwd.pcwstr(), &si, &mut pi,
            ),
            None => CreateProcessW(
                std::ptr::null(), cmdline.pwstr(),
                std::ptr::null(), std::ptr::null(), 1, flags,
                std::ptr::null(), cwd.pcwstr(), &si, &mut pi,
            ),
        }
    };

    if r == 0 {
        return Err(PsexecRsError::RemoteSpawn(
            std::io::Error::from_raw_os_error(crate::win::last_error() as i32).to_string(),
        ));
    }

    if let Some(job) = a.job {
        job.assign(pi.hProcess)?;
    }

    unsafe {
        if a.priority_class != 0 {
            SetPriorityClass(pi.hProcess, a.priority_class);
        }
        if a.affinity_mask != 0 {
            SetProcessAffinityMask(pi.hProcess, a.affinity_mask);
        }
        ResumeThread(pi.hThread);
        CloseHandle(pi.hThread);
    }

    Ok(Spawned { process: pi.hProcess, pid: pi.dwProcessId })
}

/// true = 終了した / false = タイムアウト
pub fn wait(process: HANDLE, timeout_ms: u32) -> Result<bool> {
    match unsafe { WaitForSingleObject(process, timeout_ms) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(PsexecRsError::win32("WaitForSingleObject")),
    }
}

pub fn kill(process: HANDLE) {
    unsafe { TerminateProcess(process, 1); }
}

pub fn close(process: HANDLE) {
    if !process.is_null() {
        unsafe { CloseHandle(process); }
    }
}

pub fn _unused(_: *const c_void) {}
