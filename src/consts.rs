//! アプリ全体で共有する名前定数。
//!
//! パイプ名・SMB 作業ディレクトリ名・掃除条件などを1箇所に集約し、
//! 複数箇所に文字列を書いてずれる事故を防ぐ。

/// SMB admin$ 配下に作る作業ディレクトリ名。
pub const APP_DIR: &str = "Psexec_rs";

/// 名前付きパイプ名のプレフィックス（`\\.\pipe\<PREFIX><session>`）。
pub const PIPE_PREFIX: &str = "Psexec_rs";

/// `-p` 省略時に参照するパスワード用環境変数名。
pub const PASSWORD_ENV: &str = "PSEXEC_RS_PASSWORD";
