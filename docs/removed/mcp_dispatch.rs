//! MCP ツール実装。
//!
//! 既存クレートの API を呼び、結果を必ず JSON テキストとして返す。
//! 失敗時も `CallToolResult::error` で返し、JSON-RPC レイヤを落とさない。

use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::ErrorData as McpError;
use serde_json::{json, Value};

use super::tools::*;

fn ok(v: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![ContentBlock::text(
        v.to_string(),
    )]))
}

fn err(e: impl std::fmt::Display) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::error(vec![ContentBlock::text(
        json!({ "ok": false, "error": e.to_string() }).to_string(),
    )]))
}

fn host_or_default(host: Option<String>) -> String {
    host.unwrap_or_else(|| "localhost".to_string())
}

// ---------------------------------------------------------------------------
// PE 解析
// ---------------------------------------------------------------------------

pub async fn analyze(a: AnalyzeArgs) -> Result<CallToolResult, McpError> {
    let path = std::path::PathBuf::from(&a.path);
    // 解析は CPU バウンドなのでブロッキングプールへ
    let res = tokio::task::spawn_blocking(move || crate::analyzer::analyze_file(&path))
        .await
        .map_err(|e| McpError::internal_error(e.to_string(), None))?;

    match res {
        Ok(r) => {
            let mut v = json!({
                "ok": true,
                "file": r.file_name,
                "path": r.file_path,
                "size": r.file_size,
                "sha256": r.sha256,
                "machine": r.pe_info.machine,
                "subsystem": r.pe_info.subsystem,
                "entry_point": r.pe_info.entry_point,
                "image_base": r.pe_info.image_base,
                "is_64bit": r.pe_info.is_64bit,
                "sections": r.pe_info.sections,
                "imports": r.imports.iter()
                    .map(|d| json!({ "dll": d.name, "functions": d.functions }))
                    .collect::<Vec<_>>(),
                "signature": r.signature.status,
                "signer": r.signature.signer,
                "version": {
                    "company": r.version_info.company_name,
                    "product": r.version_info.product_name,
                    "file_version": r.version_info.file_version,
                },
            });
            if a.include_strings.unwrap_or(false) {
                v["strings_ascii"] = json!(r.strings_ascii);
                v["strings_unicode"] = json!(r.strings_unicode);
            }
            ok(v)
        }
        Err(e) => err(e),
    }
}

// ---------------------------------------------------------------------------
// リモート実行
// ---------------------------------------------------------------------------

pub async fn exec(
    host: Option<String>,
    user: Option<String>,
    pass: Option<String>,
    a: ExecArgs,
) -> Result<CallToolResult, McpError> {
    let host = host.ok_or_else(|| McpError::invalid_params("host required", None))?;
    let use_custom_auth = user.is_some();

    let rx = crate::remote_executor::execute_remote_command(
        &host,
        &a.command,
        use_custom_auth,
        user.as_deref().unwrap_or(""),
        pass.as_deref().unwrap_or(""),
        a.system.unwrap_or(false),
    );

    // 受信側はブロッキングなのでブロッキングプールへ逃がす
    let lines = tokio::task::spawn_blocking(move || {
        let mut v = Vec::new();
        while let Ok(l) = rx.recv() {
            v.push(l);
        }
        v
    })
    .await
    .map_err(|e| McpError::internal_error(e.to_string(), None))?;

    ok(json!({
        "ok": true,
        "mock": true,
        "host": host,
        "engine": "winrm",
        // 現行 remote_executor は終了コードを返さない。
        // 0 を返すとエージェントが成功と誤認するため null にする。
        "exit_code": Value::Null,
        "output": lines,
    }))
}

// ---------------------------------------------------------------------------
// サービス
// ---------------------------------------------------------------------------

pub async fn service_list(
    host: Option<String>,
    filter: Option<String>,
    running_only: bool,
) -> Result<CallToolResult, McpError> {
    match crate::cli_handlers::get_service_list(host, filter, running_only).await {
        Ok(r) => ok(json!({
            "ok": true,
            "mock": true,
            "count": r.count,
            "services": r.services,
        })),
        Err(e) => err(e),
    }
}

pub async fn service_get(host: Option<String>, name: String) -> Result<CallToolResult, McpError> {
    let target = host_or_default(host);
    let ctx = crate::service::ServiceContext::new(&target);
    match crate::service::get_service(&ctx, &name).await {
        Ok(s) => ok(json!({
            "ok": true,
            "mock": true,
            "name": s.name,
            "display_name": s.display_name,
            "state": format!("{}", s.state),
            "startup_type": format!("{}", s.startup_type),
            "path": s.path,
            "account": s.account,
            "dependencies": s.dependencies,
        })),
        Err(e) => err(e),
    }
}

pub async fn service_start(host: Option<String>, name: String) -> Result<CallToolResult, McpError> {
    match crate::cli_handlers::start_service_op(host, name).await {
        Ok(r) => ok(json!({ "ok": r.success, "message": r.message, "mock": true })),
        Err(e) => err(e),
    }
}

pub async fn service_stop(host: Option<String>, name: String) -> Result<CallToolResult, McpError> {
    match crate::cli_handlers::stop_service_op(host, name).await {
        Ok(r) => ok(json!({ "ok": r.success, "message": r.message, "mock": true })),
        Err(e) => err(e),
    }
}

pub async fn service_restart(host: Option<String>, name: String) -> Result<CallToolResult, McpError> {
    match crate::cli_handlers::restart_service_op(host, name).await {
        Ok(r) => ok(json!({ "ok": r.success, "message": r.message, "mock": true })),
        Err(e) => err(e),
    }
}

pub async fn service_create(
    host: Option<String>,
    a: ServiceCreateArgs,
) -> Result<CallToolResult, McpError> {
    use crate::service::ServiceStartupType;
    let startup = match a.startup.as_deref().map(|s| s.to_lowercase()) {
        Some(ref s) if s == "manual" => ServiceStartupType::Manual,
        Some(ref s) if s == "disabled" => ServiceStartupType::Disabled,
        Some(ref s) if s == "boot" => ServiceStartupType::Boot,
        Some(ref s) if s == "system" => ServiceStartupType::System,
        Some(ref s) if s == "delayed" => ServiceStartupType::AutomaticDelayedStart,
        _ => ServiceStartupType::Automatic,
    };

    let target = host_or_default(host);
    let ctx = crate::service::ServiceContext::new(&target);
    let display = a.display_name.unwrap_or_else(|| a.name.clone());

    match crate::service::create_service(&ctx, &a.name, &display, &a.path, startup).await {
        Ok(r) => ok(json!({
            "ok": r.success,
            "service": r.service_name,
            "error": r.error_message,
            "mock": true,
        })),
        Err(e) => err(e),
    }
}

pub async fn service_delete(host: Option<String>, name: String) -> Result<CallToolResult, McpError> {
    let target = host_or_default(host);
    let ctx = crate::service::ServiceContext::new(&target);
    match crate::service::delete_service(&ctx, &name).await {
        Ok(r) => ok(json!({
            "ok": r.success,
            "service": r.service_name,
            "error": r.error_message,
            "mock": true,
        })),
        Err(e) => err(e),
    }
}

// ---------------------------------------------------------------------------
// レジストリ
// ---------------------------------------------------------------------------

fn registry_ctx(host: Option<String>) -> crate::registry::RegistryContext {
    crate::registry::RegistryContext::new(
        &host_or_default(host),
        crate::registry::RegistryHive::HKEY_LOCAL_MACHINE,
    )
}

pub async fn registry_read(
    host: Option<String>,
    key: String,
    value: String,
) -> Result<CallToolResult, McpError> {
    let ctx = registry_ctx(host);
    match crate::registry::read_registry_value(&ctx, &key, &value).await {
        Ok(v) => ok(json!({ "ok": true, "mock": true, "value": format!("{:?}", v) })),
        Err(e) => err(e),
    }
}

pub async fn registry_write(
    host: Option<String>,
    a: RegistryWriteArgs,
) -> Result<CallToolResult, McpError> {
    let ty = a.r#type.unwrap_or_else(|| "REG_SZ".to_string());
    match crate::cli_handlers::write_registry_op(host, a.key, a.value, a.data, ty).await {
        Ok(r) => ok(json!({ "ok": r.success, "message": r.message, "mock": true })),
        Err(e) => err(e),
    }
}

pub async fn registry_delete(
    host: Option<String>,
    key: String,
    value: String,
) -> Result<CallToolResult, McpError> {
    match crate::cli_handlers::delete_registry_op(host, key, value).await {
        Ok(r) => ok(json!({ "ok": r.success, "message": r.message, "mock": true })),
        Err(e) => err(e),
    }
}

pub async fn registry_list(host: Option<String>, key: String) -> Result<CallToolResult, McpError> {
    match crate::cli_handlers::get_registry_entries(host, key).await {
        Ok(r) => ok(json!({
            "ok": true,
            "mock": true,
            "path": r.path,
            "count": r.count,
            "entries": r.entries,
        })),
        Err(e) => err(e),
    }
}

// ---------------------------------------------------------------------------
// スクリプト
// ---------------------------------------------------------------------------

pub async fn script_run(
    host: Option<String>,
    a: ScriptArgs,
) -> Result<CallToolResult, McpError> {
    let content = match (a.content, a.file) {
        (Some(c), None) => c,
        (None, Some(f)) => match std::fs::read_to_string(&f) {
            Ok(c) => c,
            Err(e) => {
                return Err(McpError::invalid_params(
                    format!("failed to read script file '{}': {}", f, e),
                    None,
                ))
            }
        },
        (Some(_), Some(_)) => {
            return Err(McpError::invalid_params(
                "content and file are mutually exclusive",
                None,
            ))
        }
        (None, None) => {
            return Err(McpError::invalid_params("content or file is required", None))
        }
    };

    match crate::cli_handlers::execute_script_op(host, a.r#type, content, a.args).await {
        Ok(r) => ok(json!({
            "ok": r.exit_code == 0,
            "mock": true,
            "exit_code": r.exit_code,
            "stdout": r.stdout,
            "stderr": r.stderr,
            "execution_time_ms": r.execution_time_ms,
        })),
        Err(e) => err(e),
    }
}

// ---------------------------------------------------------------------------
// ファイル転送
// ---------------------------------------------------------------------------

pub async fn transfer(
    _host: Option<String>,
    a: TransferArgs,
) -> Result<CallToolResult, McpError> {
    use crate::file_transfer::{FileTransferContext, TransferDirection};

    let direction = match a.direction.to_lowercase().as_str() {
        "upload" => TransferDirection::Upload,
        "download" => TransferDirection::Download,
        other => {
            return Err(McpError::invalid_params(
                format!("unknown direction '{}' (upload|download)", other),
                None,
            ))
        }
    };

    let ctx = FileTransferContext::new(direction, &a.source, &a.destination);
    match crate::file_transfer::transfer(&ctx).await {
        Ok(r) => ok(json!({
            "ok": r.success,
            "mock": true,
            "bytes_transferred": r.bytes_transferred,
            "files_count": r.files_count,
            "error": r.error_message,
        })),
        Err(e) => err(e),
    }
}
