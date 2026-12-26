# Psexec_rs

[English](README.en.md) | 日本語

PsExec の CLI 互換を目指す、Rust による Windows リモート実行ツールです。

`\\host` 形式の構文で対象機にコマンドを送り、SMB 経由でサービスを一時登録して実行し、名前付きパイプで標準入出力を中継します。単一の実行ファイルで、クライアントとサービスを兼ねます。

実機で検証済みの範囲と未検証項目は [`docs/VERIFICATION.md`](docs/VERIFICATION.md) にまとめています。

![Rust](https://img.shields.io/badge/Rust-1.93.1-red)
![Platform](https://img.shields.io/badge/Platform-Windows%20x64-blue)
![Status](https://img.shields.io/badge/Status-1.1.5-blue)
![License](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-green)

## 実装状況

**v1.1.5 を公開済みです。README の記載と実装が一致するよう、この表を随時更新します。**

| 機能 | 状態 |
|---|---|
| `\\host cmd` によるリモート実行 | 実装済み |
| 末尾に置いたホストの認識（`... cmd ... \\host`、PsExec 互換） | 実装済み |
| ホスト省略時のローカル実行 | 実装済み |
| `-service` モード（サービス本体） | 実装済み |
| 名前付きパイプ 4 本（制御 1 + stdio 3）の stdio 中継 | 実装済み |
| 接続元 SID の検証 | 実装済み |
| `-s`（SYSTEM 実行。`-i` 併用時は対象セッションの SYSTEM） | 実装済み |
| `-u` / `-p`（認証） | 実装済み |
| `-p@` / `-p@d`（パスワードファイル） | 実装済み |
| `-p` 省略時のプロンプト入力（エコー抑止） | 実装済み |
| `-w`（作業ディレクトリ） | 実装済み |
| `-e`（プロファイル非ロード） | 実装済み |
| `-env VAR=VALUE`（子プロセスの環境変数を上書き。複数指定可） | 実装済み |
| `-stdin` / `-stdout` / `-stderr file`（ローカルファイルとの入出力リダイレクト） | 実装済み |
| `-d`（待たずに起動し、サービスは子の終了まで継続） | 実装済み |
| `-t`（タイムアウト） | 実装済み |
| `-n`（TCP 445 事前プローブ + パイプ接続のタイムアウト） | 実装済み |
| 子プロセスの終了コード伝播 | 実装済み |
| Ctrl-C による子プロセスツリーの停止 | 実装済み |
| 正常・異常終了時のサービスとリモート exe の削除 | 実装済み |
| クライアント強制終了時のサービス検出と exe の自己削除 | 実装済み |
| `-c` / `-f` / `-v`（ファイル転送） | 実装済み |
| `-i`（対話セッション。既定はコンソールセッション。子のコンソール窓を表示） | 実装済み |
| `-a`（CPU アフィニティ） | 実装済み |
| `-<priority>`（優先度） | 実装済み |
| `-x`（Winlogon デスクトップへの表示） | 実装済み |
| `-r <name>`（サービス名の指定） | 実装済み |
| `-h` / `-elevated`（リンクされた昇格トークンで起動） | 実装済み |
| `-l`（制限トークン + 低整合性） | 実装済み |
| `-background`（背景モード） | 実装済み |
| `-accepteula` / `-nobanner`（解析して無視） | 実装済み |
| `@file` / `\\a,b,c`（複数ホスト, 直列） | 実装済み |
| `\\*`（全ホスト列挙） | 実装済み |
| `cred` サブコマンド（Credential Manager の set / del / list） | 実装済み |
| `--profile`（Credential Manager のパスワード） | 実装済み |
| `--encoding`（子出力の復号。`auto` / `utf8` / `cp932` / `sjis` / `raw`） | 実装済み |
| `--console-encoding`（psexec_rs 自身のローカル出力の符号化） | 実装済み |
| `--hyperlink`（stderr のエラー枠の http(s) URL を OSC 8 リンクにする） | 実装済み |
| `--log-level` / `--debug` / `--log-file` / `--log-append` / `--log-max-bytes` | 実装済み |
| 未知の `-` / `--` オプションを `unknown option:` で拒否（`-2`） | 実装済み |
| `--parallel N`（ホスト並列実行、1〜16） | 実装済み |
| `--dry-run`（接続せず解決結果を表示） | 実装済み |
| `-13`（非昇格を接続前に検出） | 実装済み |
| `-c` の完全性検査（コピー後にサイズと SHA-256 を照合） | 実装済み |
| `mcp`（MCP サーバ、JSON-RPC over stdio） | 実装済み |
| `mcp --eval`（MCP クライアント無しでスクリプトを 1 回実行） | 実装済み |
| Code Mode（`execute` ツール。単一スクリプトから `psexec.run` / `runAll` / `hosts` を同期呼び出し） | 実装済み |
| `psexec.runAll` の進捗バー（stderr TTY のみ。`--no-progress` / `NO_PROGRESS` / `TERM=dumb` で抑止） | 実装済み |

旧版の MCP プロトタイプ（`rmcp` / `schemars` ベース）と、`windows` クレート時代の Win32 実装は `docs/removed/` に退避してあります（現行の `mcp` は外部クレートに依存しない自前実装です）。

### これは何ではないか

- GUI ツールではない（CLI 専用）
- Impacket の代替ではない（WMI / atexec / dcomexec / Pass-the-Hash は未対応）

## 使い方

```
psexec_rs \\computer[,computer2[,...] | @file | *]
          [-u user [-p psswd | -p@ file[-d] | --profile name]]
          [-n s] [-s|-e] [-x] [-i [session]] [-h | -l | -background]
          [-c [-f|-v]] [-w directory] [-env VAR=VALUE] [-stdin file]
          [-stdout file] [-stderr file] [-d] [-t secs] [-r name]
          [-<priority>] [-a n,n,...]
          [--encoding auto|utf8|cp932|sjis|raw]
          [--console-encoding auto|utf8|cp932|raw]
          [--hyperlink auto|always|never]
          [--log-level error|warn|info|debug|trace]
          [--log-file path] [--log-append] [--log-max-bytes n]
          [--parallel n] [--dry-run]
          cmd [arguments] [\\computer[,computer2[,...]]]
```

ホストは先頭でも末尾でもよい（PsExec 互換）。オプションの値を除き、最初の `\\` 始まりをホストとする
（例: `psexec_rs -u user -p pass -h cmd /c hostname \\srv01`）。

副作用: ホスト未指定で先頭に UNC を置くとホストとして食われる（PsExec 同挙動）。ローカル実行で UNC を
渡すときは `\\127.0.0.1` を明示するか `-w` を使う。

### 出力の符号化と端末描画

- `--encoding auto|utf8|cp932|sjis|raw`（既定 `auto`）: **子プロセスの stdout / stderr** をどう復号するか。`auto` はストリームごとに UTF-8 の妥当性を検査する。コンソール出力 CP（`GetConsoleOutputCP`）が 65001 以外でも、ASCII は素通しのまま最初の非 ASCII バイトから strict に UTF-8 を検証し、妥当なマルチバイトなら UTF-8 として復号してコンソール CP に再符号化する。不正ならコンソール CP のまま素通しする（CP932 コンソールでは CP932 素通し）。65001（またはコンソール無しのパイプ）では従来どおりストリームを sniff し、CP932 なら UTF-8 に変換する。判定はストリームごとに固定で、64KB 判定できないままならその時点で確定する。`raw` は生バイト素通し。`auto` は先頭付近の `E3 81 82` のようなバイト列を UTF-8 の「あ」と判定することがあるため、CP932 と分かっているストリームでは `--encoding cp932` を推奨する
- `--console-encoding auto|utf8|cp932|raw`（既定 `auto`）: **psexec_rs 自身**が端末へ書くメッセージ・枠の符号化。`auto` は stderr がコンソールなら `GetConsoleOutputCP`（65001→utf8 / 932→cp932 / その他→raw）、リダイレクトなら utf8。`--encoding raw` のときは二重変換を避けるため無視して素通しになる
- `--hyperlink auto|always|never`（既定 `auto`）: stderr に描くエラー枠の中の http(s) URL を OSC 8 のハイパーリンクにする。優先順位は 明示フラグ > `NO_HYPERLINK`（非空）> `FORCE_HYPERLINK`（非空かつ `0` 以外）> TTY と端末能力（`WT_SESSION` / `KITTY_WINDOW_ID` / `VTE_VERSION>=5000` / 既知の `TERM_PROGRAM`）。conhost は非対応扱い

### 環境変数と入出力リダイレクト

- `-env VAR=VALUE`（複数指定可）: 子プロセスの環境変数を上書きする。キーは大文字小文字を区別せず既存の値を置換し、無ければ追加する。ローカル実行・リモート実行のどちらでも効き、MCP の `env` 引数もこの経路を使う
- `-stdin file` / `-stdout file` / `-stderr file`: クライアント側のローカルファイルと子の標準入出力を接続する。`-stdout` / `-stderr` は子の生バイトをそのまま書く（`--encoding` によるコンソール向け変換の対象外）。リモートの `-d` と併用した場合は無視され、stderr に警告を出す。複数ホスト実行では使用できず `-2` になる

### 例

```bat
:: 単発実行
psexec_rs \\srv01 cmd /c whoami

:: SYSTEM で実行
psexec_rs \\srv01 -s cmd /c whoami

:: 資格情報をファイルから読む（読み後に削除）
psexec_rs \\srv01 -u DOMAIN\svcadmin -p@d pass.txt ipconfig /all

:: 作業ディレクトリを指定して対話シェル
psexec_rs \\srv01 -w C:\Temp cmd

:: ローカルの exe を配布して実行
psexec_rs \\srv01 -c -f .\tool.exe

:: ホストは末尾でもよい（PsExec 互換）
psexec_rs -t 30 -h cmd /c hostname \\srv01

:: 待たずに起動（サービスは子の終了まで残る）
psexec_rs \\srv01 -d -s notepad.exe

:: コンソールユーザーのデスクトップで GUI を起動
psexec_rs \\srv01 -d -i winver.exe

:: 60 秒で打ち切る
psexec_rs \\srv01 -t 60 cmd /c ping -n 100 127.0.0.1

:: 管理者の昇格トークンで実行（UAC のリンク先トークン）
psexec_rs \\srv01 -u DOMAIN\admin -p pass -h cmd /c whoami /groups

:: 制限トークン（低整合性）で実行
psexec_rs \\srv01 -l cmd /c whoami /priv

:: サービス名を固定する
psexec_rs \\srv01 -r mysvc cmd /c whoami

:: 子出力を生バイトのまま流す
psexec_rs \\srv01 --encoding raw cmd /c type file.txt

:: ローカル出力を CP932 に固定（子出力の復号とは別）
psexec_rs \\srv01 --console-encoding cp932 cmd /c dir

:: MCP のスクリプトを CLI から 1 回だけ実行
psexec_rs mcp --eval script.js
```

### 終了コード

子プロセスの終了コードをそのまま返します。ツール自身のエラーは負値です。`-d` は起動を確認できた時点で `0` を返します（ローカル実行では子プロセスを起動した時点で `0` を返します）。

| 値 | 意味 |
|---|---|
| -1 | 内部エラー |
| -2 | 引数エラー |
| -3 | ローカルでの起動失敗 |
| -4 | ADMIN$ へのコピー失敗 |
| -5 | 接続タイムアウト |
| -6 | サービスの登録・起動失敗（`StartServiceW` 失敗を含む） |
| -7 | サービスと通信不能 |
| -8 | アプリのコピー失敗 |
| -9 | リモートでの起動失敗 |
| -10 | タイムアウト超過（`-t`） |
| -11 | Ctrl-C による中断 |
| -12 | 認証失敗（資格情報が違う / サービスログオン失敗） |
| -13 | 非昇格（接続前に検出。管理者として実行してください） |
| -14 | MCP 側の `timeout_sec` による打ち切り（`-10` とは別。部分出力あり） |

`StartServiceW` 失敗時は `[!] <host>: StartServiceW: <msg> (service=<name> exe=<remote path>)` を error レベルで出します。1053 では exe の有無に応じたヒントを error レベルでもう 1 行出します（詳細は [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md)）。

## MCP サーバ

`psexec_rs mcp` で MCP サーバとして起動します。ツールは `psexec_run`（リモート実行）、`psexec_list_hosts`（`\\*` の列挙）、`execute`（Code Mode: 単一の JavaScript から `psexec.run` / `psexec.limits` / `psexec.runAll` / `psexec.hosts` を同期呼び出し）の 3 つです。パスワードは argv に載せず、Credential Manager に登録して `--profile` で渡すのが安全です。**MCP クライアントは管理者として起動してください**（非昇格では `psexec_run` / `execute` は子を起動せず `isError` を返します）。

**Code Mode はサンドボックスではありません。** JS からファイルシステムやネットワークには触れませんが、`psexec.run` は `--allow-host` に一致する任意のホストで SMB 経由のリモート実行を行います。安全性の境界は許可リストだけです。

```powershell
psexec_rs cred set srv01           # パスワードを登録（プロンプト入力）
psexec_rs mcp --allow-host "srv*"  # サーバ起動（stdio で JSON-RPC）
```

- `--allow-host <glob>` は任意。**未指定なら全ホストを許可**します。`*` / `?` が使え、大文字小文字は区別しません。複数回指定できます（いずれかに一致すれば許可）。許可外のホストは実行せず `isError` を返します
- `mcp --eval <file>` / `mcp --eval -` は MCP クライアント無しでスクリプトを 1 回だけ実行し、`execute` と同じ形の JSON を stdout に出力します（**常に UTF-8**。`--console-encoding` の対象外）。終了コードは成功 `0` / タイムアウト `-14` / 引数・`too_large` `-2` / その他の JS エラー `-1` です
- `psexec.runAll` は stderr が TTY で 2 台以上のとき進捗バーを出します（表示は ASCII 固定）。`--no-progress`、`NO_PROGRESS`（非空）、`TERM=dumb` で抑止でき、パイプ・リダイレクトでは出力されません

`execute` の例（最後の式が `return` に入り、実行結果は `results` にも溜まる）:

```js
const r = psexec.run({ host: "127.0.0.1", command: "cmd", args: ["/c", "hostname"] });
({ ok: r.ok, exit: r.exitCode, out: r.stdout });
```

ドメイン全体に流す場合は `psexec.hosts()` で列挙し、その `hosts` を `psexec.runAll(h.hosts, {...})` に渡します（DC が必要。列挙は許可リストで絞られないため、絞り込みは `runAll` 側の責務です）。`runAll` の `parallel` は 1〜16（既定 1）です。

JS の既定上限は 1 区間 30 秒（ホスト呼び出しのたびにリセット）・全体 6 分・メモリ 64 MiB・ログ 1000 件・戻り値 1 MiB・応答 4 MiB で、`--mcp-*`（`--mcp-js-time-limit` / `--mcp-time-limit` / `--mcp-max-response` など）と `execute.timeout_sec`（全体予算）で変更できます。クライアント設定、API、`code` の閉集合、終了コードは [docs/MCP.md](docs/MCP.md) を参照してください。

### 診断表示・ログ（stderr / ログファイル）

`psexec_rs mcp` は `execute` の構文エラー・実行時例外を stderr に枠付きで出せます（既定 `auto` は stderr が TTY のときだけ描画）。応答 JSON を書いてから描画し、stdout は JSON-RPC 専用のままです。枠描画は `mcp` の機能です。`--console-encoding` とログは CLI と `mcp` の両方で、`--hyperlink` は `mcp`（`execute` / `--eval`）のエラー枠で使えます。

| フラグ | 既定 | 意味 |
|---|---|---|
| `--render-errors=auto\|always\|never` | `auto` | stderr への枠描画（`auto` は TTY のときだけ。`mcp`） |
| `--color=auto\|always\|never` | `auto` | 色（`NO_COLOR`（非空）> `CLICOLOR_FORCE` / `FORCE_COLOR`（非空かつ `0` 以外）> `CLICOLOR=0` > TTY。`auto` は環境変数を尊重し、`always` / `never` / `--no-color` だけが上書き。`mcp`） |
| `--hyperlink auto\|always\|never` | `auto` | stderr のエラー枠の http(s) URL を OSC 8 のリンクにする（`mcp`） |
| `--console-encoding auto\|utf8\|cp932\|raw` | `auto` | psexec_rs 自身のローカル出力の符号化（子出力の `--encoding` とは別物。CLI / `mcp`） |
| `--log-level=error\|warn\|info\|debug\|trace` | `warn` | ログの詳細度（`--debug` は `debug` の別名、`PSEXEC_RS_TRACE=1` は `trace`） |
| `--log-file <path>` | 未指定（stderr） | ログをファイルへ（実行ごとに切り詰め。`--log-append` で追記、`--log-max-bytes` 既定 8 MiB） |
| `--no-color` | | `--color=never` の別名（`mcp`） |
| `--ascii` | 無効 | 罫線を ASCII にする（既定は Unicode。`mcp`） |
| `--width N` | stderr の端末幅（無ければ 120、最小 40） | 枠の最大表示幅（`mcp`） |
| `--context-lines N` | `1` | エラー行の前後 N 行を文脈に出す（`0` でもキャレット行は出す。`mcp`） |
| `--no-progress` | 無効 | `psexec.runAll` の進捗バーを出さない（`mcp`） |

エラー JSON には ASCII ガターの `codeFrame` が入り、`execute` に `ansi: true` を付けたときだけ `codeFrameAnsi`（ANSI 付き）も入ります。

`mcp` と `cred` は予約語です。同名のローカルプログラムを実行する場合は `.\mcp` のようにパスで指定してください。

## 動作要件

**クライアント**

- Windows 10 / 11 (x64)
- 管理者権限で実行（ADMIN$ 書き込みと SCM 接続のため）
- Rust 1.93.1（`rust-toolchain.toml` で固定。ビルドする場合）

**対象**

- Windows Server 2016 以降、または Windows 10 / 11 (x64)
- ADMIN$ 共有に到達できること
- ドメイン管理者、または対象のローカル管理者権限
- リモートレジストリサービスが動作していること

x64 のみです。x86 の対象機には配布できません。

## ビルド

```bat
cargo build --release
:: 出力: target\release\psexec_rs.exe
```

- 既定ビルドは MCP / Code Mode を含みます。MCP を含めない CLI 専用バイナリは `cargo build --release --no-default-features` で作れます（`rquickjs` と QuickJS の C ビルドを外すため `cl.exe` も不要。`mcp` 実行時は `-2` と案内を表示）
- Visual Studio Build Tools の「C++ によるデスクトップ開発」（`cl.exe`）が必要です（既定ビルド。Code Mode の QuickJS を C からビルドするため）
- 初回ビルドのみ crates.io への接続が必要です

バイナリは未署名のため、初回実行時に SmartScreen の警告が出ます。GitHub Releases で `psexec_rs.exe` と `SHA256SUMS.txt` を公開しています。ハッシュを確認してから実行してください（自分でビルドする場合は `cargo build --release`）。

## 仕組み

1. `\\host\ADMIN$` に自分自身（`-c` 時は対象ファイルも）をコピー
2. 対象の SCM にサービスを一時登録して起動（起動直後に削除をマークし、停止時に自動で消える）
3. サービスが 4 本の名前付きパイプ（制御 1 + stdin / stdout / stderr）を作成
4. クライアントが接続し、実行設定を送信。サービスは接続元トークンの SID を検証する
5. サービスが kill-on-close のジョブに子プロセスを割り当てて `CreateProcessW` で起動し、stdio を中継
6. 終了コードを返し、子プロセスツリーを停止してサービスを終了
7. サービスはデタッチしたヘルパーで自分自身と転送ファイルを削除する

詳しい設計は [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) を参照してください。

## モジュール構成

```
src/
├── main.rs        エントリポイントとモード判定
├── lib.rs         ライブラリ公開とモジュール宣言
├── cli.rs         引数パーサ（モジュール宣言・型）
├── cli/           引数パーサの分割（parse.rs / options.rs / help.rs / tests.rs）
├── settings.rs    実行設定
├── error.rs       エラー型と終了コード
├── consts.rs      定数
├── proto.rs       メッセージ定義と難読化
├── encoding.rs    子出力の復号（auto 判定）
├── terminal.rs    ローカル出力の符号化・VT・ハイパーリンク
├── log.rs         ログ（--log-level / --log-file）
├── diag.rs        MCP エラー枠の描画
├── progress.rs    runAll の進捗バー
├── win.rs         Win32 ヘルパ
├── share.rs       ADMIN$ への配置と UNC 変換
├── scm.rs         サービスの登録・起動・削除・孤児掃除
├── pipes.rs       名前付きパイプ
├── client.rs      クライアント側の実行手順（モジュール宣言・共有ユーティリティ）
├── client/        実行手順の分割（run.rs / run_host.rs / relay.rs / sweep.rs / enumerate.rs）
├── cred.rs        Credential Manager の set / del / list
├── codemode.rs    Code Mode の共有型（Deadline / JsError）
├── mcp.rs         MCP サーバ（JSON-RPC over stdio）と --eval
├── jsengine.rs    Code Mode の JS エンジン（QuickJS）
└── agent/         サービス側
    ├── mod.rs     ディスパッチャと本体
    ├── spawn.rs   プロセス生成・stdio 中継・自己削除
    ├── token.rs   接続元検証とトークン
    ├── job.rs     ジョブオブジェクト
    ├── session.rs セッション
    └── pending.rs PendingFileRenameOperations の掃除
```

Win32 呼び出しは `win.rs` / `share.rs` / `scm.rs` / `pipes.rs` / `client.rs` / `agent/*` に閉じ込めています。

## セキュリティ上の注意

- **未署名バイナリ**です。配布前にコード署名を推奨します
- `-p` はプロセス一覧から見えます。`-p@` / `-p@d` か、`-p` 省略時のプロンプト入力を推奨します
- 資格情報は `CreateServiceW` の `lpPassword` で渡すため、`sc qc` にパスワードは出ません
- パスワードは `Zeroizing<String>` で保持し、`lpPassword` 用のワイドバッファも使用後にゼロ化します
- パイプの DACL は SYSTEM と Administrators に限定し、接続後に SID を検証します
- サービスは起動ごとに使い捨ての認証鍵を保護ディレクトリへ書き、nonce ハンドシェイクで制御パイプと出力ストリームを認証します。偽のパイプサーバは設定を受け取れず、偽の出力や終了コードも返せません
- サービスは既定で `LocalSystem` として動作します。**対象機に SYSTEM のシェルが一時的に開く**ことを前提にしてください
- `-i` 指定時もサービスは `LocalSystem` で動き、子だけがコンソールユーザーのトークンになります
- 正常終了・異常終了・Ctrl-C・クライアント強制終了のいずれでも、サービスとリモート exe を削除します

### メッセージの難読化について

メッセージ本文は 4 バイト単位の XOR で難読化しています。**暗号化ではありません。** XOR の鍵は各メッセージの先頭に平文で付いており、鍵を知れば誰でも復号できます。目的は平文文字列のマッチを避けることだけで、**秘匿性はありません**。

## トラブルシューティング

よくある症状と対処は [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) にまとめています。代表例:

- AutoRun（Clink 等）が出力を汚す場合は `cmd /d /c ...` を使う
- Store アプリ版の `notepad` / `calc` は `-i` でも起動しない
- `-i` はコンソールユーザーのトークンで動く。`-u` のユーザーでは動かない
- `-c` の既定は「リモートに同名があれば再利用」。更新するなら `-v` か `-f`
- 日本語の出力が化ける場合は、コンソールのコードページと `--encoding` / `--console-encoding` の関係を確認する

## 既知の制限

- WMI / Task Scheduler / DCOM の実行方式は未対応
- Pass-the-Hash は未対応
- x86 の対象機は未対応
- 次のオプションは解析のみで未実装です（`--help` では `(未実装)` と表示）: `-ntlm` / `-k` / `-kerberos` / `-killhung` / `-rpath` / `-sdname`。実行時は stderr に `[!] <flag>: 未実装（無視されます）` を出して続行します
- `\\*`（全ホスト列挙）はドメイン参加環境でのみ使えます（ワークグループでは `-2`）。列挙は Computer Browser ではなく DC の SAM（`NetQueryDisplayInformation`）を引きます。無効アカウントは除外しますが、削除済みで残ったコンピュータアカウントは含まれ得るため `-n` の指定を推奨します（台数表示時に警告を出します）
- `-x` は `-s` が必須です（無ければ `-2`）。`-i` を併用しない場合はセッション 0 の Winlogon デスクトップに出るため画面には表示されません（警告を出します）
- `-x` + `-i` は対象セッションの SYSTEM トークンで動きます（コンソールユーザーではありません）
- `-s` + `-i` は対象セッションの SYSTEM トークンで、Default デスクトップに出ます。`-i` 単体はコンソールユーザーのトークンです
- `-a` は 1始まりで、範囲（`1-3`）とカンマ併用（`1,3-4`）が使えます。0 は無効（`-2`）。このマシンの CPU 数を超える指定は警告して続行します
- `-d` の子の出力は破棄されます（受け取る先がありません）。リモートの `-d` では `-stdin` / `-stdout` / `-stderr` は警告のうえ無視されます（ローカル実行では利用できます）
- 次回実行時の sweep は、`known.txt` に載る孤児 exe（同名サービスなし・リモート作成時刻が 60 秒以上前＝転送から 60 秒超）も削除します。並列実行中の転送を巻き込まないよう 60 秒以内のファイルは残します
- `-d` の子が終了しない限り、サービスと exe は残ります
- 既定（`-i` なし）は子を `CREATE_NO_WINDOW`（非表示のコンソール）で起動します。窓は出ませんが `title` / `mode` / `chcp` などコンソール API は動きます。窓を出すのは `-i` を付けたときだけ（`CREATE_NEW_CONSOLE` + `SW_SHOWNORMAL`）で、`-x` は `-i` 併用時のみ表示します
- `-i` はログオン中のセッションが必要です
- Store アプリ版の `notepad` / `calc` などは `-i` でも起動しません（AppModel 経由の起動は未対応）。`explorer.exe "shell:AppsFolder\<AUMID>"` での回避策は [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) を参照
- `-n` は TCP 接続・パイプ接続・名前解決（DNS）に効きます。SMB の認証・交渉（`WNetAddConnection2W`）は中断できないため、TCP 445 が応答しないホストでは OS 既定の待ち（到達不能ホストで約 50 秒）で `-4` になります
- 実機での自動統合テストは `scripts/test_e2e.ps1` にあります。push/PR の `build` ワークフローは `cargo fmt --check` / `cargo build --release` / `cargo test --release` / `tests/mcp.ps1 -NoExec` / `tests/diag.ps1` / `tests/log.ps1` / `--no-default-features` の clippy・build・test / `cargo audit` を実行し、`nightly` ワークフロー（毎日 03:00 JST と手動）は `scripts/test_e2e.ps1` / `tests/sweep.ps1` / `tests/mcp.ps1`（`-NoExec` なし）/ `tests/diag.ps1` / `tests/log.ps1` / `scripts/verify_clean.ps1` を実行します

## ロードマップ

- [x] M0 リポジトリ整備（不要モジュール削除、配線、依存整理、ドキュメント）
- [x] M1 サービスモード（ディスパッチャ、制御ハンドラ）
- [x] M2 パイプ疎通とプロトコル
- [x] M3 プロセス起動・stdio 中継・終了コード・後始末
- [x] M4 認証と主要フラグ（`-p@`、プロンプト、`-d` の切り離し、孤児掃除）
- [x] M5 対話セッション（`-i`）、ファイル転送
- [x] M6 複数ホストと残フラグ、仕上げ
- [x] 1.0.0 公開（2026-12-17）
- [x] 1.1.0 向けの実装（`--console-encoding` / `--hyperlink` / `mcp --eval` / 進捗バー / 末尾ホスト / 子出力符号化修正）
- [x] 1.1.0 リリース（2026-12-18）
- [x] 1.1.1 リリース（2026-12-22）
- [x] 1.1.2 リリース（2026-12-23）
- [x] 1.1.3 リリース（2026-12-23）
- [x] 1.1.4 リリース（2026-12-23）
- [x] 1.1.5 リリース（2026-12-23）

## テスト

```bat
cargo build --release   :: 警告ゼロで通ること
cargo test --release
```

```powershell
# サービス・exe・パイプの残留チェック（対象は C:\Windows\psexec_rs_*.exe に限定）
powershell -File scripts\verify_clean.ps1

# 実機 E2E
powershell -File scripts\test_e2e.ps1

# MCP プロトコル（-NoExec は SMB 非依存。付けない場合は管理者権限で psexec_run も検証）
powershell -File tests\mcp.ps1 -NoExec

# sweep（孤児掃除）の候補絞り込み・known.txt・孤児 exe の回収（管理者権限）
powershell -File tests\sweep.ps1

# MCP 診断表示・--eval・子出力の符号化（--encoding auto / raw など）
powershell -File tests\diag.ps1

# ログレベル・ログファイル・追記上限・秘匿・Guard 再試行・StartServiceW の -6/ヒント（管理者権限）
powershell -File tests\log.ps1
```

`test_e2e.ps1` は `-s` で `NT AUTHORITY\SYSTEM`、`-t` の強制終了、`-d` の継続、`-c` の後始末、`-i` の起動、非 exe の起動失敗、`-w` にファイルを渡したときの失敗、残留ゼロを確認します。CI の `build` は `build` / `test` / `tests/mcp.ps1 -NoExec` / `tests/diag.ps1` / `tests/log.ps1` / `--no-default-features` を、`nightly` は上記を含むフル統合テストを実行します。

1 ステップ = 1 コミット。`cargo build --release` が警告を出したら次に進みません。

## ライセンス

MIT または Apache-2.0 のデュアルライセンスです。どちらかを選んで利用できます。

- [LICENSE-MIT](LICENSE-MIT)
- [LICENSE-APACHE](LICENSE-APACHE)

帰属表示は [NOTICE](NOTICE) にあります。派生作品を配布する場合は NOTICE の内容を引き継いでください。著作権表示は各ライセンスファイルに記載しています。

PsExec は Microsoft Corporation の商標です。本プロジェクトは Microsoft と提携していません。

新規に追加するソースファイルには `// SPDX-License-Identifier: MIT OR Apache-2.0` を入れてください。

CLI の構文と終了コードの慣習は、Sysinternals PsExec と PowerAdmin PAExec に倣っています。実装は独立したものです。

### PsExec との主な違い

- **子出力の符号化をストリームごとに解決する。** `--encoding`（既定 `auto`）は子の stdout / stderr を別々に処理する。`auto` はコンソール出力 CP（`GetConsoleOutputCP`）が 65001 以外でも ASCII を素通ししつつ最初の非 ASCII から strict UTF-8 検証を行い、妥当な UTF-8 ならコンソール CP に再符号化、不正ならその CP のまま素通しする（CP932 コンソールでは CP932 素通し）。65001（またはコンソール無しのパイプ）のときは UTF-8 を sniff して CP932 なら UTF-8 に変換する。`raw` は生バイト素通し。`--console-encoding` は psexec_rs 自身のローカル出力の符号化で、子出力の復号とは別物
- **ローカル出力の符号化とハイパーリンクを分けて制御できる。** `--console-encoding` は psexec_rs 自身のメッセージ・枠の符号化、`--hyperlink` は stderr のエラー枠にある http(s) URL の OSC 8 リンク。未知の `-` / `--` オプションはアプリ名に食われず `unknown option: ...` で `-2` になり、`-nobanner` は受理して無視する
- `-c` はコピー後にサイズと SHA-256 を照合し、不一致なら実行せず `-8` で止める
- 非昇格を接続前に検出して `-13` で止める（`-4` まで進んで原因が分からない事態を避ける）
- `--parallel N` で複数ホストを並列実行できる（出力はホスト単位でまとめて出る）
- `--dry-run` で接続せず実行計画を確認できる
- `-h` / `-elevated` は得られたトークンのリンク先（UAC の昇格トークン）で起動する。既に昇格済みなら何もしない。ローカルの自己昇格（UAC プロンプト）はしない
- `-l` は制限トークン（`DISABLE_MAX_PRIVILEGE`）に Low 整合性を付けて起動する。`-i` 未指定でもコンソールセッションがあればそこへ寄せ、セッションユーザーのフィルタ済みトークンを使うため Administrators が deny-only になる。コンソールセッションが無ければセッション 0 で特権削減と Low 整合性まで（警告 1 行）
- `-background` は背景モードを試みる。CPU は IDLE、メモリは Low、I/O は Very Low（Windows が他プロセスへの `PROCESS_MODE_BACKGROUND_BEGIN` を許さないため、CPU は IDLE で代替）
- MCP サーバ（`psexec_rs mcp`）と CLI 評価器（`psexec_rs mcp --eval`）を同梱する

[English README](README.en.md)
