# アーキテクチャ

`psexec_rs` は PsExec 互換のリモート実行ツール。クライアントが対象機に一時サービスを
登録し、サービスが子プロセスを起動して stdio を名前付きパイプで中継する。

## 全体フロー

1. `-n` 指定時は対象の TCP 445 を事前プローブし、到達不能を早期に落とす（`-5`）
2. 対象の `IPC$` / `ADMIN$` に `WNetAddConnection2W` で接続する（`-u` / `-p` はここだけに使う）
3. `\\host\ADMIN$\psexec_rs_*_*` の古い転送ファイル（mtime が 1 時間より前）と孤児サービスを sweep する（`connect` 後にスレッドで開始し、`copy` / `svc-create` と並行。join は `svc-start` の直前）。`known.txt` の行で同名サービスが無いものは、リモート `\\host\ADMIN$\<name>.exe` の作成時刻が 60 秒以上前（転送から 60 秒超。`CopyFileW` は元の mtime を引き継ぐため mtime ではなく作成時刻）なら exe を削除し、known 行も落とす（削除失敗・60 秒未満は両方残す）
4. 自分自身（`-c` 時は対象ファイルも）を `\\host\ADMIN$` に配置する
   （リモート名はローカル絶対パスの FNV-1a ハッシュから決めるので再実行で使い回せる）
5. 死んだ親 PID を持つ自ツールの残骸サービスを掃除する（候補は `psexec_rs_` プレフィックス・`known.txt`・`-r` 名のみ。候補以外は `QueryServiceConfigW` を呼ばない）
6. 対象の SCM に一時サービスを登録して起動し、起動後に削除マークを付ける
7. サービスは 4 本の名前付きパイプ（制御 1 + stdio 3）を作成し、接続元の SID を検証する
8. クライアントが接続して `SETTINGS` を送る（制御パイプのみ XOR で難読化）
9. サービスは `PendingFileRenameOperations` の無意味な自ツールエントリを掃除し、
   子プロセスを `CREATE_SUSPENDED` で起動 → アフィニティ・優先度を設定 → `ResumeThread`
10. 子の stdio を中継し、終了コードを返す。子ツリーは kill-on-close のジョブに割り当てる
11. サービスは自分自身と転送ファイルを後始末する

## モジュール責務

- `main.rs` — 引数解析、ローカル実行 / リモート実行 / サービス本体の振り分け
- `cli.rs` — 引数パーサ（`-a` の範囲展開、`\\*` と `@file` の優先、`-x` の `-s` 必須検証）
- `client.rs` — クライアント側の実行手順（プローブ、配置、SCM、パイプ、中継、後始末）。
  `\\*` は DC の SAM（`DsGetDcNameW` + `NetQueryDisplayInformation`）で列挙する
  （Computer Browser には依存しない）
- `scm.rs` — サービスの登録・起動・停止・削除・孤児掃除、親 PID 記録
- `share.rs` — ADMIN$ への配置と UNC 変換、バージョン比較、TCP 445 プローブ
- `pipes.rs` — 名前付きパイプの作成・接続・読み書き、DACL
- `settings.rs` — 設定のシリアライズ（アフィニティ・優先度・`-i`・`-env` などを伝える）
- `proto.rs` — メッセージ定義と XOR 難読化
- `codemode.rs` — Code Mode の共有型（`Deadline` / `JsError`。`mcp` feature 無効でもコンパイル）
- `agent/mod.rs` — サービス本体、後始末、再起動時削除の登録
- `agent/session.rs` — 設定の受信、トークン選択、子の起動と stdio 中継
- `agent/spawn.rs` — `CreateProcess(AsUser)W` ラッパ、アフィニティ・優先度、自己削除ヘルパー
- `agent/token.rs` — 接続元検証、特権有効化、セッション/トークン解決
- `agent/job.rs` — kill-on-close ジョブ
- `agent/pending.rs` — `PendingFileRenameOperations` の選択掃除

## プロトコル

- 4 本のパイプ: `-ctl`（制御）、`-in`、`-out`、`-err`
- 制御パイプはメッセージモード。1 メッセージ = `msg_id(2)` + 本文。
  本文は `process_id(4)` + `payload_len(4)` + `payload`。`SETTINGS` のみ本文全体に
  4 バイト単位の XOR をかける（暗号化ではなく平文回避）
- `ERROR_MORE_DATA` で継続読み取りする
- メッセージ ID:
  `SETTINGS=1` / `RESP_SEND_FILES=2` / `SENT_FILES=3` / `OK=4` / `START_APP=5` /
  `FAILED=6` / `EXIT_CODE=7` / `STOP=8` / `STARTED=9` / `WARNING=10`
- `FAILED` は `i32` の終了コード + メッセージを持ち、クライアントはコードをそのまま返す
- `WARNING` は非致命的な警告（アフィニティ・優先度の設定失敗など）。クライアントは
  stderr に出して続行する（終了コードは変えない）

## フラグの実装要点

- `-a` — 1 始まり。範囲 `1-3` とカンマ併用 `1,3-4` を受ける。`0` は `-2`。
  ローカルの CPU 数を超える指定は警告のみ（異種構成を許す）。子は `CREATE_SUSPENDED`
  で起動し、`SetProcessAffinityMask` を設定してから `ResumeThread`（全 CPU で走る窓を作らない）
- `-<priority>` — `SetPriorityClass`。アフィニティの直後・`ResumeThread` の前に設定する
- `-i` — 既定はコンソールセッション（`WTSGetActiveConsoleSessionId`、無ければ `-9`）。明示指定も可。そのセッションのユーザートークンで起動する。`-l` 単独もコンソールセッションがあればこの経路に入る
- `-x` — `-s` 必須。`winsta0\winlogon` に出す。`-i` 併用時は対象セッションの SYSTEM トークン
  （自トークンを複製し `TokenSessionId` を差し替え）で起動する
- `-h` / `-elevated` — 得られたトークンが未昇格なら `GetTokenInformation(TokenLinkedToken)` の
  リンク先（昇格）トークンで起動する。昇格済みなら何もしない。`-s` 併用は警告のみ。ローカルの
  自己昇格はしない
- `-l` — `CreateRestrictedToken(DISABLE_MAX_PRIVILEGE)` に Low 整合性を付ける。`-i` 未指定でも
  コンソールセッションがあればそこへ寄せ、セッションユーザーのフィルタ済みトークンを使うため
  Administrators が deny-only になる。コンソールセッションが無ければセッション 0 で
  `DISABLE_MAX_PRIVILEGE` のみ（警告 1 行）。`-h` 併用は `-l` を優先する
- `-background` — `PROCESS_MODE_BACKGROUND_BEGIN` は Windows が自プロセスにしか許さないため、
  他プロセスには CPU=IDLE・メモリ=Low・I/O=VeryLow で近づける
- `-n` — TCP 445 の事前プローブに使う。名前解決（DNS）と SMB の認証・交渉は対象外
- `-d` — `dont_wait` と `detach` を立て、切り離しサービス名 `psexec_rs_d_<hex>` にする。
  `sweep_orphans` は binPath に `-detach` を含むサービスを対象外にする
- `-r <name>` — サービス名を指定する（既定 `psexec_rs_<hex>`、`-d` は `psexec_rs_d_<hex>`）。
  空・256 文字超・`\` / `/` を含む指定は `-2`。既存と同名なら上書きせず `-6`。
  リモート exe 名は常に `psexec_rs_<hex>.exe` のままで、sweep のパス判定を保つ。
  作成成功後に名前を `\\host\<SystemDrive>$\ProgramData\psexec_rs\known.txt`（通常 `\\host\C$\ProgramData\psexec_rs\known.txt`、リモートの `%ProgramData%\psexec_rs\known.txt`）へ追記し、
  次回以降は `-r` なしでも候補になる。ファイル更新時刻から 24 時間を超えた行は使わない（UTC 比較）。
  外国名のサービスは `known.txt` に無ければ掃除しない（名前だけの判定は既定プレフィックス一致のみ）。
  sweep は同名サービスが無い known 行について `\\host\ADMIN$\<name>.exe` も調べ、作成時刻が 60 秒以上前なら削除して行を落とす
- `--parallel N` — ホストごとに独立スレッドで実行し、出力はホスト単位でバッファして完了順に
  出す（`Capture`、ストリームあたり 4MB で打ち切り）。終了コードはホスト順で最初の非 0。
  Ctrl-C は `INTERRUPTED` を見て各中継が自分の制御パイプへ STOP を送る。なお stdin の中継
  （`t_in`）はホストごとにスレッドを立てるため、並列時はコンソール入力を複数スレッドが
  奪い合う（`-i` への入力は非対応なので実害は限定的）
- `-c` / `-f` / `-v` — ローカルパスの安定ハッシュでリモート名を決める。既定は存在すれば再利用、
  `-f` は上書き、`-v` はローカルが新しいときだけコピー
- `\\*` — ドメイン参加時のみ。DC の SAM から無効アカウントを除いて列挙し、昇順・重複排除で
  直列実行する。`@file` より優先する
- パスワードの解決順は `--profile`（Credential Manager） > `-p` > `-p@` > `PSEXEC_RS_PASSWORD`
  > プロンプト。`--profile` は `-u` が必須。CredRead 失敗は `-12`

## セキュリティ境界

- パイプの DACL は SYSTEM と Administrators に限定する
- サービスは起動時に 32 バイトの認証鍵を `ProgramData\psexec_rs\auth-<suffix>.key`（SYSTEM と Administrators のみの保護 DACL）へ書き、クライアントは SMB で読む。ハンドシェイク後に削除する
- 制御パイプは `MSGID_HELLO`（nonce + client proof）と `MSGID_CHALLENGE`（server proof）で相互認証し、クライアントはサーバ証明を確認するまで `SETTINGS` を送らない
- FromService の stdout / stderr は子出力の前に 32 バイトの認証タグを付け、クライアントが検証してから中継する
- 接続後に接続元の SID を検証し、ストリーム接続が同一主体か確認する
- `verify_admin` やストリーム検証の失敗時は開いたパイプを切断して閉じる
- サービスアカウントのパスワードは `CreateServiceW` の `lpPassword` で渡す（`sc qc` に出ない）
- パスワードは `Zeroizing` で保持し、早期 return でもゼロ化する
- `-x` + `-i` は対象セッションの SYSTEM トークン（自トークンを複製し `TokenSessionId` を
  差し替え）で起動する。winlogon デスクトップはユーザートークンではアクセスできない
- 子プロセスは kill-on-close のジョブに割り当てる

## 後始末の 3 経路

- 正常終了: クライアントの `Guard` がサービスを停止・削除し、exe を削除する。exe 削除は失敗時に
  100 / 300 / 700ms で 3 回再試行し、全滅時のみ warn を出す（既に無い場合は warn なし）
- 異常終了（起動失敗など）: サービスが `FAILED` を送り、自分と転送ファイルを削除する
- クライアント強制終了: サービスの制御リーダーが切断を検知して停止し、exe は自己削除する
  （消せない場合は再起動時削除を予約する）

## 既知の設計上の割り切り

- `-d` の子の出力は破棄される（受け取る先がない）
- Store アプリ版の notepad / calc は `-i` でも起動しない（AppModel 未対応）
- x86 の対象機は未対応（x64 のみ）
- MCP `timeout_sec` の超過（`durationMs` が予算を上回る分）は後始末コストとして許容する
  （最大 3 秒程度。並列実行ではホストごとに増え得る）
- `PendingFileRenameOperations` の掃除は read-modify-write のため、同一ホストで 2 サービスが
  同時に走ると片方の除去が失われ得る（無意味なエントリが残るだけで許容）
