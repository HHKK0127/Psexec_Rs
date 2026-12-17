# Changelog

このプロジェクトの主な変更点を記録する。書式は [Keep a Changelog](https://keepachangelog.com/ja/1.1.0/) に倣う。

## [1.0.0] - 2026-12-17

初の安定版。`0.4.0`〜`0.4.12` の内容をまとめて取り込んだ。機能追加は `0.3.4` で打ち止めて
おり、ここまでの変更は MCP（Code Mode）・診断表示・ログ・後始末の強化が中心。

### 追加

- **MCP Code Mode**（`0.4.0`）: 単一の `execute` ツール。スクリプトから見えるのは
  `psexec.run` / `psexec.runAll` / `psexec.hosts` / `psexec.limits` と `console.*` だけ（同期のみ）。
  時間・メモリ・スタック・ログ・戻り値・スクリプトサイズに実行制限を設け、例外を `code`
  （`syntax` / `error` / `throw` / `timeout` / `oom` / `stack` / `too_large`）で構造化する
- **MCP `opts.encoding`**（`0.4.2`）: `"auto"`（既定）/ `"utf8"` / `"cp932"` / `"raw"`。
  `raw` は `stdoutBase64` / `stderrBase64` に生バイトを返す
- **MCP stderr 診断描画**（`0.4.6`）: `--render-errors=auto|always|never`、`--color` / `--no-color`、
  `--ascii`、`--width`、`--context-lines`。エラー JSON に `codeFrame`
  （`execute` の `ansi: true` では `codeFrameAnsi`）
- **ログ**（`0.4.9`）: `--log-level=error|warn|info|debug|trace`（既定 `warn`）と `--debug`、
  `--log-file` / `--log-append` / `--log-max-bytes`（既定 8 MiB）
- **実行環境**（`0.4.5`）: 既定実行の子に呼び出し元の環境ブロックを渡す（プロファイル未ロード時は
  `LoadUserProfileW`）。`winget` などのユーザー別ツールが動く。`scripts/win/winget.ps1` を追加
- **sweep の高速化と安全化**（`0.4.3` / `0.4.4` / `0.4.11`）: 候補を既定プレフィックス・
  `known.txt`・`-r` 指定名に限定し、孤児 exe も回収する。`sweep_ms` を約 2.1〜2.5 秒から
  14〜21ms に短縮

### 変更

- **JSON の面を camelCase に統一**（`0.4.0` / `0.4.1`）: `exitCode` / `timeoutClamped` /
  `timeoutEffectiveMs` / `logsTruncated` / `logsDropped` / `resultTruncated` / `sourceLine` /
  `enumError`
- **締切と時間予算**（`0.4.0` / `0.4.1` / `0.4.10`）: `--mcp-js-time-limit`（既定 30 秒）と
  `--mcp-time-limit`（既定 360 秒）を分離し、`timeout_sec` は残り時間へクランプする。
  setup 完了後に測り直し、残り 1 秒未満は子を起動せず `{code:"timeout",reason:"deadline"}` を返す。
  結果に `setupMs` を追加
- **`-l` の `TokenElevationType` 対応**（`0.4.0`）: `Full` はリンクトークンへ差し替え、
  `Limited` / `Default` はそのまま使う
- **子プロセスのコンソール**（`0.4.11`）: 既定は `CREATE_NO_WINDOW`（非表示）。窓を出すのは
  `-i` を付けたときだけ
- **色の優先順位**（`0.4.7` / `0.4.8`）: 明示フラグ > `NO_COLOR`（非空）> `CLICOLOR_FORCE` /
  `FORCE_COLOR` > `CLICOLOR=0` > TTY。`--color=auto` は既定と同じ経路
- **ホスト名の匿名化方針**（`0.4.0`）: 検証に使った `K[0-9]{5}` は資産タグとして残し、DC・
  ユーザー・ドメイン・氏名・IP は匿名化する

### 修正

- `--mcp-max-response`（既定 4 MiB）を追加し、超過分は `stdout` / `stderr` をマーカーに置換して
  `stdoutTruncated` / `stderrTruncated` を立てる（`0.4.1` / `0.4.2`）。`raw` の切り詰めは
  base64 が復号できるよう 4 の倍数境界に整列する（`0.4.3`）
- `NO_COLOR=""` を未設定扱いにし、`FORCE_COLOR` を追加（`0.4.7`）
- Guard の exe 削除失敗を 3 回再試行し、全滅時のみ警告を出す（`0.4.11`）
- `StartServiceW` を含む SCM の登録・起動失敗を `-6` に統一し、1053 では AV 隔離／依存 DLL
  不在のヒントを出す。Win32 エラー経路の終了コードを分類する（`0.4.11`）
- `--log-append` + `--log-max-bytes` の予算を open 時点で固定し、`[log truncated]` は最大 1 回
  だけ書く（`0.4.11`）

### ドキュメント

- `docs/TEST_ENV.md` にテスト専用の環境変数（`PSEXEC_RS_TEST_START_FAIL` /
  `PSEXEC_RS_TEST_AV_REMOVE_EXE` / `PSEXEC_RS_TEST_GUARD_DELETE_FAIL`）を明記（`0.4.12`）
- `docs/TROUBLESHOOTING.md` の `-l` 節に、Low 整合性では ICMP の raw ソケットが使えないことを
  追記（`0.4.12`）
- `docs/MCP.md` / `README.md` の `--color` 説明を更新（`0.4.8`）

## [0.3.5] - 2026-12-13

読み取り専用コードレビューの所見を反映した安定化の版。機能追加はなし。

### 変更

- MCP の子出力を上限付きで読むようにした（`read_to_end` をやめ、4MB まで保持して以降は読み捨て。注記は切った時点で 1 回）。MCP の本文上限を 256KB から 4MB に変更
- **`-s -l` はセッション 0 のまま**に戻した（適応方式は `-s` 未指定に限る。`-s` は SYSTEM を意味し、制限 SYSTEM はサービス用ウィンドウステーションの DACL で明示許可されているため寄せる必要がない）
- 一時パスワードファイルを 作成（空）→ DACL 適用 → 書き込み の順にし、削除前にゼロで上書きする

### 修正

- `verify_admin` のエラー経路で複製トークンを閉じる（ハンドルリーク）
- `read_msg` に 1MB の上限（超過は続きを読まずに確定し、`PSEXEC_RS_TRACE` に 1 行）
- Ctrl ハンドラを `run()` で 1 回だけ登録（ホスト毎の重複登録を削除）
- `truncate` の注記を `[truncated]` に（実長と一致しないバイト数を廃止）

### その他

- `Caller::set_session`（未使用）と陳腐化した `TODO(M4)` を削除
- `docs/ARCHITECTURE.md` に `--parallel` の注意（`t_in` が共有 stdin を複数スレッドで読む）を追記
- `docs/HISTORY.md` にバンドルの消失（`/tmp` 置き）と `~/backups/` 運用を追記

## [0.3.4] - 2026-12-13

### 追加

- 子が `0xC0000142`（`STATUS_DLL_INIT_FAILED`）で落ちたとき、`-i` 併用のヒントを stderr に出す

### 変更

- `-l` 単独は、コンソールセッションがあればそこへ寄せる（`-i` と同じ経路）。セッションユーザーのフィルタ済みトークンを使うため Administrators が deny-only になる。コンソールセッションが無ければセッション 0 で `DISABLE_MAX_PRIVILEGE` のみ（警告 1 行）

## [0.3.3] - 2026-12-13

### 追加

- `-background` にメモリ優先度 Low（`SetProcessInformation(ProcessMemoryPriority)`）と I/O 優先度 Very Low（`NtSetInformationProcess` の `ProcessIoPriority`、ntdll 直呼び、失敗は無視）を追加。CPU は IDLE。`-low` との差はメモリと I/O だけ

### 変更

- サービス起動時に `SeIncreaseBasePriorityPrivilege` を有効化する（`-high` 以上の優先度設定のため。付与されていなければ無視して続行）
- `-l` は `DISABLE_MAX_PRIVILEGE` + Low 整合性のまま。Administrators の deny-only は非対話の呼び出し元（ネットワークログオン）トークンで子が `0xC0000142` になるため見送り（`docs/TROUBLESHOOTING.md`）

### 修正

- 検証記録の訂正: `-high` / `-realtime` / `-abovenormal` は子プロセスに正しく設定される。v0.3.2 の「子が Normal のまま」は `cmd` の孫 powershell を測った計測ミスだった（回帰ではない）

## [0.3.2] - 2026-12-13

### 追加

- `-i` の既定をコンソールセッション（`WTSGetActiveConsoleSessionId`）に変更。RDP 接続中でもコンソールへ出す。コンソールセッションが無ければ `-9`（`-i <n>` で指定）
- `-r <name>`（サービス名の指定）。空・256 文字超・`\` / `/` を含む指定は `-2`、既存と同名なら上書きせず `-6`
- `-h` / `-elevated`（リンクされた昇格トークンで起動）。既に昇格済みなら何もしない。`-s` 併用は警告 1 行。ローカルの自己昇格はしない
- `-l`（制限トークン `DISABLE_MAX_PRIVILEGE` + Low 整合性）。`-s -l` は制限 SYSTEM、`-i -l` はセッションユーザーを制限、`-h -l` は `-l` を優先（警告 1 行）
- `-background`（背景モード）。優先度指定との併用は `-2`
- `-accepteula`（解析して無視。2 回指定も可）
- MCP の `psexec_run` に `service_name` / `elevated` / `limited` / `background` を追加

### 修正

- `sweep_orphans` をサービス名の前方一致から `lpBinaryPathName` の判定に変更し、`SERVICE_WIN32` を列挙する。切り離しは `-detach` をパスで判定する。`SC_MANAGER_ENUMERATE_SERVICE` が無く従来の掃除が `ERROR_ACCESS_DENIED` で無効だったのを修正
- `-r` でサービス名を固定してもリモート exe 名は `psexec_rs_<hex>.exe` のままにし、`sweep_orphans` のパス判定を保つ
- `-l` の Low 整合性ラベルのバッファが 4 バイト不足していたのを修正

### 変更

- `-h` を help から外し、昇格（`-elevated`）の別名にした。help は `-?` / `/?` / `--help`
- `-r` を優先度（realtime）の別名からサービス名に転用（`-realtime` は残る）
- `-background` は `PROCESS_MODE_BACKGROUND_BEGIN` を試し、Windows が他プロセスへの設定を許さない（`ERROR_INVALID_PARAMETER`）場合は IDLE 優先度で代替する

## [0.3.1] - 2026-12-13

### 修正

- ローカル実行（コンピュータ名の指定なし）で `--dry-run` が計画を出さず、実際に実行されていたのを修正
- `--parallel` の取り込みバッファにストリームあたり 4MB の上限を設けた。超過分は読み捨てて末尾に `[... truncated N bytes]` を付す。上限は定数（`CAPTURE_LIMIT`）。`-d` は出力が無いため対象外

### 変更

- `-c` のローカル SHA-256 を全ホストで 1 回だけ計算して使い回す（`--parallel` での N 回計算を回避）。リモート側の照合はホストごとに実施する
- `-p@d` のパスワード解決は全ホストの前に 1 回だけ行うことを確認（変更なし。ファイルの読み取りと削除も 1 回）
- Ctrl-C の投入停止は `fetch_add` の前に `INTERRUPTED` を見ていることを確認（変更なし）

## [0.3.0] - 2026-12-13

### 追加

- `--encoding auto|utf8|cp932|raw`（`sjis` は `cp932` の別名、既定 `auto`）。子の stdout / stderr を**別々に**符号化判定し、UTF-8 はそのまま、CP932 は UTF-8 に変換して出す。判定はストリーム単位の状態機械で、先頭の UTF-8 BOM は剥がす。`GetOEMCP` は補助にだけ使う
- `--parallel N`（1〜16、既定 1）。複数ホストを並列実行。出力はホスト単位でバッファし、`=== host ===` を先頭に付けて完了順に一括で出す。終了コードはホスト順で最初の非 0
- `--dry-run`。接続・サービス作成・コピーをせず、ホスト一覧・サービス名・リモートパス・コマンドライン・有効フラグ・コピー元の SHA-256・encoding を表示。昇格チェックも飛ばす
- 非昇格を接続前に検出して `-13`（`EXIT_NOT_ELEVATED`）で終了。`cred` / `mcp` / `--dry-run` は対象外
- `-c` の完全性検査。コピー前にローカルのサイズと SHA-256、コピー後にリモートのサイズと SHA-256 を照合し、不一致ならリモートを削除して `-8`。再利用時はサイズのみ照合
- MCP の `psexec_run` に `encoding` / `dry_run` / `parallel` を追加

### 変更

- `docs/TROUBLESHOOTING.md` に Store アプリの起動方法（`explorer.exe "shell:AppsFolder\<AUMID>"`）を追記
- README に「PsExec との主な違い」を追加

## [0.2.3] - 2026-12-13

### 修正

- `-s` を `-i` と併用したとき `-s` が無視されていたのを修正。対象セッションの SYSTEM トークンで起動する（Default デスクトップ）

### 追加

- MCP の `psexec_run` に wall-clock 上限（`timeout_sec`）を追加。打ち切り時も部分出力を返す
- MCP が先頭の UTF-8 BOM を許容する（一部クライアント対策）

### 変更

- `\\*` が DC 不達（`ERROR_NO_SUCH_DOMAIN` 1355）のときのメッセージを「ドメインコントローラに到達できません（DC 不達）」に明確化
- `docs/TROUBLESHOOTING.md` に「`\\*` が `-2` になる」節を追加

### 既知の制限

- MCP の `host: "*"` 実行は DC 到達不能のため未実測（`docs/VERIFICATION.md`）

## [0.2.2] - 2026-12-13

片付けと検証の記録。機能の追加・変更はなし。

### 変更

- README の古い記述を更新（`-n` は検証済み、Releases は公開済み、`docs/removed/` の内容）
- `docs/ARCHITECTURE.md` から未実測の注記を削除
- `docs/MCP.md` に `--allow-host` の試用推奨を追記
- `docs/VERIFICATION.md` に `-x` + `-i` のデスクトップ判定を追加（Winlogon 側 / Default 側）
- GitHub Release にビルド済みバイナリと `SHA256SUMS.txt` を添付

## [0.2.1] - 2026-12-11

MCP の昇格前提を明示し、切断時の後始末と資格情報の扱いを強化。

### 追加

- MCP 起動時に昇格を判定。非昇格は stderr・`instructions`・`tools/call` で明示し、子を起動しない
- MCP クライアントの stdin が閉じたら実行中の子を停止（孤児を残さない）
- `host` に `*` かつ `timeout_sec` 未指定なら、返り値の先頭に警告行
- `tests/mcp.ps1` に非昇格時のエラーメッセージ検証を追加

### 変更

- 一時パスワードファイルを `%LOCALAPPDATA%\Temp` に作成し、所有者のみの ACL を付与。失敗時もサーバ側で削除
- `docs/MCP.md` に昇格手順・非昇格時の症状・切断と一時ファイルの挙動を追記

### 修正

- 未実装だった `-11`（Ctrl-C）を実装（従来は子の終了コードを返していた）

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
