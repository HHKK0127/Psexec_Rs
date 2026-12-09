#![allow(dead_code)]

use windows_sys::Win32::Foundation::HANDLE;

use crate::agent::job::{self, Job};
use crate::agent::spawn::{self, SpawnArgs};
use crate::agent::token::{self, Caller};
use crate::error::{PsexecRsError, Result, EXIT_TIMEOUT};
use crate::pipes::{self, Direction, PipeSd};
use crate::proto::{RemMsg, MSGID_EXIT_CODE, MSGID_FAILED, MSGID_OK, MSGID_SETTINGS, MSGID_STOP};
use crate::settings::Settings;

pub struct Session {
    pub control: HANDLE,
    pub stdin: HANDLE,
    pub stdout: HANDLE,
    pub stderr: HANDLE,
    pub settings: Settings,
    pub caller: Caller,
    child: Option<HANDLE>,
    job: Option<Job>,
    pid: u32,
}

pub fn open(base: &str) -> Result<Session> {
    let mut sd = PipeSd::new()?;

    let control = pipes::create(&format!("\\\\.\\pipe\\{}-ctl", base), Direction::Duplex, &mut sd)?;
    let stdin = pipes::create(&format!("\\\\.\\pipe\\{}-in", base), Direction::ToService, &mut sd)?;
    let stdout = pipes::create(&format!("\\\\.\\pipe\\{}-out", base), Direction::FromService, &mut sd)?;
    let stderr = pipes::create(&format!("\\\\.\\pipe\\{}-err", base), Direction::FromService, &mut sd)?;

    pipes::connect_server(control)?;
    let caller = token::verify_admin(control)?;

    let msg = pipes::read_msg(control)?;
    if msg.msg_id != MSGID_SETTINGS {
        return Err(PsexecRsError::PipeComm("expected SETTINGS".into()));
    }
    let settings = Settings::from_msg(&msg)?;

    for h in [stdin, stdout, stderr] {
        pipes::connect_server(h)?;
        if !token::same_caller(&caller, h)? {
            return Err(PsexecRsError::Internal("stream caller mismatch".into()));
        }
    }

    pipes::write_msg(control, &RemMsg::new(MSGID_OK, msg.process_id))?;

    Ok(Session {
        control, stdin, stdout, stderr, settings, caller,
        child: None, job: None, pid: 0,
    })
}

impl Session {
    /// 子プロセスを起動する。子の std ハンドルはパイプのサーバ側そのもの。
    pub fn start(&mut self) -> Result<()> {
        if self.settings.interactive && self.settings.session_id != u32::MAX {
            self.caller.set_session(self.settings.session_id)?;
        }

        let job = Job::new()?;
        let token = if self.settings.run_as_system {
            None
        } else {
            Some(self.caller.token())
        };

        let spawned = spawn::spawn(&SpawnArgs {
            app: &self.settings.app,
            args: &self.settings.args,
            working_dir: &self.settings.working_dir,
            stdin: self.stdin,
            stdout: self.stdout,
            stderr: self.stderr,
            priority_class: self.settings.priority_class,
            affinity_mask: self.settings.affinity_mask,
            no_profile: self.settings.no_profile,
            interactive: self.settings.interactive,
            token,
            job: Some(&job),
        })?;

        self.job = Some(job);
        self.child = Some(spawned.process);
        self.pid = spawned.pid;

        // 子がサーバ側ハンドルを保持しているので、サービス側の複製は閉じる。
        // これで子の終了時にパイプが切れ、クライアントの中継スレッドが EOF を受け取る。
        for h in [self.stdin, self.stdout, self.stderr] {
            pipes::close(h);
        }
        self.stdin = std::ptr::null_mut();
        self.stdout = std::ptr::null_mut();
        self.stderr = std::ptr::null_mut();
        Ok(())
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn child_handle(&self) -> Option<HANDLE> {
        self.child
    }

    /// 制御パイプを読み続け、STOP で子を止める。
    pub fn spawn_control_reader(&self) {
        // HANDLE は Send でないため isize に落として渡す。
        let control = self.control as isize;
        let child = self.child.map(|c| c as isize).unwrap_or(0);
        let job = self.job.as_ref().map(|j| j.raw() as isize).unwrap_or(0);
        std::thread::spawn(move || {
            let control = control as HANDLE;
            loop {
                // ブロッキング ReadFile を保留すると同一ハンドルの WriteFile が
                // ERROR_NO_DATA で失敗するため、可用バイトを確認してから読む。
                match pipes::peek_available(control) {
                    None => break,
                    Some(0) => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        continue;
                    }
                    Some(_) => {}
                }
                match pipes::read_msg(control) {
                    Ok(m) if m.msg_id == MSGID_STOP => {
                        // 子の孫も含めて止める（ジョブごと終了）。
                        if job != 0 {
                            job::terminate_raw(job as HANDLE);
                        }
                        if child != 0 {
                            spawn::kill(child as HANDLE);
                        }
                    }
                    Ok(_) => continue,
                    Err(_) => break,
                }
            }
        });
    }

    pub fn wait(&self, timeout_secs: u32) -> Result<u32> {
        let Some(child) = self.child else {
            return Err(PsexecRsError::Internal("no child".into()));
        };
        let ms = if timeout_secs == 0 { u32::MAX } else { timeout_secs.saturating_mul(1000) };
        if spawn::wait(child, ms)? {
            let mut code = 0u32;
            unsafe {
                windows_sys::Win32::System::Threading::GetExitCodeProcess(child, &mut code);
            }
            Ok(code)
        } else {
            // タイムアウト: プロセスツリーごと止める（子の孫も含む）。
            if let Some(job) = &self.job {
                job.terminate();
            }
            spawn::kill(child);
            let _ = spawn::wait(child, 5_000);
            Ok(EXIT_TIMEOUT as u32)
        }
    }

    pub fn exit_code_msg(&self, code: u32) -> RemMsg {
        let mut m = RemMsg::new(MSGID_EXIT_CODE, 0);
        m.writer().u32(code);
        m
    }

    pub fn fail(&self, text: &str) {
        let mut m = RemMsg::new(MSGID_FAILED, 0);
        m.writer().str(text);
        let _ = pipes::write_msg(self.control, &m);
    }

    pub fn close(&mut self) {
        for h in [self.control, self.stdin, self.stdout, self.stderr] {
            pipes::disconnect(h);
            pipes::close(h);
        }
        if let Some(c) = self.child.take() {
            spawn::close(c);
        }
        // Job を落とすと kill-on-close で子ツリーごと止まる。
        self.job = None;
    }
}
