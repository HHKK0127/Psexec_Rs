use std::ffi::c_void;
use std::mem::size_of;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

use crate::error::{PsexecRsError, Result, EXIT_REMOTE_SPAWN};

/// ハンドルを閉じると子プロセスツリーごと停止するジョブ。
pub struct Job(HANDLE);

impl Job {
    pub fn new() -> Result<Self> {
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(PsexecRsError::win32_exit(
                "CreateJobObjectW",
                EXIT_REMOTE_SPAWN,
            ));
        }

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        if unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            unsafe {
                CloseHandle(job);
            }
            return Err(PsexecRsError::win32_exit(
                "SetInformationJobObject",
                EXIT_REMOTE_SPAWN,
            ));
        }
        Ok(Self(job))
    }

    // `process` は呼び出し側が管理する有効な HANDLE なので、ここでは `unsafe fn` にしない。
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn assign(&self, process: HANDLE) -> Result<()> {
        if unsafe { AssignProcessToJobObject(self.0, process) } == 0 {
            return Err(PsexecRsError::win32_exit(
                "AssignProcessToJobObject",
                EXIT_REMOTE_SPAWN,
            ));
        }
        Ok(())
    }

    /// ジョブ内のプロセスツリーを強制終了する。
    pub fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }

    /// 生ハンドル（スレッドへ渡す用）。
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

/// ジョブハンドルを直接指定してツリーを終了する（別スレッド用）。
pub fn terminate_raw(job: isize) {
    if job != 0 {
        unsafe {
            TerminateJobObject(job as HANDLE, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
