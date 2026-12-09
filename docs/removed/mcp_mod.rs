//! MCP (Model Context Protocol) サーバ。
//!
//! stdio トランスポートで動作し、AI エージェントから Psexec_rs の機能
//! （リモート実行 / サービス / レジストリ / スクリプト / 転送 / PE 解析）を
//! ツールとして呼び出せるようにする。
//!
//! 重要: stdio では stdout が JSON-RPC 専用。起動時に
//! [`crate::out::silence_stdout`] を呼ぶこと（`main.rs` 側で実施）。

mod dispatch;
mod tools;

pub use tools::*;

use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::stdio,
    ErrorData as McpError, ServerHandler, ServiceExt,
};
use std::sync::Arc;

/// MCP サーバの実行時設定。
#[derive(Clone)]
pub struct McpState {
    pub default_host: Option<String>,
    pub default_user: Option<String>,
    pub password_env: String,
    pub read_only: bool,
}

impl McpState {
    pub fn new(
        host: Option<String>,
        user: Option<String>,
        password_env: String,
        read_only: bool,
    ) -> Self {
        Self {
            default_host: host,
            default_user: user,
            password_env,
            read_only,
        }
    }

    /// 引数 > サーバ既定値 の優先順で対象・資格情報を解決する。
    pub fn resolve(
        &self,
        host: Option<String>,
        user: Option<String>,
        pass: Option<String>,
    ) -> (Option<String>, Option<String>, Option<String>) {
        let host = host.or_else(|| self.default_host.clone());
        let user = user.or_else(|| self.default_user.clone());
        let pass = pass.or_else(|| {
            std::env::var(&self.password_env)
                .ok()
                .filter(|s| !s.is_empty())
        });
        (host, user, pass)
    }

    /// read-only モードでの書き込みを拒否する。
    pub fn guard_write(&self) -> Result<(), McpError> {
        if self.read_only {
            return Err(McpError::invalid_request(
                "read-only mode: write operations are disabled",
                None,
            ));
        }
        Ok(())
    }
}

/// MCP サーバ本体。
#[derive(Clone)]
pub struct PsexecRsMcp {
    state: Arc<McpState>,
    tool_router: ToolRouter<Self>,
}

impl PsexecRsMcp {
    pub fn new(state: McpState) -> Self {
        Self {
            state: Arc::new(state),
            tool_router: Self::tool_router(),
        }
    }
}

#[tool_router]
impl PsexecRsMcp {
    #[tool(description = "Windows ホスト上でコマンドを実行し、stdout/stderr と exit code を返す")]
    async fn exec(&self, Parameters(a): Parameters<ExecArgs>) -> Result<CallToolResult, McpError> {
        let (host, user, pass) =
            self.state
                .resolve(a.host.clone(), a.user.clone(), a.password.clone());
        dispatch::exec(host, user, pass, a).await
    }

    #[tool(description = "PE ファイルを解析し、ヘッダ・インポート・署名・バージョン情報を返す")]
    async fn pe_analyze(
        &self,
        Parameters(a): Parameters<AnalyzeArgs>,
    ) -> Result<CallToolResult, McpError> {
        dispatch::analyze(a).await
    }

    #[tool(description = "サービス一覧を取得する")]
    async fn service_list(
        &self,
        Parameters(a): Parameters<ServiceListArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (host, _, _) = self.state.resolve(a.host, None, None);
        dispatch::service_list(host, a.filter, a.running_only.unwrap_or(false)).await
    }

    #[tool(description = "サービスの詳細を取得する")]
    async fn service_get(
        &self,
        Parameters(a): Parameters<ServiceArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (host, _, _) = self.state.resolve(a.host, None, None);
        dispatch::service_get(host, a.name).await
    }

    #[tool(description = "サービスを開始する")]
    async fn service_start(
        &self,
        Parameters(a): Parameters<ServiceArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.state.guard_write()?;
        let (host, _, _) = self.state.resolve(a.host, None, None);
        dispatch::service_start(host, a.name).await
    }

    #[tool(description = "サービスを停止する")]
    async fn service_stop(
        &self,
        Parameters(a): Parameters<ServiceArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.state.guard_write()?;
        let (host, _, _) = self.state.resolve(a.host, None, None);
        dispatch::service_stop(host, a.name).await
    }

    #[tool(description = "サービスを再起動する")]
    async fn service_restart(
        &self,
        Parameters(a): Parameters<ServiceArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.state.guard_write()?;
        let (host, _, _) = self.state.resolve(a.host, None, None);
        dispatch::service_restart(host, a.name).await
    }

    #[tool(description = "サービスを作成する（既定は自動起動）")]
    async fn service_create(
        &self,
        Parameters(a): Parameters<ServiceCreateArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.state.guard_write()?;
        let (host, _, _) = self.state.resolve(a.host.clone(), None, None);
        dispatch::service_create(host, a).await
    }

    #[tool(description = "サービスを削除する")]
    async fn service_delete(
        &self,
        Parameters(a): Parameters<ServiceArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.state.guard_write()?;
        let (host, _, _) = self.state.resolve(a.host, None, None);
        dispatch::service_delete(host, a.name).await
    }

    #[tool(description = "レジストリ値を読み取る")]
    async fn registry_read(
        &self,
        Parameters(a): Parameters<RegistryArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (host, _, _) = self.state.resolve(a.host, None, None);
        dispatch::registry_read(host, a.key, a.value).await
    }

    #[tool(description = "レジストリ値を書き込む")]
    async fn registry_write(
        &self,
        Parameters(a): Parameters<RegistryWriteArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.state.guard_write()?;
        let (host, _, _) = self.state.resolve(a.host.clone(), None, None);
        dispatch::registry_write(host, a).await
    }

    #[tool(description = "レジストリ値を削除する")]
    async fn registry_delete(
        &self,
        Parameters(a): Parameters<RegistryArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.state.guard_write()?;
        let (host, _, _) = self.state.resolve(a.host, None, None);
        dispatch::registry_delete(host, a.key, a.value).await
    }

    #[tool(description = "レジストリキー配下の値を列挙する")]
    async fn registry_list(
        &self,
        Parameters(a): Parameters<RegistryListArgs>,
    ) -> Result<CallToolResult, McpError> {
        let (host, _, _) = self.state.resolve(a.host, None, None);
        dispatch::registry_list(host, a.key).await
    }

    #[tool(description = "PowerShell / VBScript / Batch / JavaScript を実行する")]
    async fn script_run(
        &self,
        Parameters(a): Parameters<ScriptArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.state.guard_write()?;
        let (host, _, _) = self.state.resolve(a.host.clone(), None, None);
        dispatch::script_run(host, a).await
    }

    #[tool(description = "SMB でファイルを送受信する")]
    async fn transfer(
        &self,
        Parameters(a): Parameters<TransferArgs>,
    ) -> Result<CallToolResult, McpError> {
        self.state.guard_write()?;
        let (host, _, _) = self.state.resolve(a.host.clone(), None, None);
        dispatch::transfer(host, a).await
    }
}

#[tool_handler]
impl ServerHandler for PsexecRsMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            "Psexec_rs: Windows のリモート実行・サービス・レジストリ・PE 解析。\
             破壊的操作は read_only で無効化される。\
             結果 JSON の \"mock\": true は未実装のスタブ応答を表す。",
        )
    }
}

/// stdio トランスポートで MCP サーバを起動し、終了まで待機する。
pub async fn run_stdio(state: McpState) -> Result<(), Box<dyn std::error::Error>> {
    let service = PsexecRsMcp::new(state).serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}
