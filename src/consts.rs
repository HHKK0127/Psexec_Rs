//! アプリ全体で共有する名前定数。
//!
//! クライアント側とサービス側の双方から参照するため、ここに集約する。

/// 一時サービス名のプレフィックス。
pub const SERVICE_PREFIX: &str = "psexec_rs_";

/// 名前付きパイプ名のプレフィックス（`\\.\pipe\<PREFIX><session>`）。
pub const PIPE_PREFIX: &str = "Psexec_rs";

/// `-p` 省略時に参照するパスワード用環境変数名。
pub const PSEXEC_RS_PASSWORD: &str = "PSEXEC_RS_PASSWORD";

/// Credential Manager のターゲット名プレフィックス（`psexec_rs/<profile>`）。
pub const CRED_PREFIX: &str = "psexec_rs/";
