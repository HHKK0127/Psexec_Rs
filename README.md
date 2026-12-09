# Psexec_rs

PsExec の CLI 互換を目指す、Rust による Windows リモート実行ツール。

`\\host` 形式の構文で対象機にコマンドを送り、SMB 経由でサービスを一時登録して実行し、名前付きパイプで標準入出力を中継します。単一の実行ファイルで、クライアントとサービスを兼ねます。

![Rust](https://img.shields.io/badge/Rust-1.75%2B-red)
![Platform](https://img.shields.io/badge/Platform-Windows%20x64-blue)
![Status](https://img.shields.io/badge/Status-WIP-orange)
![License](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-green)

## 実装状況

**開発中です。README の記載と実装が一致するよう、この表を随時更新します。**

| 機能 | 状態 |
|---|---|
| `\\host cmd` によるリモート実行 | 未実装 |
| `-service` モード（サービス本体） | 未実装 |
| 名前付きパイプ 3 本の stdio 中継 | 未実装 |
| `-s`（SYSTEM 実行） | 未実装 |
| `-u` / `-p` / `-p@`（認証） | 未実装 |
| `-i`（対話セッション） | 未実装 |
| `-c` / `-f` / `-v`（ファイル転送） | 未実装 |
| `-w` / `-d` / `-t` / `-a` / `-e` / `-n` / 優先度 | 未実装 |
| `@file` / `\\a,b,c` / `\\*`（複数ホスト） | 未実装 |
| 孤児サービス・リモート exe の自動掃除 | 未実装 |
| 対話シェル（stdin 中継 / Ctrl-C） | 未実装 |

M0（リポジトリ整備）は進行中です。旧版にあった GUI の PE アナライザと管理サブコマンドは削除しました。削除したソースは `docs/removed/` に退避してあります。

### これは何ではないか

- GUI ツールではない（CLI 専用）
- Impacket の代替ではない（WMI / atexec / dcomexec / Pass-the-Hash は未対応）
- MCP サーバではない（対応は後日）

## 使い方

```
psexec_rs \\computer[,computer2[,...] | @file]
          [-u user [-p psswd | -p@ file]]
          [-n s] [-s|-e] [-x] [-i [session]]
          [-c [-f|-v]] [-w directory] [-d] [-t secs]
          [-<priority>] [-a n,n,...] cmd [arguments]
```

### 例

```bat
:: 単発実行
psexec_rs \\srv01 cmd /c whoami

:: SYSTEM で対話シェル
psexec_rs \\srv01 -s -i cmd

:: 資格情報を指定して複数ホスト
psexec_rs \\srv01,srv02 -u DOMAIN\svcadmin -p@ pass.txt ipconfig /all

:: ローカルの exe を配布して実行
psexec_rs \\srv01 -c -f .\tool.exe

:: 待たずに起動
psexec_rs \\srv01 -d -s notepad.exe
```

### 終了コード

子プロセスの終了コードをそのまま返します。ツール自身のエラーは負値です。

| 値 | 意味 |
|---|---|
| -1 | 内部エラー |
| -2 | 引数エラー |
| -3 | ローカルでの起動失敗 |
| -4 | ADMIN$ へのコピー失敗 |
| -5 | 接続タイムアウト |
| -6 | サービスの登録・起動失敗 |
| -7 | サービスと通信不能 |
| -8 | アプリのコピー失敗 |
| -9 | リモートでの起動失敗 |
| -10 | タイムアウト超過 |
| -11 | Ctrl-C による中断 |

## 動作要件

**クライアント**

- Windows 10 / 11 (x64)
- 管理者権限で実行（ADMIN$ 書き込みと SCM 接続のため）
- Rust 1.75 以上（ビルドする場合）

**対象**

- Windows Server 2012 以降、または Windows 10 / 11 (x64)
- ADMIN$ 共有に到達できること
- ドメイン管理者、または対象のローカル管理者権限
- リモートレジストリサービスが動作していること

x64 のみです。x86 の対象機には配布できません。

## ビルド

```bat
cargo build --release
:: 出力: target\release\psexec_rs.exe
```

初回ビルドのみ crates.io への接続が必要です。

バイナリは未署名のため、初回実行時に SmartScreen の警告が出ます。配布用バイナリは GitHub Releases で公開する予定です（未作成）。

## 仕組み

1. `\\host\ADMIN$` に自分自身をコピー
2. 対象の SCM にサービスを一時登録して起動
3. サービスが 3 本の名前付きパイプ（stdin / stdout / stderr）を作成
4. クライアントが接続し、実行設定を送信
5. サービスが `CreateProcessW` で子プロセスを起動し、stdio を中継
6. 終了コードを返し、サービスとリモート exe を削除

メッセージは 4 バイト単位の XOR で難読化します。暗号化ではありません。

## モジュール構成

```
src/
├── main.rs        エントリポイントとモード判定
├── cli.rs         引数パーサ
├── settings.rs    実行設定
├── error.rs       エラー型と終了コード
├── proto.rs       メッセージ定義
├── win.rs         Win32 ヘルパ
├── client/        クライアント側（share / scm / pipes）
└── agent/         サービス側（本体 / プロセス生成）
```

## セキュリティ上の注意

- **未署名バイナリ**です。配布前にコード署名を推奨します
- `-p` はプロセス一覧から見えます。`-p@` か、`-p` 省略時のプロンプト入力を推奨します
- 資格情報は `CreateServiceW` の `lpPassword` で渡すため、サービス設定には残りません
- パイプの DACL は SYSTEM と接続元 SID に限定します
- サービスは既定で `LocalSystem` として動作します。**対象機に SYSTEM のシェルが一時的に開く**ことを前提にしてください
- 正常終了・異常終了・Ctrl-C のいずれでも、サービスとリモート exe を削除します。異常終了時は次回起動時に孤児を掃除します

## 既知の制限

- WMI / Task Scheduler / DCOM の実行方式は未対応
- Pass-the-Hash は未対応
- x86 の対象機は未対応
- 実機での統合テストと CI は未整備
- 対象機にログオン中のユーザーがいない場合、`-i` は session 0 にフォールバックします

## ロードマップ

- [ ] M0 リポジトリ整備（不要モジュール削除、履歴整理、ドキュメント）
- [ ] M1 サービスモード（ディスパッチャ、制御ハンドラ）
- [ ] M2 パイプ疎通とプロトコル
- [ ] M3 プロセス起動・stdio 中継・終了コード・後始末
- [ ] M4 認証と主要フラグ
- [ ] M5 対話シェル、複数ホスト、孤児掃除
- [ ] M6 MCP サーバ対応

## 開発

```bat
cargo build --release   :: 警告ゼロで通ること
cargo test --lib
```

1 ステップ = 1 コミット。`cargo build --release` が警告を出したら次に進みません。

## ライセンス

MIT または Apache-2.0 のデュアルライセンスです。どちらかを選んで利用できます。

- [LICENSE-MIT](LICENSE-MIT)
- [LICENSE-APACHE](LICENSE-APACHE)

帰属表示は [NOTICE](NOTICE) にあります。派生作品を配布する場合は NOTICE の内容を引き継いでください。著作権表示は各ライセンスファイルに記載しています。

PsExec は Microsoft Corporation の商標です。本プロジェクトは Microsoft と提携していません。

CLI の構文と終了コードの慣習は、Sysinternals PsExec と PowerAdmin PAExec に倣っています。実装は独立したものです。

---

# 日本語

PsExec の CLI 互換を目指す Rust 実装です。**開発中**で、上の実装状況表のとおり大部分は未実装です。

旧版の GUI と管理サブコマンドは削除しました。ソースは `docs/removed/` に残しています。

## 主な違い

- GUI なし。CLI 専用
- 実行方式は SMB サービス方式のみ
- Pass-the-Hash、x86 対象機、WMI 系は未対応
- MCP 対応は後日

## 要件

クライアントは Windows 10/11 x64、管理者権限。対象は Windows Server 2012 以降の x64 で、ADMIN$ に到達できること。

## ビルド

```
cargo build --release
```

出力は `target\release\psexec_rs.exe` です。未署名のため SmartScreen の警告が出ます。

## 使い方

```
psexec_rs \\srv01 -s -i cmd
psexec_rs \\srv01 -u DOMAIN\user -p@ pass.txt ipconfig /all
psexec_rs \\srv01,srv02 -c -f .\tool.exe
```

終了コードは子プロセスの値をそのまま返し、ツール自身のエラーは -1〜-11 の負値です。

## 注意

- 未署名。配布前に署名を推奨
- `-p` はプロセス一覧から見える。`-p@` を推奨
- サービスは既定で SYSTEM。対象機に SYSTEM のシェルが一時的に開く
- 正常・異常・Ctrl-C のいずれでも後始末する。異常時は次回起動時に孤児を掃除する

## ライセンス

MIT または Apache-2.0 のデュアルライセンスです。どちらかを選んで利用できます。

- [LICENSE-MIT](LICENSE-MIT)
- [LICENSE-APACHE](LICENSE-APACHE)

帰属表示は [NOTICE](NOTICE) にあります。派生作品を配布する場合は NOTICE の内容を引き継いでください。著作権表示は各ライセンスファイルに記載しています。

PsExec は Microsoft Corporation の商標です。本プロジェクトは Microsoft と提携していません。
