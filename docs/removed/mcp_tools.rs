//! MCP ツールの引数定義。
//!
//! 各構造体は `schemars::JsonSchema` を導出し、MCP の `tools/list` が返す
//! inputSchema を生成する。説明コメントはスキーマの description になる。

use schemars::JsonSchema;
use serde::Deserialize;

/// 対象ホストのみを取る共通引数。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct HostArg {
    /// 対象ホスト。省略時はサーバ既定ホスト
    pub host: Option<String>,
}

/// リモートコマンド実行。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExecArgs {
    /// 対象ホスト。省略時はサーバ既定ホスト
    pub host: Option<String>,
    /// 実行するコマンドライン（cmd.exe /c 相当で解釈）
    pub command: String,
    /// 実行方式のヒント（smb | wmi | task | dcom。現状は未使用）
    pub method: Option<String>,
    /// リモート側の作業ディレクトリ
    pub working_dir: Option<String>,
    /// 対象に exe をコピーして実行（-c）
    pub copy: Option<bool>,
    /// SYSTEM 権限で実行（-s）
    pub system: Option<bool>,
    /// セッション ID 指定で対話実行（-i）
    pub interactive: Option<u32>,
    /// 終了を待たない（-d）
    pub dont_wait: Option<bool>,
    /// タイムアウト秒（0 で無制限）
    pub timeout_secs: Option<u32>,
    /// 認証ユーザー（DOMAIN\user）
    pub user: Option<String>,
    /// 認証パスワード。省略時はサーバ既定の環境変数
    pub password: Option<String>,
}

/// サービスを名前で指定する操作。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ServiceArgs {
    pub host: Option<String>,
    pub name: String,
}

/// サービス一覧。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ServiceListArgs {
    pub host: Option<String>,
    /// 名前/表示名の部分一致フィルタ
    pub filter: Option<String>,
    /// 実行中のみ返す
    pub running_only: Option<bool>,
}

/// サービス作成。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ServiceCreateArgs {
    pub host: Option<String>,
    pub name: String,
    /// サービスの実行ファイルパス
    pub path: String,
    pub display_name: Option<String>,
    /// auto | delayed | manual | disabled | boot | system
    pub startup: Option<String>,
}

/// レジストリ値（読み取り/削除）。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RegistryArgs {
    pub host: Option<String>,
    /// HKEY_LOCAL_MACHINE\Software\... 形式
    pub key: String,
    pub value: String,
}

/// レジストリ書き込み。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RegistryWriteArgs {
    pub host: Option<String>,
    pub key: String,
    pub value: String,
    pub data: String,
    /// REG_SZ | REG_EXPAND_SZ | REG_DWORD | REG_QWORD | REG_BINARY | REG_MULTI_SZ
    pub r#type: Option<String>,
}

/// レジストリ列挙。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RegistryListArgs {
    pub host: Option<String>,
    pub key: String,
}

/// スクリプト実行。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ScriptArgs {
    pub host: Option<String>,
    /// ps | vbs | batch | js
    pub r#type: String,
    /// スクリプト本文。file と排他
    pub content: Option<String>,
    /// ローカルのスクリプトファイルパス。content と排他
    pub file: Option<String>,
    pub args: Option<String>,
    pub timeout_secs: Option<u32>,
}

/// ファイル転送。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct TransferArgs {
    pub host: Option<String>,
    /// upload | download
    pub direction: String,
    pub source: String,
    pub destination: String,
}

/// PE ファイル解析。
#[derive(Debug, Deserialize, JsonSchema)]
pub struct AnalyzeArgs {
    /// ローカルの PE ファイルパス
    pub path: String,
    /// 文字列抽出も含める
    pub include_strings: Option<bool>,
}
