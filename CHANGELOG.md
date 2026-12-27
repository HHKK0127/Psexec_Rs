# Changelog

このプロジェクトの主な変更点を記録する。書式は [Keep a Changelog](https://keepachangelog.com/ja/1.1.0/) に倣う。

## [Unreleased]

### 追加

- **MCP / Code Mode を Cargo feature `mcp` に分離（#109）**: `rquickjs` を optional 依存にし、既定は `default = ["mcp"]` で従来どおり MCP を同梱する。`cargo build --release --no-default-features` では MCP と QuickJS の C ビルド（`cl.exe`）を外した CLI 専用バイナリを作れる。MCP 無効ビルドで `mcp` を実行した場合は `-2` と案内を表示する。`Deadline` / `JsError` は `codemode.rs` に移し、feature 無効でもクライアントと診断描画が使えるようにした。
- **`-env VAR=VALUE` を実装（#111）**: 子プロセスの環境変数を上書きできるようにした。`Settings` のプロトコル末尾に環境変数の組を追加し、サービス側でユーザー／SYSTEM のベース環境ブロックへ大文字小文字を区別せずマージして `CreateProcessW` に渡す。ローカル実行と MCP の `env` 引数も同じ経路を使う。
- **`-stdin` / `-stdout` / `-stderr` のファイルリダイレクトを実装（#112）**: クライアント側のローカルファイルと子の標準入出力を接続する。リモート実行は中継スレッドで処理し、`-stdin` はファイル EOF でパイプを閉じて子へ EOF を伝える。`-stdout` / `-stderr` は生バイトを書く。リモートの `-d` では警告して無視し、複数ホストでは `-2` で拒否する。

### 変更

- **`cli.rs` をモジュールに分割（#108）**: 引数パーサを `src/cli/parse.rs`、オプション変換・クォートを `options.rs`、ヘルプを `help.rs`、テストを `tests.rs` に分けた（挙動は変えない）。
- **`client.rs` をモジュールに分割（#108）**: 実行フローを `src/client/run.rs`、1 ホスト実行の本体を `run_host.rs`、中継・Ctrl-C・後始末ガードを `relay.rs`、残骸掃除を `sweep.rs`、ドメイン列挙を `enumerate.rs` に分け、捕捉バッファとハッシュなどの共有ユーティリティを `client.rs` に残した（挙動は変えない）。
- **プロトコルの設計意図を明文化しテストを追加（#110）**: `proto.rs` にフレーミング・XOR の位置づけ（暗号ではない）・版数を持たない理由を明記し、任意バイト列の decode が panic せず往復可能な結果を返すことを確かめるテスト、捕獲バッファと known 名の検証テストを追加した。

### 修正

- **`is_local_host` の FQDN / IP 判定を追加（#103）**: ローカル判定を COMPUTERNAME だけでなく、DNS ホスト名・FQDN（`GetComputerNameExW` / `USERDNSDOMAIN`）とループバック・ローカル IP にも対応させた。
- **`probe_smb` の DNS 解決をタイムアウト付きにする（#104）**: 名前解決を別スレッドで行い、`-n` の timeout を超えたら待たずに `ConnectTimeout` にするようにした。`std::net::TcpStream::connect_timeout` で残時間内に接続を試す。
- **MCP の `psexec_list_hosts` にタイムアウトを設ける（#106）**: `psexec.hosts` と同様に列挙を 60 秒で打ち切り、DC 不達などで MCP が固まらないようにした。パスワード一時ファイルの書き込み失敗時もファイルを削除するようにした。
- **制御メッセージのデコードで末尾の余剰バイトを拒否する（#107）**: `RemMsg::decode` が宣言長を超える末尾バイトを無視していたのを `Malformed` として拒否するようにした。プロトコル層の単体テスト（往復・`SETTINGS` の XOR・最大長境界・異常系）を追加した。
- **README の `-n` と未実装フラグの記述を実装に合わせる（#113）**: DNS 解決タイムアウト（#104）を反映し、`-env` / `-stdin` / `-stdout` / `-stderr` を未実装リストから外して実装済みの挙動を記載した。
- **ローカル実行の `-d` とリダイレクトの扱いを統一（#115）**: ローカル実行でも `-d` で子プロセスを起動した直後に `0` を返し、`-stdin` / `-stdout` / `-stderr` を適用するようにした。リモートの `-d` では従来どおり警告して無視する。
- **複数ホスト + リダイレクトの検証を dry-run にも適用（#116）**: `run()` と `dry_run()` で共通の検証を使い、単一ホスト限定のリダイレクトを `--dry-run` でも `-2` で拒否するようにした。
- **リダイレクト先の検証前に出力ファイルを切り詰めない（#117）**: stdout/stderr をいったん切り詰めずに開き、全パスの open と接続・起動が成功してから切り詰めるようにした。同一パスの重複指定も `-2` で拒否する。
- **MCP 無効ビルドのヘルプから MCP 項目を隠す（#118）**: `--no-default-features` では MCP のオプションとセクション見出しを `--help` に表示しないようにした。
- **`known.txt` のパスをシステムドライブ基準にする（#119 / #120）**: C$ 共有と C ドライブ固定をやめ、ADMIN$ の実パスからシステムドライブを判定して `\\host\<drive>$\ProgramData\psexec_rs\known.txt` を使うようにした（`ADMIN$\..` 方式は Windows で解決されなかったため修正）。既知リストの open/write 失敗はデバッグログに残す。
- **`probe_smb` の名前解決をキャンセル可能にする（#121）**: DNS 解決を `GetAddrInfoExW` のオーバーラップ + イベント待ちに変更し、タイムアウト時は `GetAddrInfoExCancel` で中断するようにした。タイムアウト後に待ち続けるスレッドを残さない。
- **MCP の stdin 1 行長を 4 MiB に制限する（#122）**: 上限を超えた行は改行まで読み捨てて JSON-RPC `-32600`（Request too large）を返すようにし、巨大な1行によるメモリ消費を防ぐ。
- **AutoConsole の UTF-8 確定後に来る CP932 を壊さない（#123）**: UTF-8 判定後の `Decoder` と `from_utf8_lossy` をやめ、妥当な UTF-8 接頭辞だけを CP932 へ変換し、最初の不正バイト以降は生バイト素通しへ落とすようにした。CP932 固定の統合テスト `tests/encoding_cp932.rs` を追加。
- **非 TTY の子出力を UTF-8 に統一する（#124）**: `ChildEncoder::new` / `ChildWriter::new` に TTY 判定を渡し、リダイレクト時の `auto` は出力 CP を 65001 に固定して、自分自身のメッセージ（非 TTY は UTF-8）との混在を解消した。`tests/diag.ps1` §11 の期待値を更新。
- **小規模な正確性修正（#127）**: `enable_privilege` の `AdjustTokenPrivileges` 前に `SetLastError(0)` を置き、`-w` は `FILE_ATTRIBUTE_DIRECTORY` を確認してファイルを拒否するようにした。`app` のコマンドライン引用を `quote_windows_arg` に統一し、`--encoding raw` は UTF-8 BOM を剥がさず保持する。(`README.md` / `README.en.md` に `auto` の判定限界も追記)
- **パスワードを `CliArgs` / `RunOptions` でも `Zeroizing<String>` で保持する（#125）**: `-p` の値や `RunOptions` のコピーで平文の `String` がヒープに残らないようにした。
- **パイプのサービス → クライアント方向を nonce ハンドシェイクで認証する（#126）**: サービスは起動時に 32 バイトの乱数鍵を `ProgramData\psexec_rs\auth-<suffix>.key`（SYSTEM と Administrators のみの保護 DACL）へ書き、クライアントは SMB で読む。制御パイプは `MSGID_HELLO`（nonce + client proof）と `MSGID_CHALLENGE`（server proof）で相互認証し、クライアントはサーバ証明を確認するまで `SETTINGS` を送らない。stdout / stderr は子出力の先頭にストリーム認証タグを付け、クライアントが検証する。鍵ファイルはハンドシェイク後に削除し、`verify_admin` 失敗などの途中エラーでは開いたパイプを切断して閉じる。`docs/THREAT_MODEL.md` / `docs/ARCHITECTURE.md` / README を更新した。
- **コピー後のサイズ取得失敗時もリモートファイルを削除する（#136）**: `copy_file` の `remote_size` が `None` の失敗経路でも `delete_remote_path` を呼ぶようにした。
- **PendingFileRenameOperations の全削除時に空 MULTI_SZ を正しく書く（#135）**: `filter_pairs` が全ペア削除で `[0,0]`（二重 NUL）を返すよう修正し、単体テストを追加。
- **MCP の `interactive` 数値引数を検証する（#134）**: bool または 0 以上の整数（`i32::MAX` 以下）のみ許可し、小数・負数・文字列などは `psexec_run` / `psexec.run` の引数エラーにした。単体テストと `docs/MCP.md` の記述を追加。
- **ホスト間・並列投入間の Ctrl-C でも終了コード `-11` を返す（#133）**: `run()` と `run_parallel()` の終了コード確定時に `INTERRUPTED` を確認し、未実行ホストが残っていても `EXIT_INTERRUPTED` を優先するようにした。純粋関数の単体テストを追加。
- **並列 capture 経路のツールメッセージ符号化を通常経路と統一する（#132）**: `encode_local_text` を追加し、`--parallel` のログ・エラー・制御メッセージを `--console-encoding` の解決結果（非 TTY は UTF-8）で符号化するようにした。`wait_started` の WARNING/INFO/FAILED も capture 中はホスト別バッファへ溜めるよう修正し、`tests/diag.ps1` に並列非 TTY エラーの UTF-8 検証を追加。
- **MCP `psexec_run` でホストリストと `*` を受理する（#131）**: `tool_run` のホスト検証をカンマ区切りの各ホストと `*` を許可するよう修正し、`host_allowed` のリスト検査・スキーマの記載と整合させた。`tests/mcp.ps1` に複数ホスト実行のフルテストを追加し、`docs/MCP.md` で `psexec.run` の `host` は単一ホストのみであることを明記。
- **ローカル実行の未対応オプションを警告し、`-t` タイムアウトを実装する（#130）**: ローカル実行では `-s` / `-i` / `-x` / `-l` / `-h` / `-background` / 優先度 / `-a` / `-c` / `-u`・`-p`・`--profile` / `-r` / `-n` / `-e` / `-d`+`-t` を無視する旨を stderr に警告するようにした。`-t` は `WaitForSingleObject` でローカル子プロセスを監視し、タイムアウト時に子孫も `taskkill /T` で終了させて `-10` を返す。単体テストを追加。
- **リモート実行でローカル stdin の EOF を子へ伝える（#129）**: `relay` の stdin 中継に `StdinPipe` を導入し、ローカル stdin が EOF/エラーになった時点で子へ渡すパイプを閉じるようにした。中継スレッドと `relay` 本体の双方から一度だけ閉じるため二重 close を防止し、`tests/diag.ps1` に EOF 伝播の回帰テストを追加。
- **テストスクリプトの安定化と nightly CI・不足テストの追加（#128）**: `tests/sweep.ps1` の固定名を GUID 化し、`sc delete`/1072 をポーリングで待つようにして setup 失敗時の連鎖を止めた。`scripts/verify_clean.ps1` の `WIN32_FIND_DATAW` レイアウトを修正し、`-HostName` を反映、認証鍵ファイルの残留も確認する。`tests/diag.ps1` / `tests/log.ps1` / `tests/mcp.ps1` の一時ディレクトリを実行ごとに分離し、待ち時間・タイムアウトを調整。`-stdout` のバイト一致、`-w` ファイル拒否、`-c` コピー時ハッシュ不一致（`PSEXEC_RS_TEST_COPY_BAD_HASH` フック）、`sc qc` に `-p` が出ないこと、同一ホスト並行実行のテストを追加。`.github/workflows/nightly.yml` で `test_e2e.ps1` / `sweep.ps1` / フル `mcp.ps1` / `diag.ps1` / `log.ps1` / `verify_clean.ps1` を毎日実行する。

## [1.1.5] - 2026-12-23

### 修正

- **`DuplicateHandle` 失敗時に読み取りスレッドを起動しない（#098）**: `spawn_control_reader` のハンドル複製失敗時はエラーを返してサービスを終了し、非複製の制御ハンドルをスレッドへ渡さないようにした。
- **`-d` の `ConnectNamedPipe` に接続待ち上限を設ける（#099）**: サービス側の制御・入出力パイプ接続待ちに 60 秒の上限を設け、接続しないクライアントでサービスが残り続けないようにした（`-d` は `-parent` 監視が効かないため）。
- **`known.txt` の置き場を ProgramData へ移す（#100）**: 既知サービスリストを `%ProgramData%\psexec_rs\known.txt`（`\\host\C$\ProgramData\psexec_rs\known.txt`）へ移し、ディレクトリとファイルの DACL を SYSTEM と Builtin Administrators のみに制限するようにした。旧 `ADMIN$\Temp\psexecrs\known.txt` は無視する。
- **自己削除スクリプトの `%` をエスケープする（#101）**: サービスと `-c` アプリの後始末で cmd.exe に埋め込むパスの `%` を `%%` に置換し、`%TEMP%` などを含むファイル名でも削除できるようにした。
- **host の文字種検証を追加する（#102）**: ホスト名は ASCII 英数字・`-`・`.`・`_`・`:` のみ許可し、`\`・`/`・`,`（分割後）・空白・制御文字を `-2` で拒否するようにした。`--allow-host` の照合は前後空白・先頭 `\\` 除去・小文字化の正規化後に行う。

## [1.1.4] - 2026-12-23

### 修正

- **`admin_is_deny_only` の範囲外読み出しを修正（#095）**: SID 比較で `CreateWellKnownSid` の固定バッファ長を使い、各グループの SID を長さ検証せず読んでいたのを、`GetLengthSid` で長さを確認してから `EqualSid` するようにした。
- **MCP の `results` 累積上限を設ける（#096）**: `results[]` のシリアライズ後サイズが 8 MiB を超えたら、それ以降の結果は保存せず `omitted_count` で件数だけ返すようにした（個々の結果は切り詰めず、丸ごと省略する）。終了時の `cap_response` は従来どおり残す。
- **`-c` 再利用時のハッシュ照合を追加する（#097）**: リモートのコピー済みファイルを再利用する分岐でもサイズ一致だけでなく SHA-256 を比較し、不一致なら `-f` と同じく再コピーするようにした。再コピー時は info ログに 1 行出す。

## [1.1.3] - 2026-12-23

### 変更

- **CI の clippy をブロッキングにする（#081）**: 1.1.2 で clippy 警告 0 を確認したため、CI の `cargo clippy` を `--all-targets -- -D warnings -W clippy::all` の必須ステップに変更した。
- **MCP の実行結果を clone せず take する**: `execute` 終了時の結果回収で `Vec<Value>` を複製せず `std::mem::take` するようにした（挙動は変えない）。

### 修正

- **`--encoding auto` が UTF-8 出力を検出してコンソール CP に変換する（#093）**: コンソール出力 CP が 65001 以外でも、ASCII は判定保留のまま素通しし、最初の非 ASCII バイトから strict UTF-8 検証を行うようにした。妥当なマルチバイトなら UTF-8 として復号してコンソール CP に再符号化し、不正ならコンソール CP のまま素通しする（`#071` の CP932 素通しを維持）。判定はストリームごとに固定し、64KB 判定できないままならその時点で確定する。`--encoding utf8|cp932|sjis|raw` の挙動は変えない。
  （v1.1.3 タグ内の CHANGELOG は #091 と表記。チケット番号の整理による訂正）
- **CLI オプション解釈前の出力をコンソール符号化に合わせる**: `--help` / usage / parse error / `cred` の出力が未初期化の UTF-8 既定で CP932 コンソール上で化けていたのを、コンソールのコードページに合わせて書き出すようにした。
- **`Session::start` の早期エラーでハンドルと環境ブロックを解放する**: 起動途中のエラーでも、事前取得トークン・ユーザートークン・環境ブロック・`-h`/`-l` のトークンを `StartResources` の Drop で解放するようにした。
- **`probe_smb` の全経路で `WSACleanup` を呼ぶ**: `-n` の TCP 445 プローブで、名前解決失敗やタイムアウトを含む全経路で Winsock を後始末するようにした。
- **制御リーダースレッドが複製ハンドルを使うようにする**: サービス側の制御パイプ読み取りスレッドが、メインスレッドの `close()` と競合しないよう `DuplicateHandle` したハンドルを使うようにした。
- **ユーザー例外のメッセージだけで oom/timeout と誤分類しない**: `Error("out of memory")` や `Error("interrupted")` のようなユーザー例外を `oom` / `timeout` と判定しないよう、QuickJS の `InternalError` に限定した。
- **クライアントのパイプ接続失敗時に開いたハンドルを閉じる**: 制御・入出力パイプの接続やメッセージ送受信に失敗したとき、それまでに開いたハンドルを閉じてからエラーを返すようにした。

## [1.1.2] - 2026-12-23

### 変更

- **再現可能ビルド（#088）**: MSVC リンカに `/Brepro` を渡すようにした（`.cargo/config.toml` と `scripts/sync_build.sh` の RUSTFLAGS）。同一環境・同一ソースでの再ビルドで SHA256 が一致することを確認した（`--remap-path-prefix` は既存）。
- **clippy 警告を整理（#081）**: `cargo clippy --all-targets -- -W clippy::all` の警告 62 件を解消した（機械的修正と、設計上残すものへの理由付き `allow`）。CI に clippy を非ブロッキングで追加した。

### 修正

- **バグ監査で見つかった不具合を修正（#091）**: 固定 auto 判定の CP932 誤判定、制御メッセージ上限のヘッダ込み判定、制御パイプの子への継承、`-d` 失敗時のサービス残骸、孤児 exe sweep が `-c` のアプリ転送を削除する問題、`-l` の SeTcbPrivilege と `-l -x` のトークンリーク、MCP の `--allow-host` 迂回と通知応答、`--eval -` の無制限読み込み、`-c @file` / `-remotepath` の解釈、spawn / session / sweep 周りのリークと境界値などを修正した。
- **リモート SCM 接続で `-u` の資格情報を使う（#062）**: `-u` 指定時（ローカル以外）に `LogonUserW(LOGON32_LOGON_NEW_CREDENTIALS)` + `ImpersonateLoggedOnUser` で SCM 接続を偽装し、SMB と SCM の認証主体を一致させた。DC では `-u` アカウントにサービスログオン権がない場合 `StartServiceW` 1069 になるため `-s`（SYSTEM サービス）を併用する。
- **失敗した run の孤児サービス exe を sweep で回収する（#064）**: `known.txt` に載る前に中断して残った `C:\Windows\psexec_rs_*.exe`（作成から 60 秒以上）を sweep で削除するようにした。実行中で削除できないファイルは無視する。

## [1.1.1] - 2026-12-22

### ドキュメント

- **脅威モデルを追加（#082）**: `docs/THREAT_MODEL.md` に資産・境界・認証の有無（クライアントはサーバを認証しない制約を含む）・成立しない攻撃・運用前提のリスク・将来の改善を整理した。

### 修正

- **`--allow-host` 未指定時に stderr へ警告を出す（#080）**: `mcp` 起動時に `--allow-host` が未指定なら stderr に 1 行警告を出す（stdout には出さない。既定の全ホスト許可は変えない）。明示時は出さない。
- **`mcp` が `--encoding` を受け付ける（#087）**: `psexec_rs mcp --encoding <mode>` / `psexec_rs --encoding <mode> mcp ...` の両方で子出力復号の既定値を指定できる（`auto|utf8|cp932|sjis|raw`、不正値は `-2`）。優先順位は `opts.encoding`（JS）> `--encoding`（CLI）> `auto`。`psexec.hosts` には適用しない。`--help` に MCP 節を新設し、`docs/MCP.md` に優先順位を明記。
- **`pause_js` / `resume_js` を Drop ガード化する（#086）**: `Deadline::pause_guard()` を追加し、`psexec.run` / `psexec.runAll` / `psexec.hosts` のホスト呼び出しをエンジン側でガードに包むようにした。`McpApi` の手動 pause/resume を削除し、早期 return や panic でも再開が漏れない構造にした。
- **組み込み関数を事前捕捉して差し替え耐性を持たせる（#085）**: ホストが使う `JSON.stringify` / `JSON.parse` / `String` / `TypeError` / `Error` / `Object.freeze` をユーザースクリプト実行前に捕捉（QuickJS の内部 JSON API と隠しオブジェクト `__psexecIntrinsics` を使用）し、グローバルを差し替えられても `psexec.*`・`console.*`・例外抽出が影響を受けないようにした。
- **`psexec.*` に渡す opts の上限（1 MiB）を設ける（#084）**: `js_to_json` のシリアライズ結果が 1 MiB を超えたら `too_large` エラーにする（JS 側で catch した場合も `e.code === "too_large"`）。逆方向の `json_to_js` は既存の `max_body` / `max_response` に委ね、追加の上限は設けない。
- **`throw null` / `throw undefined` が oom に誤分類されるのを直す（#083）**: 例外値の抽出に失敗したときだけ `oom` とみなし、抽出に成功して `isError:false` の null / undefined は通常の `throw`（`message` は `"null"` / `"undefined"`、`value` は `null` / `"undefined"`）として返すようにした。
- **サービス側の致命的失敗を OutputDebugStringW に記録する（#079）**: `session::open` / `session::start` の失敗、セルフ削除ヘルパーの失敗、親監視による終了（`0xE0000001`）で `OutputDebugStringW` に 1 行残すようにした。
- **制御メッセージの上限超過を致命的エラーにする（#078）**: `read_msg` で `MAX_PAYLOAD` を超えたら続きを読まずに `DisconnectNamedPipe` してエラーを返すようにした（従来は切り詰めて desync し得た）。制御パイプ（メッセージモード）のバッファを `MAX_PAYLOAD + 1024` に広げ、64KB を超える制御メッセージも送受信できるようにした。
- **待機中のサービスが親クライアントの終了を検知して終了する（#077）**: サービス開始直後（`ConnectNamedPipe` の前）に親 PID を `OpenProcess(SYNCHRONIZE)` で開き、監視スレッドが親の終了を待って `0xE0000001` で自プロセスを終了するようにした。`OpenProcess` に失敗した場合は監視せず続行する。`-d` はクライアントが `-parent` を渡さないようにし、デタッチした子が監視で止まらないようにした（`-d` 回帰テストを `tests/diag.ps1` に追加）。
- **セルフ削除ヘルパーの `cmd.exe` をシステムディレクトリ固定（#082）**: `spawn_self_delete` が `GetSystemDirectoryW` で `%SystemRoot%\System32\cmd.exe` のフルパスを組み立てて起動するようにした（PATH やカレントディレクトリの `cmd.exe` を拾わない）。
- **sweep のバイナリ判定を大文字小文字非依存に（#082）**: `sweep_candidates_raw` の `lpBinaryPathName` 判定を ASCII 小文字化して行うようにした。

### その他

- `scripts/sync_build.sh` に実行ビットを付けた。
- `-p@` / `PSEXEC_RS_PASSWORD` の `Zeroizing` 保持を確認した（詳細は `docs/VERIFICATION.md`）。

## [1.1.0] - 2026-12-18

### 追加

- **ローカル出力の符号化と OSC 8 ハイパーリンク（#052 / #058）**: `--console-encoding auto|utf8|cp932|raw`（psexec_rs 自身のローカル出力の符号化。子出力の復号 `--encoding` とは別物）と `--hyperlink auto|always|never`（stderr のエラー枠の http(s) URL を OSC 8 リンクにする）を追加。VT モードの保存・復帰、JSON 出力は常に UTF-8 固定。
- **`psexec.runAll` の進捗バー（#059）**: stderr が TTY のときだけ表示（ASCII 固定）。`--no-progress` / `NO_PROGRESS`（非空）/ `TERM=dumb` で抑止し、ログ行はバーを一時停止して書く。
- **`mcp --eval` CLI 評価器（#060）**: MCP クライアント無しでスクリプトを 1 回実行する `psexec_rs mcp --eval <file>|-` を追加。`execute` と同じ JSON を UTF-8 で出力し、エラー枠は `--render-errors` / `--hyperlink` などが効く。

### 変更

- **末尾ホストの認識（PsExec 互換、#069）**: ホストは先頭でも末尾でもよい。オプションの値を除き、最初の `\\` 始まりをホストとする（例: `psexec_rs -t 30 -h cmd /c hostname \\srv01`）。副作用: ホスト未指定で先頭に UNC を置くとホストとして食われる（PsExec 同挙動）。ローカル実行で UNC を渡すときは `\\127.0.0.1` を明示するか `-w` を使う。
- **子出力の符号化修正（#071）**: 子出力の中継を `GetConsoleOutputCP()` 基準の書き出しに統一。`--encoding auto` はコンソール CP が 65001 以外なら sniff せずその CP のまま（CP932 コンソールでは CP932 素通し）、65001（またはコンソール無し）のときだけ UTF-8 を sniff。`raw` は生バイト素通し、`--console-encoding` は psexec_rs 自身のローカル出力のみ。`--parallel` も同じ解決に統一。未知の `-` / `--` オプションは `unknown option: ...` で終了コード `-2` にし、`-nobanner` は no-op として受理。
- **子出力の符号化まわりの不具合修正（#072）**: 単一ダッシュの `-log-file` / `-log-level` / `-log-max-bytes` の値を末尾ホスト走査から保護。符号化できない文字の警告を端末符号化に統一。子出力の `WriteFile` 部分書き込みに対応。
- **子プロセスの引用符付き引数を保持（#073）**: リモート実行でコマンドラインを再構築するとき、各引数を Windows の規則（`CommandLineToArgvW` / MSVC CRT）で引用符囲みするようにした（`quote_windows_arg` / `join_windows_args`）。`cmd /c dir "C:\Program Files"` や `powershell -File "C:\Program Files\x.ps1"` で空白を含む引数の引用符が落ちなくなる。単体テストと `tests/diag.ps1` の実機テストを追加。

### 修正

- **`-l -i` でも Administrators の deny-only 検査を行う（#075）**: `-l` の検査を `used_session_token` ではなく `-l` 指定そのものに紐づけ、`-l -i` で Administrators が deny-only でない場合に警告を出す（`-l -s` は SYSTEM 起動のため対象外）。`tests/diag.ps1` に `-l -i` の `whoami /groups` ケースと非昇格コンソールでの誤警告なし確認を追加。
- **SMB 1219 の黙殺を止める（#076）**: `-u` を明示して `WNetAddConnection2W` が 1219（既存セッションの資格情報競合）を返したら `-12` にし、ホスト名と `net use \\<host>\IPC$ /delete` の対処を出す。`-u` なしの 1219 は従来どおり成功扱いとする。既存セッションを利用しただけの接続は後始末で切断しない。純粋関数 `classify_1219` の単体テスト 2 本と実機確認（`docs/VERIFICATION.md`）を追加。
- **未実装フラグの扱いを統一（#074）**: `--help` の未実装オプション（`-ntlm` / `-k` / `-kerberos` / `-env` / `-killhung` / `-rpath` / `-sdname` / `-stdin` / `-stdout` / `-stderr`）に `(未実装)` を明記し、実行時はすべて `[!] <flag>: 未実装（無視されます）` を stderr に出して続行するようにした（`-ntlm` / `-killhung` の黙殺を解消、`-stdin/-stdout/-stderr` は個別警告）。ヘルプの `-e`（プロファイル非ロード）/ `-env`（環境変数）の食い違い、`-realtime / -r` の誤記載、`-n` の既定値（30 秒）を修正。`--help` を単一定数 `HELP_OPTIONS` から生成し、全ヘルプ項目がパーサに受理され実装済み／未実装の別と実行時警告が一致することを単体テストで検証。
- **`mcp --eval` の Ctrl-C と `--color=never` の VT 復帰（#059）**: `--eval` 実行中の Ctrl-C で子を停止し、進捗バーを消して端末を復元し、終了コード `-11` を返すようにした（`client::install_ctrl_handler` を CLI と共有）。また進捗バー表示前に `terminal::ensure_vt()` で元のコンソールモードを記録し、`--color=never` でも終了後に VT モードが戻るようにした（indicatif/console が色判定の初期化で VT モードを直接変えるため）。

### ドキュメント

- `README.md` を現行実装に合わせて更新し、英語版 `README.en.md` を追加（両ファイル冒頭・末尾に言語切替リンク）。未実装フラグ（`-env` など）の記載を整理し、`--console-encoding` / `--hyperlink` / 進捗バー / `mcp --eval` / モジュール構成 / CI の現状を反映。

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

## 0.4.x（参考・タグ未公開）

`0.4.x` はタグを公開していない（公開は `1.0.0` のみ）。開発中の記録として残す。

### [0.4.12] - 2026-12-17

#### 修正

- `tests/mcp.ps1` の A24（既定/`-e` が呼び出し元プロファイルを使う）を文脈依存にした。
  呼び出し元が `nt authority\system` のときは `systemprofile` を期待する。これで
  スケジュールタスク（SYSTEM）から回しても 91 pass になる（ユーザー文脈も 91 pass）

#### ドキュメント

- `docs/TEST_ENV.md` にテスト専用の環境変数（`PSEXEC_RS_TEST_START_FAIL` /
  `PSEXEC_RS_TEST_AV_REMOVE_EXE` / `PSEXEC_RS_TEST_GUARD_DELETE_FAIL`）を明記した。
  本番では未設定で無効、値を入れると起動失敗や exe 削除を注入できる
- `docs/TROUBLESHOOTING.md` の `-l` 節に、Low 整合性では ICMP の raw ソケットが使えず
  `ping` が失敗することを追記（疎通確認は `Test-NetConnection` か `-s`）

### [0.4.11] - 2026-12-16

#### 修正

- `--log-append` + `--log-max-bytes`: open 時点の残り容量 `max - 既存サイズ` で予算を固定し、
  残りが 0 以下ならその実行では何も書かない。`[log truncated]` は上限内に収まるときだけ最大 1 回書き、
  既にマーカーで終わるファイルには追記しない（20 回追記しても上限内・マーカー 1 回を `tests/log.ps1` で確認）
- Guard の exe 削除失敗を 100 / 300 / 700ms で 3 回再試行し、全滅時のみ warn を出す
  （既に存在しない `FILE_NOT_FOUND` / `PATH_NOT_FOUND` は警告なし）。`tests/log.ps1` で
  1 回失敗→再試行成功と 4 回失敗→warn・終了コード 0 を確認
- sweep が `known.txt` の孤児 exe（同名サービスなし・リモート作成時刻が 60 秒以上前＝転送から 60 秒超）を
  削除し、known 行も同じ経路で落とす（削除失敗・60 秒未満は exe と行の両方を残し、半端な掃除をしない）。
  `tests/sweep.ps1` に削除・60 秒未満保持・削除失敗時保持の 3 ケースを追加
- `StartServiceW` を含む SCM の登録・起動失敗を `-6`（`EXIT_SERVICE_START`）に統一し、
  エラーに `service=<name> exe=<remote path>` を付ける
  （`[!] host: StartServiceW: <msg> (service=... exe=...)`）。1053 では exe の有無で
  「転送ファイルが見つかりません（AV 隔離の可能性）」／「起動直後に終了しました（依存 DLL 不在などの可能性）」
  のヒントを error レベルで別行に出す（CLI・並列・MCP 共通。MCP は `[!] run hint host=... hint=...`）
- Win32 エラー経路の終了コードを表に合わせて分類: パイプ系は `-7`、エージェントのジョブ・
  セッション・トークン・起動系は `-9`、`CopyFileW` / `NetShareGetInfo` は自己コピー `-4` と
  アプリ転送 `-8` に分離、`WSAStartup` は `-5`。監査結果は `docs/TROUBLESHOOTING.md` に記載
- テスト追加: MCP `psexec.run` の 1053 → `exitCode: -6` と error レベルの `run error` / `run hint` ログ
- 既定（`-i` なし）の子プロセスを `CREATE_NO_WINDOW`（非表示のコンソール）で起動し、子のコンソール窓が
  前面を奪わないようにした。窓を出すのは `-i` を付けたときだけで、そのときは `CREATE_NEW_CONSOLE` +
  `STARTF_USESHOWWINDOW` / `SW_SHOWNORMAL` を使う。`-l` がコンソールセッションへ寄せる場合も非表示
  （`-x` は `-i` 併用時のみ表示）。フラグ決定は純関数にして単体テスト 3 件で固定し、`title` / `mode` /
  `chcp` の回帰テスト 3 件を `tests/log.ps1` に追加

#### ドキュメント

- `timeout_sec` の超過（最大 3 秒程度、並列では増加）を後始末コストとして許容することを明記
- `--log-append` + 上限の停止挙動と、sweep による孤児 exe 回収を明記
- `-i` は子のコンソール窓を出し、既定は非表示（`CREATE_NO_WINDOW`）であることを明記
  （`docs/TROUBLESHOOTING.md` に「実行時にコンソールの窓が出る／出ない」を追加）

### [0.4.10] - 2026-12-16

#### 修正

- MCP `psexec.run` / `runAll` の `timeout_sec` クランプを、setup 完了後（`svc-start` 直前）に
  残時間を測り直して行うようにした。`timeout_sec` は setup を含む壁時計で、残りが 1 秒
  未満なら子を起動せず `{code:"timeout", reason:"deadline"}` を返し、Guard がサービス/exe を後始末する
- 結果に `setupMs`（接続・コピー・サービス作成・sweep 待ちの setup 所要）を追加
- ログの `[i] run end` に `mapped=` と `clamped=` を追加（例: `exit=-10 mapped=-14 clamped=1`）。
  MCP は mapped をクランプ後の値、CLI 単体は `mapped=exit clamped=0`
- MCP `execute` の info ログ `[i] exec start` / `[i] exec end code=... ms=...` を追加
- テスト: `C17b`（`timeout_sec:5` の壁時計）、`C17c`（setup で予算切れ・孤児なし）、
  `tests/log.ps1` に MCP の `exec`/`run end` ログ確認を追加

### [0.4.9] - 2026-12-16

#### 追加

- ログレベル `--log-level=error|warn|info|debug|trace`（既定 `warn`）と `--debug`（`debug` の別名）。
  `PSEXEC_RS_TRACE=1` は `trace` の別名として維持
- `--log-file <path>` / `--log-append` / `--log-max-bytes`（既定 8 MiB）。未指定は stderr のみ、
  指定時は実行ごとに切り詰め（`--log-append` で追記）。上限超過は `[log truncated]` を書いて以降を捨てる。
  相対パスは `%LOCALAPPDATA%\psexec_rs\` に置く
- MCP `execute` の結果（成功・失敗）に `--log-file` 指定時の `logFile` を追加

#### 変更

- 既存の `[!]` / `[info]` / `[trace]` 出力をレベル判定経由に統一。`[trace]` の書式は不変
- error: 失敗確定、warn: 警告、info: 実行開始/終了と `-d` 投入、debug: コマンドライン・転送先・
  サービス名・sweep 候補/削除数・トークン/セッション・文字コード判定、trace: stage 計測
- `-p` の値はログに出さない。子の stdout はログに含めない。コマンドラインには子引数の秘密が入り得る

### [0.4.8] - 2026-12-16

#### 変更

- `--color=auto` は未指定の既定値と同じ経路に落ち、`NO_COLOR` / `CLICOLOR_FORCE` / `FORCE_COLOR` /
  `CLICOLOR` / TTY の判定を通す（`always` / `never` / `--no-color` だけが環境変数を上書きする）。
  優先順位の単体テストを追加
- CI に `tests/diag.ps1` のステップを追加（`mcp.ps1 -NoExec` の後）
- `docs/MCP.md` / `README.md` の `--color` 説明を更新

### [0.4.7] - 2026-12-16

#### 修正

- `NO_COLOR` は**非空**のときだけ有効にした（`NO_COLOR=""` は未設定扱いで、空文字により色が消えていたのを修正）
- `FORCE_COLOR` を `CLICOLOR_FORCE` の別名として追加（非空かつ `0` 以外）。色の優先順位を
  明示フラグ > `NO_COLOR`（非空）> `CLICOLOR_FORCE` / `FORCE_COLOR` > `CLICOLOR=0` > TTY に固定し、
  単体テストと `tests/diag.ps1` で確認
- `docs/TEST_ENV.md` の winget 記述を修正: 実行にはそのユーザーの AppX 登録が必要。登録済みなら
  直接実行できる。登録の無いプロファイルでは `Access denied`（`-ExecutionPolicy Bypass` を付けても同じ）。
  確認は `-s` で行う

### [0.4.6] - 2026-12-16

#### 追加

- `psexec_rs mcp` の stderr 診断描画: `--render-errors=auto|always|never`（既定 `auto`、TTY のときだけ）、
  `--color=auto|always|never` / `--no-color`、`--ascii`、`--width N`（既定は stderr の端末幅、無ければ 120、最小 40）、
  `--context-lines N`（既定 1）。JSON 応答を書いてから枠を描き、空行で区切る
- エラー JSON に `codeFrame`（ASCII ガター、フェンス 3/5 個、ANSI 無し、120 表示幅以内）。
  `execute` の `ansi: true` のときだけ `codeFrameAnsi`（annotate-snippets styled）を追加
- 依存: `anstream` / `anstyle` / `anstyle-query` / `annotate-snippets` / `unicode-width` / `terminal_size`
- `tests/diag.ps1` と `tests/mcp.ps1` の B16〜B18 を追加

#### 修正

- 全角文字を含む行のキャレット位置を表示幅（unicode-width）で計算するようにした。
  QuickJS の column（UTF-8 バイト位置）を文字位置へ直す。`sourceLine` / `caret` / `message` に ANSI は入れない

### [0.4.5] - 2026-12-16

#### 修正

- 既定実行の子プロセスに呼び出し元ユーザーの環境ブロックを渡すようにした。プロファイル未ロード
  （ネットワークログオン）の場合は `LoadUserProfileW` でロードしてから `CreateEnvironmentBlock` する。
  `USERPROFILE` / `LOCALAPPDATA` が `systemprofile` にならず、winget などのユーザー別ツールが動く。
  `-e`（プロファイル非ロード）は従来どおり SERVICE 環境を継承する
- `spawn`: 環境ブロックが非 null のときは `-e` でも `CREATE_UNICODE_ENVIRONMENT` を付ける
- `-e` は `CreateEnvironmentBlock` だけ行い `LoadUserProfile` はしない（プロファイルを読み込まずに
  呼び出し元の `USERPROFILE` を環境に載せる。既定と `-s` は変更なし）
- `scripts/win/winget.ps1` を追加（`Get-AppxPackage -AllUsers Microsoft.DesktopAppInstaller` の
  `InstallLocation` を解決し、`winget.exe` に `@Args` を渡す。SYSTEM でも machine スコープは動く）
- `tests/mcp.ps1` に `A24`（既定／`-e`＝呼び出し元プロファイル、`-s`＝`systemprofile`）を追加

### [0.4.4] - 2026-12-16

#### 変更

- sweep の候補を「既定プレフィックス `psexec_rs_` で始まる名前」「`known.txt` に載っている名前」
  「`-r` 指定名」に限定し、候補以外に `QueryServiceConfigW`（バイナリパス確認）を呼ばないようにした。
  K25280 の `sweep_ms` は約 2.1〜2.5 秒から 14〜21ms に短縮
- 既知リストを `\\host\ADMIN$\Temp\psexecrs\known.txt`（リモートの `C:\Windows\Temp\psexecrs\known.txt`）に置く。
  サービス作成成功後に 1 行追記し、削除した名前・現存しない名前・ファイル更新時刻から 24 時間を超えた行を
  整理する（UTC の絶対時刻で比較）。書けない環境では既知リストなし（プレフィックスのみ）で動く
- sweep の join を `svc-start` の直前に移し、`svc-create` も並行実行と重ねた。
  trace の `sweep_ms` は sweep スレッド自身の実行時間を表す
- 仕様: 外国名のサービスでも `known.txt` に無ければ掃除しない（名前は既定プレフィックス一致か既知リスト経由のみ）
- `tests/sweep.ps1` を追加（孤児の掃除・`-r` 名の既知リスト経由・known.txt 不在・24 時間超・外国名の非削除）

### [0.4.3] - 2026-12-16

#### 修正

- `raw` の `maxBody` 切り詰めを payload 開始位置からの相対で 4 の倍数に整列した。
  オブジェクトの `return` でも、正規表現で抜いた `stdoutBase64` / `stderrBase64` の長さが
  4 の倍数になり、base64 として復号できる（`A22`）

#### 変更

- sweep（古い転送ファイルと孤児サービスの掃除）を `connect` 後にスレッドで開始し、
  `copy` / `scm` と並行させるようにした。`svc-create` の直前に join する。
  trace に `stage=orphans-start` / `stage=orphans-join`（`sweep_ms` 付き）を出し、
  失敗時は `failed` を付けて続行する（`A23`）

### [0.4.2] - 2026-12-15

#### 追加

- MCP `psexec.run` / `psexec.runAll` の `opts.encoding`（`"auto"` 既定 / `"utf8"` / `"cp932"` / `"raw"`）。
  CLI の `--encoding` と同じ経路に渡す。不正値・文字列以外は `TypeError`（`code: "type"`）で許可値を列挙する
- `encoding: "raw"` では `stdout` / `stderr` を `null` にし、`stdoutBase64` / `stderrBase64` に
  生バイトの標準 base64 を返す。検出しないので `encodingRecovered` は出さない
- `--mcp-max-response` は base64 後（シリアライズ後）の長さで判定する。`raw` で上限を超えた結果は
  `stdoutBase64` / `stderrBase64` をマーカーの base64 に置換し、`stdoutTruncated` / `stderrTruncated` を立てる

#### 修正

- `raw` 使用時の `--mcp-max-body` 切り詰めを 4 の倍数境界に丸める（base64 文字列そのものの `return` は復号可能な 4 の倍数文字）
- `raw` の応答上限超過で `stdoutTruncated` / `stderrTruncated` が立つことをテストで固定（`A2e`）
- `raw` + 子のタイムアウトは部分出力を `stdoutBase64` に残し、`execute` の `timeout` / `oom` でも途中の `results[]` をエラー JSON に含める
- `psexec.hosts({encoding})` は黙って無視せず `TypeError`（`code: "type"`）で拒否する

#### その他

- CI ワークフローに `timeout-minutes: 20` を指定

### [0.4.1] - 2026-12-15

**破壊的変更を含む。** 0.4.0 の公開直後だったため、JSON のキー名を同一系列で修正した。
`v0.4.0` のタグと資産はそのまま残すが、キー名は 0.4.1 以降を使うこと。

#### 変更（破壊的）

- JSON のキーを camelCase に統一: `source_line` → `sourceLine`、`enum_error` → `enumError`
  （`exitCode` / `timeoutClamped` / `timeoutEffectiveMs` / `logsTruncated` / `logsDropped` / `resultTruncated` は 0.4.0 から変更なし）
- JS の時間予算と全体予算を分離: `--mcp-js-time-limit`（既定 30000 ms。ホスト呼び出しの前後で張り直す）と
  `--mcp-time-limit`（既定 360000 ms。`timeout_sec` のクランプと `remaining` 判定に使う）。
  `psexec.limits` は `jsTimeMs` / `totalTimeMs` を返し、`timeMs` は削除した

#### 追加

- `--mcp-max-response`（既定 4 MiB）。`results[]` の累積が上限を超えたら、その結果の `stdout` / `stderr` を
  `[... truncated: response budget]` に置換し、`stdoutTruncated` / `stderrTruncated` を立てる（JSON は壊さない）。
  1 ストリーム 4 MiB を超えた場合も同じフラグを付ける

#### 修正

- 既定のまま `while(true){}` を踏むと 6 分待たされていたのを、JS 予算の 30 秒で打ち切るようにした

### [0.4.0] - 2026-12-15

MCP に Code Mode（`execute` ツール）を追加した機能版。リモート実行を JavaScript から同期呼び出しできる。

#### 追加

- **MCP Code Mode**: 単一の `execute` ツール。スクリプトから見えるのは `psexec.run` / `psexec.runAll` / `psexec.hosts` / `psexec.limits` と `console.*` だけ（同期のみ。FS・ネットワーク・タイマーは不可）。`psexec.run` は子プロセスを二重に起動せず `run_host` を直接呼ぶ
- **実行制限**（`--mcp-*`）: 時間（既定 6 分）・メモリ 64 MiB・スタック 2 MiB・ログ 1000 件 / 1 件 4096 B / 合計 256 KiB・戻り値 1 MiB・スクリプト 256 KiB。`execute.timeout_sec`（1〜3600 秒）が優先
- **例外の構造化**: `code` の閉集合（`syntax` / `error` / `throw` / `timeout` / `oom` / `stack` / `too_large`）。1 始まりの行・列、`source_line`、`caret`、自前スタック（10 フレーム・8 KiB）、ホストパス除去、非 Error の throw、エラー時もログ保持
- **`psexec.hosts`**: DC からのドメイン列挙。戻り値は `{hosts,total,truncated,partial,enum_error}`。正規化・重複排除・ソート、`limit`、`timeoutSec`。列挙は許可リストで絞らない
- **`psexec.runAll`**: 入力順、`parallel` は 16 クランプ、許可外はその要素だけ `{ok:false}`、1 ホスト 1 回の sweep
- **`-14`（`EXIT_MCP_TIMEOUT`）**: MCP の wall-clock 打ち切り。クランプ由来の `-10` も `-14` に読み替える
- `tests/mcp.ps1` に execute 受け入れ A1〜C22（フル 58 チェック、`-NoExec` 42）

#### 変更

- **JSON の面を camelCase に統一**: `exitCode` / `timeoutClamped` / `timeoutEffectiveMs` / `logsTruncated` / `logsDropped` / `resultTruncated`
- **締切の共有**: `Deadline` をホスト呼び出しにも共有し、`timeout_sec` / `timeoutSec` を残り時間へクランプ。既定の `--mcp-time-limit` は 360000 ms（6 分）にし、`timeout_sec` 省略時の `run`（300 秒）がクランプされないようにした
- **`-l` の `TokenElevationType` 対応**: `Full` はリンクトークン（フィルタ済み）へ差し替え、`Limited` / `Default` はそのまま使う。Administrators が deny-only にならなければ警告 1 行
- **ホスト名の匿名化方針**: 検証に使ったホスト名（`K[0-9]{5}`）は資産タグとして残し、DC・ユーザー・ドメイン・氏名・IP は匿名化する（`docs/ROADMAP.md`）

#### 修正

- `-l` でログオン画面のまま（`WTSQueryUserToken` が 1008）のときに `-9` になっていたのを、セッション 0 の制限トークンで続行するよう修正
- `-l` の `Default` 枝で誤って `[info] ... フィルタ済みトークン` を出していたのを修正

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
