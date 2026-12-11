# Changelog

このプロジェクトの主な変更点を記録する。書式は [Keep a Changelog](https://keepachangelog.com/ja/1.1.0/) に倣う。

## [0.2.0] - 2026-12-11

MCP サーバ対応と、資格情報を argv に載せない受け渡し。

### 追加

- `mcp` サブコマンド: MCP（Model Context Protocol）サーバ。JSON-RPC 2.0 over stdio を自前実装し、`psexec_run`（リモート実行）と `psexec_list_hosts`（`\\*` の列挙）の 2 ツールを公開する
- `mcp` の `--allow-host <glob>`: 許可ホストの絞り込み（未指定は全許可、`*` / `?` 可）
- `cred` サブコマンド: Credential Manager の `set` / `del` / `list`（対象は `psexec_rs/<name>`）
- `--profile <name>`: Credential Manager のパスワードで認証（`-u` 必須）

### 変更

- パスワードの解決順を `--profile` > `-p` > `-p@` > `PSEXEC_RS_PASSWORD` > プロンプト に変更

### 修正

- 認証失敗を専用終了コード `-12` に分離（`-4` は ADMIN$ へのコピー失敗のみ）。`v0.1.1` から

### 既知の制限（MCP）

- ストリーミングなし。`-i` への入力は不可（子の stdin は `null`）。`-x` の目視確認は不可
- 出力は 256KB で切り詰め。タイムアウトは既定 300 秒、上限 3600 秒
- `isError` は終了コードが負のときのみ `true`（子プロセスの非ゼロ終了は正常な結果）

詳細は `docs/MCP.md` を参照。

## [0.1.1] - 2026-12-11

### 追加

- `PSEXEC_RS_TRACE`: 段階ごとの所要ミリ秒を stderr に出力

### 修正

- 認証失敗を専用終了コード `-12` に（`-4` は ADMIN$ へのコピー失敗のみ）
- `-w` の存在確認をサービス側で行うようにし、`-12`（認証失敗）の文言を調整

`Cargo.toml` の version は 0.1.0 のまま（`serverInfo` も同値）。

## [0.1.0] - 2026-12-10

初回リリース。PsExec 互換の Windows リモート実行ツール。

### 追加

- リモート実行（一時サービス + 名前付きパイプ 4 本で stdio を中継）
- 認証: `-s` / `-u` / `-p` / `-p@` / `-p@d`、`-p` 省略時のプロンプト入力
- 対話: `-i [session]`、`-x`（Winlogon デスクトップ、`-s` 必須）
- ファイル転送: `-c` / `-f` / `-v`
- 実行制御: `-d`（切り離し）、`-w`（作業ディレクトリ）、`-e` / `-env`（環境）
- タイムアウト: `-t`、`-n`（TCP 445 事前プローブ、一部実装）
- スケジューリング: `-a`（CPU アフィニティ、1 始まり・範囲可）、`-<priority>`（優先度）
- 複数ホスト: `\\a,b` / `@file` / `\\*`（ドメインのコンピュータアカウントを列挙）
- 後始末: サービス・転送 exe・1 時間超の古い転送ファイル・無意味な `PendingFileRenameOperations`

### 既知の制限

- `-n` の timeout 分岐は未検証（検証環境が任意の TCP 接続を受理するため）
- Store アプリ版の `notepad` / `calc` は `-i` でも起動しない（AppModel 未対応）
- x86 の対象機は未対応（x64 のみ）
- バイナリは署名なし

検証済み・未検証の詳細は `docs/VERIFICATION.md` を参照。
