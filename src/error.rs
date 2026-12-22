use std::fmt;

pub const EXIT_INTERNAL: i32 = -1;
pub const EXIT_ARGS: i32 = -2;
pub const EXIT_LOCAL_SPAWN: i32 = -3;
pub const EXIT_COPY_SELF: i32 = -4;
pub const EXIT_CONNECT_TIMEOUT: i32 = -5;
pub const EXIT_SERVICE_START: i32 = -6;
pub const EXIT_PIPE_COMM: i32 = -7;
pub const EXIT_COPY_APP: i32 = -8;
pub const EXIT_REMOTE_SPAWN: i32 = -9;
pub const EXIT_TIMEOUT: i32 = -10;
pub const EXIT_INTERRUPTED: i32 = -11;
pub const EXIT_AUTH: i32 = -12;
pub const EXIT_NOT_ELEVATED: i32 = -13;
/// MCP 側の wall-clock 上限で打ち切った（子プロセス自身のタイムアウト `-10` とは別）。
pub const EXIT_MCP_TIMEOUT: i32 = -14;

/// 非昇格時の共通メッセージ（CLI と MCP で同じ文言）。
pub const ELEVATION_MSG: &str = "管理者として実行してください（ADMIN$ 書き込みと SCM 接続に必要）";

#[derive(Debug)]
pub enum PsexecRsError {
    Internal(String),
    Args(String),
    LocalSpawn(String),
    CopySelf(String),
    ConnectTimeout(String),
    ServiceStart(String),
    PipeComm(String),
    CopyApp(String),
    RemoteSpawn(String),
    Timeout(String),
    Interrupted,
    /// MCP スクリプトの全体予算が子起動前に尽きた（子は起動しない）。
    Deadline {
        message: String,
        setup_ms: u64,
    },
    Auth(String),
    /// `StartServiceW` の失敗。`detail` は `service=... exe=...`。
    /// 1053 などでは `hint` を別の error 行として出す（呼び出し側が `hint()` を読む）。
    StartService {
        code: u32,
        detail: String,
        hint: Option<&'static str>,
    },
    /// Win32 API 失敗。`exit` は終了コード表に合わせた値を呼び出し側が指定する。
    Win32 {
        context: &'static str,
        code: u32,
        exit: i32,
    },
}

impl PsexecRsError {
    pub fn code(&self) -> i32 {
        match self {
            Self::Internal(_) => EXIT_INTERNAL,
            Self::Args(_) => EXIT_ARGS,
            Self::LocalSpawn(_) => EXIT_LOCAL_SPAWN,
            Self::CopySelf(_) => EXIT_COPY_SELF,
            Self::ConnectTimeout(_) => EXIT_CONNECT_TIMEOUT,
            Self::ServiceStart(_) => EXIT_SERVICE_START,
            Self::PipeComm(_) => EXIT_PIPE_COMM,
            Self::CopyApp(_) => EXIT_COPY_APP,
            Self::RemoteSpawn(_) => EXIT_REMOTE_SPAWN,
            Self::Timeout(_) => EXIT_TIMEOUT,
            Self::Interrupted => EXIT_INTERRUPTED,
            Self::Deadline { .. } => EXIT_MCP_TIMEOUT,
            Self::Auth(_) => EXIT_AUTH,
            Self::StartService { .. } => EXIT_SERVICE_START,
            Self::Win32 { exit, .. } => *exit,
        }
    }

    /// `StartServiceW` 失敗に添えるヒント（error レベルで別行に出す）。
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Self::StartService { hint, .. } => *hint,
            _ => None,
        }
    }

    /// Win32 エラー。終了コードは呼び出し側の分類で決める（既定は内部エラー）。
    pub fn win32_exit(context: &'static str, exit: i32) -> Self {
        Self::Win32 {
            context,
            code: crate::win::last_error(),
            exit,
        }
    }

    /// 既知の Win32 コードで Win32 エラーを作る（テスト用の注入や事前取得に）。
    pub fn win32_code(context: &'static str, code: u32, exit: i32) -> Self {
        Self::Win32 {
            context,
            code,
            exit,
        }
    }

    /// 既定（内部エラー扱い）。分類済みの経路では `win32_exit` を使う。
    pub fn win32(context: &'static str) -> Self {
        Self::win32_exit(context, EXIT_INTERNAL)
    }
}

impl fmt::Display for PsexecRsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Internal(m) => write!(f, "internal error: {m}"),
            Self::Args(m) => write!(f, "invalid arguments: {m}"),
            Self::LocalSpawn(m) => write!(f, "failed to spawn locally: {m}"),
            Self::CopySelf(m) => write!(f, "failed to copy to ADMIN$: {m}"),
            Self::ConnectTimeout(m) => write!(f, "connection timed out: {m}"),
            Self::ServiceStart(m) => write!(f, "failed to install or start service: {m}"),
            Self::PipeComm(m) => write!(f, "pipe communication failed: {m}"),
            Self::CopyApp(m) => write!(f, "failed to copy application: {m}"),
            Self::RemoteSpawn(m) => write!(f, "failed to spawn remotely: {m}"),
            Self::Timeout(m) => write!(f, "terminated after timeout: {m}"),
            Self::Interrupted => write!(f, "interrupted by Ctrl-C"),
            Self::Deadline { message, .. } => write!(f, "script deadline reached: {}", message),
            Self::Auth(m) => write!(
                f,
                "認証に失敗しました（資格情報またはアクセス権を確認してください）: {m}"
            ),
            Self::StartService { code, detail, .. } => write!(
                f,
                "StartServiceW: {} ({})",
                std::io::Error::from_raw_os_error(*code as i32),
                detail
            ),
            Self::Win32 { context, code, .. } => write!(
                f,
                "{}: {}",
                context,
                std::io::Error::from_raw_os_error(*code as i32)
            ),
        }
    }
}

impl std::error::Error for PsexecRsError {}

pub type Result<T> = std::result::Result<T, PsexecRsError>;
