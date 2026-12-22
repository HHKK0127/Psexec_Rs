use crate::error::{PsexecRsError, Result};
use crate::proto::RemMsg;

#[derive(Debug, Default, Clone)]
pub struct Settings {
    pub app: String,
    pub args: String,
    pub working_dir: String,
    pub priority_class: u32,
    pub affinity_mask: usize,
    /// 対話セッション ID。`u32::MAX` は「コンソールセッション」の番兵で、
    /// `agent::token::active_console_session()` に読み替える。
    pub session_id: u32,
    pub interactive: bool,
    pub dont_wait: bool,
    pub detach: bool,
    pub timeout_secs: u32,
    pub run_elevated: bool,
    pub run_limited: bool,
    pub no_profile: bool,
    pub run_as_system: bool,
    pub show_on_winlogon: bool,
    /// `-background`: `PROCESS_MODE_BACKGROUND_BEGIN` を設定する。
    pub background: bool,
    pub copy_files: Vec<String>,
}

impl Settings {
    pub fn to_msg(&self, process_id: u32) -> RemMsg {
        let mut m = RemMsg::new(crate::proto::MSGID_SETTINGS, process_id);
        let mut w = m.writer();
        w.str(&self.app);
        w.str(&self.args);
        w.str(&self.working_dir);
        w.u32(self.priority_class);
        w.u64(self.affinity_mask as u64);
        w.u32(self.session_id);
        w.bool(self.interactive);
        w.bool(self.dont_wait);
        w.bool(self.detach);
        w.u32(self.timeout_secs);
        w.bool(self.run_elevated);
        w.bool(self.run_limited);
        w.bool(self.no_profile);
        w.bool(self.run_as_system);
        w.bool(self.show_on_winlogon);
        w.bool(self.background);
        w.u32(self.copy_files.len() as u32);
        for f in &self.copy_files {
            w.str(f);
        }
        m
    }

    pub fn from_msg(msg: &RemMsg) -> Result<Self> {
        let mut r = msg.reader();
        let bad = || PsexecRsError::Internal("malformed settings".into());

        let app = r.str().ok_or_else(bad)?;
        let args = r.str().ok_or_else(bad)?;
        let working_dir = r.str().ok_or_else(bad)?;
        let priority_class = r.u32().ok_or_else(bad)?;
        let affinity_mask = r.u64().ok_or_else(bad)? as usize;
        let session_id = r.u32().ok_or_else(bad)?;
        let interactive = r.bool().ok_or_else(bad)?;
        let dont_wait = r.bool().ok_or_else(bad)?;
        let detach = r.bool().ok_or_else(bad)?;
        let timeout_secs = r.u32().ok_or_else(bad)?;
        let run_elevated = r.bool().ok_or_else(bad)?;
        let run_limited = r.bool().ok_or_else(bad)?;
        let no_profile = r.bool().ok_or_else(bad)?;
        let run_as_system = r.bool().ok_or_else(bad)?;
        let show_on_winlogon = r.bool().ok_or_else(bad)?;
        let background = r.bool().ok_or_else(bad)?;
        let n = r.u32().ok_or_else(bad)? as usize;
        // `n` は未検証の受信値なので、巨大な with_capacity を避ける。
        // 実際の要素数は後続の `r.str()` が尽きた時点でエラーになる。
        let mut copy_files = Vec::new();
        for _ in 0..n {
            copy_files.push(r.str().ok_or_else(bad)?);
        }

        Ok(Self {
            app,
            args,
            working_dir,
            priority_class,
            affinity_mask,
            session_id,
            interactive,
            dont_wait,
            detach,
            timeout_secs,
            run_elevated,
            run_limited,
            no_profile,
            run_as_system,
            show_on_winlogon,
            background,
            copy_files,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_msg_rejects_huge_copy_files_without_allocating() {
        let mut m = RemMsg::new(crate::proto::MSGID_SETTINGS, 0);
        let mut w = m.writer();
        w.str("app");
        w.str("");
        w.str("");
        w.u32(0);
        w.u64(0);
        w.u32(0);
        w.bool(false);
        w.bool(false);
        w.bool(false);
        w.u32(30);
        for _ in 0..6 {
            w.bool(false);
        }
        w.u32(u32::MAX);
        assert!(Settings::from_msg(&m).is_err());
    }
}
