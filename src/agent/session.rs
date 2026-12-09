#![allow(dead_code)]

use windows_sys::Win32::Foundation::HANDLE;

use crate::agent::token::{self, CallerSid};
use crate::error::{PsexecRsError, Result};
use crate::pipes::{self, Direction, PipeSd};
use crate::proto::{RemMsg, MSGID_FAILED, MSGID_OK, MSGID_SETTINGS};
use crate::settings::Settings;

pub struct Session {
    pub control: HANDLE,
    pub stdin: HANDLE,
    pub stdout: HANDLE,
    pub stderr: HANDLE,
    pub settings: Settings,
    pub caller: CallerSid,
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

    Ok(Session { control, stdin, stdout, stderr, settings, caller })
}

impl Session {
    pub fn fail(&self, text: &str) {
        let mut m = RemMsg::new(MSGID_FAILED, 0);
        m.writer().str(text);
        let _ = pipes::write_msg(self.control, &m);
    }

    pub fn close(&self) {
        for h in [self.control, self.stdin, self.stdout, self.stderr] {
            pipes::disconnect(h);
            pipes::close(h);
        }
    }
}
