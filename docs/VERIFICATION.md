# 検証記録

実機で確認した項目と、確認できていない項目を記録する。ここに無いものは未検証とみなす。

## 環境

- OS: Windows 11 x64（22 論理 CPU）
- ドメイン: `example.local`（DC: `DC01`）
- クライアント: WSL から `\\127.0.0.1` 経由で実行
- ビルド: Windows cargo（`scripts/sync_build.sh`）
- 日付: 2026-12-10

## 検証済み

### v1.1.6（2026-12-24、未リリース）

| 条件 | 実測 |
|------|------|
| `#111` `-env VAR=VALUE` | ローカル: `-env FOO=bar cmd /c echo %FOO%` → `bar`、rc=0。リモート（昇格ワーカー経由、`\\127.0.0.1`）: `-env RS_ENV_TEST=ok123 -stdout ... cmd /c "echo %RS_ENV_TEST%"` → 出力ファイルに `ok123`、rc=0。空の変数名 `-env =bad` は `-2`。環境ブロックの上書き・大文字小文字無視・ソートと `Settings` の往復・不正データを単体テストで確認 |
| `#112` 入出力リダイレクト | ローカル: `-stdin in.txt -stdout out.txt cmd /c sort` → `out.txt` に `hello-in`、rc=0。`-stderr err.txt cmd /c "echo OOPS 1>&2"` → `err.txt` に `OOPS`、rc=0。存在しない stdin ファイルは `-2`。リモート（`\\127.0.0.1`）でも `-stdin`/`-stdout`/`-stderr` の同一経路が rc=0 でファイルへ反映されることを確認 |
| 共通検証 | `cargo build --release` 0 エラー 0 警告、`cargo clippy --all-targets -- -D warnings -W clippy::all` rc=0、`--no-default-features` clippy/test rc=0、`cargo test --release` 230 passed（no-default 155 passed）、`tests/diag.ps1` 44 pass、`tests/sweep.ps1` 12 pass、`tests/mcp.ps1 -NoExec` 52 pass、`tests/log.ps1` 26 pass |

### v1.1.5（2026-12-23）

| 条件 | 実測 |
|------|------|
| `#098` DuplicateHandle 失敗時 | `spawn_control_reader` が複製失敗で `DuplicateHandle` エラー（-7）を返し、スレッドを起動せず、非複製ハンドルを渡さない。サービスは終了コードを通知して self_cleanup 後に停止 |
| `#099` 接続待ち上限 | `connect_server_timeout`（60 秒）を `session::open` の制御/stdio 全接続に適用。`CancelSynchronousIo` で中断し、未接続パイプが 100ms でタイムアウトする単体テスト追加。`-d` 回帰テストも合格 |
| `#100` known.txt の置き場 | `\\host\C$\ProgramData\psexec_rs\known.txt` へ移動し、ディレクトリは `SYSTEM/Administrators` の OICI フルアクセス、ファイルは両者フルアクセスの保護 DACL を設定。旧 ADMIN$ 配下は無視 |
| `#101` 自己削除 `%` | `escape_cmd_percent` で `%` を `%%` に置換。`%TEMP%` を含むファイル名の `-c` 実行で正常動作と自己削除を確認（`tests/diag.ps1`） |
| `#102` host 文字種検証 | ASCII 英数字・`-`・`.`・`_`・`:` のみ許可。`\\host\share`・`host name`・`@file` 内の `host,other` を CLI で `-2`、MCP `run_json`/`tool_run` は不正ホストを実行前に拒否。`--allow-host` 照合は前後空白・先頭 `\\` 除去・小文字化の正規化後 |
| `#094` detached サービス後始末 | detach 経路の `wait_child` 後 `self_cleanup` と起動時 `mark_delete` により既に自己削除されることを実機確認（子生存中はサービス/exe あり、子終了後 10 秒で 0）。`tests/diag.ps1` に回帰テスト追加 |
| 共通検証 | `cargo build --release` 0 エラー 0 警告、`cargo clippy --all-targets -- -D warnings -W clippy::all` rc=0、`cargo test --release` 208 passed、`tests/diag.ps1` 44 pass |

### v1.1.4（2026-12-23）

| 条件 | 実測 |
|------|------|
| `#095` `admin_is_deny_only` SID 比較 | `GetLengthSid` で長さを確認してから `EqualSid` する `sid_equal` に変更。長さ不一致・NULL で false を返す単体テストを追加。`token.rs` の `from_raw_parts` は 2 箇所（groups 配列と旧 SID スライス）で、SID の長さ固定読みは当該 1 箇所のみ |
| `#096` MCP `results` 累積上限 | 8 MiB 超で以降の結果を保存せず `omitted_count` を返す `ResultsAccum` を追加。上限超過・省略件数の単体テストを追加。終了時の `cap_response` は維持 |
| `#097` `-c` 再利用ハッシュ照合 | 再利用分岐でサイズ一致でも SHA-256 を比較し、不一致なら `-f` と同様に再コピー＋info ログ。同サイズ破損ファイルを置く `tests/diag.ps1` 検証が合格（pass 42） |
| 共通検証 | `cargo build --release` 0 エラー 0 警告、`cargo clippy --all-targets -- -D warnings -W clippy::all` rc=0、`cargo test --release` 201 passed、`tests/diag.ps1` 42 pass |

### v1.1.3（2026-12-23）

| 条件 | 実測 |
|------|------|
| `#093` `--encoding auto` UTF-8 検出 | CP932 コンソールで UTF-8 の `日本語テスト` を CP932 に変換、CP932 は素通し、ASCII は素通し、チャンク分割・ASCII 後の不正・64KB 確定・UTF-8 BOM を単体テストで確認。`tests/diag.ps1` に UTF-8 ファイルの `cmd /c type` 検証を追加（pass 41） |
| clippy ブロッキング化（`#081`） | `cargo clippy --all-targets -- -D warnings -W clippy::all` が rc=0。CI も同コマンドで success |
| バグ監査の追加修正 | CLI オプション解釈前の出力のコンソール符号化、`Session::start` 早期エラーの解放、`probe_smb` の `WSACleanup`、制御リーダーの複製ハンドル、ユーザー例外の oom/timeout 誤分類、クライアントのパイプ接続失敗時のハンドル解放、MCP 結果の `take`。`cargo test --release` 199 passed、`tests/diag.ps1` 41 pass、`tests/sweep.ps1` 12 pass、`tests/mcp.ps1 -NoExec` 52 pass、`tests/log.ps1` 26 pass、clippy 0、fmt OK |
| TTY 7 項目（2026-12-23、v1.1.3 ソース、`C:\Temp\p063\ttyharness.exe`） | 全 7 項目合格: 既定バー / `encoding:"cp932"` / `--color=never` / `NO_PROGRESS=1` / `--no-progress` / Ctrl-C rc=-11・VT_AFTER=0 / 非 TTY / `--log-file` + `--log-level info`。追加で auto + CP932 コンソールの UTF-8 子出力も `日本語テスト` 表示を確認（`C:\Temp\p063\v113\summary.txt`） |

### v1.1.2（2026-12-23）

| 条件 | 実測 |
|------|------|
| `#081` clippy | 62 warning → 0。CI に非ブロッキング clippy ステップを追加（0 件確認後 `-D warnings` へ切替予定） |
| `#088` 再現可能ビルド | `/Brepro` により同一環境・同一ソースの再ビルドで SHA256 一致を確認 |
| `#062` リモート SCM | `-u` で SCM 接続を偽装。KAI-BALDUR に `-s` で到達し rc=0・サービス/exe 残骸 0 |
| `#064` 孤児 exe sweep | サービス exe 名を厳密判定し `-c` のアプリ転送を保護。`tests/sweep.ps1` ALL OK（pass 12） |
| `#091` バグ監査・修正 | 26 修正コミット。`cargo test --release` 192 passed、`tests/diag.ps1` 40 pass、`tests/sweep.ps1` 12 pass、`tests/mcp.ps1 -NoExec` 52 pass、`tests/log.ps1` 26 pass、clippy 0、fmt OK |
| TTY 7 項目（2026-12-23、v1.1.2 ビルド、`C:\Temp\p063\ttyharness.exe`） | 全 7 項目合格: 既定バー / `encoding:"cp932"` / `--color=never` / `NO_PROGRESS=1` / `--no-progress` / Ctrl-C rc=-11・VT_AFTER=0 / 非 TTY / `--log-file` + `--log-level info`（`C:\Temp\p063\v112\summary.txt`） |

### v1.1.1（2026-12-21）

| 条件 | 実測 |
|------|------|
| `#082` `cmd.exe` 固定 | `GetSystemDirectoryW` で `%SystemRoot%\System32\cmd.exe` のフルパスを取得して起動するよう変更（単体テスト追加）。`cargo build --release` 0 エラー 0 警告、`cargo test --release` 168 passed、`tests/diag.ps1` ALL OK（pass 37）、`tests/sweep.ps1` ALL OK（pass 10） |
| `#082` sweep 大小文字 | `sweep_candidates_raw` の `lpBinaryPathName` 判定を `to_ascii_lowercase()` に統一。`tests/sweep.ps1` ALL OK（pass 10） |
| `#082` `Zeroizing` 確認 | `-p@`: ファイル内容 `text` と 1 行目 `first` を `Zeroizing<String>` で保持し、`first` を返却。`PSEXEC_RS_PASSWORD`: `std::env::var` の結果を直ちに `Zeroizing::new(v)` に移して返却。どちらも返却経路は `Zeroizing`。環境変数自体はプロセス環境に残る（既知の制約）。`-p` の argv は plain String のまま（今回の確認対象外） |
| `scripts/sync_build.sh` 実行ビット | `chmod +x` をコミット（mode 100755）。`scripts/sync_build.sh` を直接実行してビルド成功 |
| `#077` 親監視 / `-d` 回帰 | サービス開始直後（`ConnectNamedPipe` の前）に `OpenProcess(SYNCHRONIZE)` で親を監視し、親終了で `0xE0000001` 終了。`-d` はクライアントが `-parent` を渡さない。`tests/diag.ps1` の `-d` テスト（クライアント終了後 10 秒超も子が生存）合格（pass 38）。soak 中のクライアント強制終了でサービスが 279ms で消滅、転送 exe は削除可能・残骸 0 |
| `#078` read_msg 上限 / 制御パイプ | `MAX_PAYLOAD` 超過で `DisconnectNamedPipe` + Err を返すよう変更。単体テストで `MAX_PAYLOAD+1` の Err/切断と 200KB メッセージの往復を確認（`cargo test --release` 170 passed）。制御パイプ（メッセージモード）のバッファを `MAX_PAYLOAD + 1024` に拡大 |
| `#079` OutputDebugStringW | 意図的に `session::open` を失敗（長すぎる `-pipe`）させ、DBWIN リスナーで `psexec_rs: session setup failed: CreateNamedPipeW: 指定されたパスが見つかりません。 (os error 3)` を捕捉。`session::start` 失敗・セルフ削除失敗・親監視終了にも 1 行出力 |
| バッチ 2 soak | `\\127.0.0.1` へ 24 回連続実行（default / `-s` / `-l` 混在）、全回 rc=0、各回および最終回で service 0 / remote exe 0 / pipe 0（`scripts/verify_clean.ps1` OK）。クライアント強制終了テスト: サービス消滅 279ms、exe 削除可能・残骸 0 |
| `#083` throw null / undefined | `throw null` は code `throw` / message `null` / value `null`、`throw undefined` は code `throw` / message `undefined` / value `"undefined"`（例外抽出失敗時のみ `oom`）。既存のメモリ上限テストの `oom` も維持 |
| `#084` opts 上限 1 MiB | `js_to_json` のシリアライズ結果が 1,048,576 バイト超で `too_large`（JS 側 catch 時も `e.code === "too_large"`）。上限未満は通過。逆方向 `json_to_js` は既存の `max_body` / `max_response` に委ね追加上限なし |
| `#085` 組み込み事前捕捉 | グローバル `JSON.stringify` / `JSON.parse` / `String` / `Object.freeze` / `TypeError` / `Error` を差し替えても `psexec.run`・`console.log`・TypeError・throw 抽出・`too_large` が正常。QuickJS 内部 JSON API と非書換プロパティ `__psexecIntrinsics` を使用 |
| `#086` pause_guard | `McpApi` の手動 pause/resume を廃止し、エンジン側の `Deadline::pause_guard()`（Drop で resume）で `psexec.run` / `runAll` / `hosts` を包む。80ms sleep のダミー API + 40ms JS 予算で、呼び出し中は予算停止・直後の有限ループで誤発火なしを確認。`cargo test --release` 175 passed、`tests/diag.ps1` ALL OK（pass 38） |
| `#087` mcp `--encoding` | `--encoding cp932 mcp --eval` と `mcp --encoding=cp932 --eval` の両方で rc=0・JSON 正常、不正値 `bogus` は rc=-2。`opts.encoding`（JS）> `--encoding`（CLI）> `auto` の 3 段を単体テストで固定。`psexec.hosts` 非適用、`--help` に MCP 節、`docs/MCP.md` に優先順位を明記 |
| `#080` `--allow-host` 警告 | 未指定: `mcp --eval` の stderr に 1 行警告、stdout JSON の `return` は 3 で一致。`--allow-host *` 明示時は stderr 空。`cargo test --release` 177 passed、`tests/diag.ps1` ALL OK（pass 40） |
| `#082` 脅威モデル | `docs/THREAT_MODEL.md` を追加（資産・境界・認証の有無・成立しない攻撃・前提のリスク・将来の改善。クライアントがサーバを認証しないことを制約として明記） |
| TTY 7 項目（2026-12-22、v1.1.1 `ef1b75f` ビルド、`C:\Temp\p063\ttyharness.exe` で実 conhost を自動採取） | (1) 既定バー: バー描画、`done ok=2 fail=0`、rc=0、VT_AFTER=0、終了後バー残なし。(2) `encoding: "cp932"` 子出力: `日本語テスト` 正常、バー描画、`done ok=2 fail=0`、rc=0、VT_AFTER=0。(3) `--color=never`: `日本語テスト` 正常、バー描画、`done ok=2 fail=0`、rc=0、VT_AFTER=0。(4a) `NO_PROGRESS=1` / (4b) `--no-progress`: バー 0 回、rc=0、結果 ok=2。(5) Ctrl-C: rc=-11、バー消去、`done ok=0 fail=2`、VT_AFTER=0。(6) 非 TTY: stdout JSON ok=2、stderr は `--allow-host` 警告 1 行のみでバーなし、rc=0。(7) `--log-file` + `--log-level info`: バー描画、`done ok=2 fail=0`、rc=0、VT_AFTER=0、`tty.log` は UTF-8 6 行 |

### v1.1.0（2026-12-18）

| 条件 | 実測 |
|------|------|
| `-l -i cmd /c whoami /groups`（`\\127.0.0.1`、K25099 の昇格ワーカー経由、21:5x） | rc=0、`BUILTIN\Administrators` は「拒否のみに使用するグループ」（deny-only）、`Mandatory Label\Low Mandatory Level`、警告なし（検査を `-l` 全体に広げても誤警告なし） |
| `-l -s cmd /c whoami /groups`（同上） | rc=0、`nt authority\system`、Administrators は有効だが `-l -s` は SYSTEM 起動のため検査対象外（警告なし） |
| `-l -i` の警告分岐（Administrators が有効のまま残る昇格済みコンソール） | **未再現**（この環境のコンソールセッショントークンは `WTSQueryUserToken` でフィルタ済みのため Administrators は deny-only）。`tests/diag.ps1` は admin 行が deny-only なら警告なし、非 deny-only なら警告ありを判定する条件付きテスト。 |
| 既存 SMB セッション（`net use \\127.0.0.1\IPC$`、現在の identity）ありで `-u KAICO\DCADMIN03 -p <redacted> cmd /c whoami`（#076 修正前） | rc=-6（`StartServiceW` 1069）。`WNetAddConnection2W` の 1219 を成功扱いにして既存セッションのまま先へ進み、後段のサービスログオン失敗になっていた（黙殺を確認） |
| 同上（#076 修正後） | rc=-12、stderr に `既存の SMB セッションが別の資格情報で張られています (1219)。` と `net use \\127.0.0.1\IPC$ /delete してから再実行してください。`。既存の `net use` は残り、テスト後に手動 delete が成功（自動切断されない） |
| `-u` なしで同上（`cmd /c whoami`） | rc=0、`kaico\hiroki.kogarumai`（既存セッションの identity で実行、従来どおり成功扱い） |
| `tests/diag.ps1` | ALL OK（pass 37、`-l -i` の deny-only 検査と非昇格コンソールの誤警告なしを含む） |
| TTY 7 項目（2026-12-18 23:0x、実 conhost に `AttachConsole` して画面バッファとコンソールモードを自動採取。手入力の目視ではなく自動検証） | (1) 既定バー: 78 回描画→消去、`done ok=2 fail=0`、rc=0、VT_AFTER=0。(2) `encoding: "cp932"` 子出力: `日本語テスト` 正常、バー描画正常、`done ok=2 fail=0`、rc=0。(3) `--color=never`: バー描画、終了後 VT_AFTER=0（復帰）、rc=0。(4a) `NO_PROGRESS=1` / (4b) `--no-progress`: バー 0 回、rc=0、結果 ok=2。(5) Ctrl-C: rc=-11（raw 4294967285）、バー消去、`done ok=0 fail=2`、VT_AFTER=0（修正後）。(6) 非 TTY（`2>&1 | Out-String` 相当）: stderr 0 バイト、バー無し、rc=0、結果 ok=2。(7) `--log-file` + `--log-level info`: バー正常、`done ok=2 fail=0`、`tty.log` は UTF-8 6 行。補助: `--log-level info`（ログ stderr）でログ行とバーの併走・再描画を確認 |
| `--help` / 未実装フラグ警告（#074、`C:\Temp\psexec_rs-build\target\release\psexec_rs.exe`） | `cargo test --release` 167 passed（HELP_OPTIONS とパーサ受理・実行時警告の一致を検証）。実機 `--help` で `-ntlm` / `-k / -kerberos` / `-env` / `-killhung` / `-sdname` / `-rpath` / `-stdin` / `-stdout` / `-stderr` に `(未実装)`、`-e / -noprofile` と `-realtime` の正しい表記、`-n` 既定 30 秒を確認。`-ntlm` / `-killhung` / `-stdout` / `-k` の実行で `[!] <flag>: 未実装（無視されます）` を確認 |

### v0.4.0（2026-12-14、DC 復旧後）

DC（`DC01`）復旧後に実施。`#003`（`host: "*"`）と 1.0.0 の条件 2 を実測した。

| 条件 | 実測 |
|------|------|
| `psexec.hosts()` | **659 台**、`partial:false`、`enumError:null`、`n === total`、ソート済み・重複 0・`\\` なし・自ホスト含む |
| `psexec.hosts({limit:2})` | `hosts.length=2`、`truncated:true`、`total:659` |
| MCP `host:"*"` + `timeout_sec:45` | 打ち切り（v0.4.0-5a 以降は `exit_code=-14`。当時は `-10`）、`duration_ms=45051`、`[*] 659 台` 行・`=== HOST ===` 6 件・打ち切り注記、MCP は rc=0 で生存 |
| 打ち切り後の残骸 | service / remote exe / pipe なし（`verify_clean` OK） |
| 条件 2: `-s -i -d charmap.exe`（`\\K25260`） | rc=0、`tasklist` で **Session# 1 / Console**（`qwinsta` の console 1 と一致） |
| 条件 2: `-l whoami /groups`（`\\K25100`） | rc=0、`[info] -l: セッションユーザーのフィルタ済みトークンを使用します`、Administrators が **deny-only**、Low 整合性 |
| `-l`（`\\ANDROMEDA`、ログオンユーザー無し） | 警告 1 行 + セッション 0 で rc=0（v0.4.0-6 で `-9` を修正） |
| `-l`（`\\K25280`、組込 Administrator のコンソールログオン = **Default** 枝） | rc=0、`[info]` なし、警告 1 行（`[!] -l: セッションユーザーのトークンが昇格済みのため Administrators は deny-only になりません…`）、`BUILTIN\Administrators` は有効のまま、Low 整合性、`whoami /priv` は `SeChangeNotifyPrivilege` のみ有効 |
| `test_e2e.ps1` + `verify_clean.ps1` | ALL OK（`E2E_EXIT=0`） |

### v0.3.5（2026-12-13）

読み取り専用コードレビューの所見を反映した安定化。

| 条件 | 実測 |
|------|------|
| `-s -l` | session 0、`nt authority\system`（適応方式は `-s` 未指定に限る） |
| `-l` | コンソールセッションで Administrators が deny-only（維持） |
| MCP で 100MB を出力 | 本文 4194414 バイト（約 4MB）+ 注記、MCP は rc=0 で正常終了 |
| `--parallel 4` + Ctrl-C | 全ホスト `-11`、残留 0（ハンドラ 1 回登録でも停止する） |
| `test_e2e.ps1` + `verify_clean.ps1` | ALL OK（`E2E_EXIT=0`） |

### v0.3.4（2026-12-13）

`-l` 単独をコンソールセッションへ寄せる適応方式にした（v0.3.4-1）。`\\127.0.0.1` で実測。

| 条件 | 結果 |
|------|------|
| `-l cmd /c whoami` | rc=0、`DOMAIN\user`（コンソールユーザー） |
| `-l cmd /c whoami /groups` | Administrators「拒否のみに使用するグループ」（deny-only）、`Mandatory Label\Low Mandatory Level`（S-1-16-4096） |
| `-l cmd /c whoami /priv` | SeChangeNotifyPrivilege のみ（1 件） |
| `-l -i` | rc=0（v1.1.0 で `whoami /groups` 実測: Administrators は deny-only、警告なし。#075） |
| `-l -s` | 制限 SYSTEM（`nt authority\system`） |
| コンソールセッション無し | 未実測（セッション 0 + `DISABLE_MAX_PRIVILEGE` のみ + 警告 1 行の経路） |

v0.3.3-3 の DACL 付与（呼び出し元を偽装したままだと `SetSecurityInfo` が静かに失敗し得る）は、v0.3.4-1 で受け入れを満たしたため試行せず打ち切った。子が `0xC0000142` で落ちたときは `-i` 併用のヒントを出す（v0.3.4-2）。

### v0.3.3（2026-12-13）

#### 優先度（v0.3.3-1）

| 指定 | 子（powershell 直下）BasePriority | cmd 本体 PriorityClass |
|------|------|------|
| `-low` | 4 | Idle |
| `-belownormal` | 6 | BelowNormal |
| `-abovenormal` | 10 | AboveNormal |
| `-high` | 13 | High |
| `-realtime` | 24 | RealTime |

v0.3.2 の「子が Normal のまま」は `cmd` の孫 powershell を測った計測ミス。子には正しく設定される（回帰ではない）。サービス起動時に `SeIncreaseBasePriorityPrivilege` を有効化した（付与されていなければ無視）。

#### `-background`（v0.3.3-2）

| 指定 | メモリ優先度 | CPU |
|------|------|------|
| なし | 5 (Normal) | Normal |
| `-low` | 5 (Normal) | Idle |
| `-background` | 2 (Low) | Idle |

I/O 優先度は ntdll 直呼び（`NtSetInformationProcess` の `ProcessIoPriority` = Very Low、失敗は無視）。

#### `-l` の deny-only（v0.3.3-3、未達）

`CreateRestrictedToken` を `DISABLE_MAX_PRIVILEGE | LUA_TOKEN` にし、`GetProcessWindowStation` / `GetThreadDesktop` の DACL に呼び出し元のログオン SID を `WINSTA_ALL_ACCESS` / `DESKTOP_ALL_ACCESS` で足し、非対話ではセッション 0 に固定して試したが、**非対話の呼び出し元（ネットワークログオン）トークンでは子が `0xC0000142`** のままだった。`-s -l`（SYSTEM）と `-i -l`（セッションユーザー）は deny-only で動作する。v0.3.2 と同じく `DISABLE_MAX_PRIVILEGE` のみに戻した（`docs/TROUBLESHOOTING.md`）。

#### sweep の回帰と親 PID 再利用（v0.3.3-4 / -5）

`test_e2e.ps1` + `verify_clean.ps1` を現行ビルドで再実行し、**ALL OK**（`E2E_EXIT=0`、service/exe/pipe なし）。sweep 復活後も回帰なし。

| 条件 | 結果 |
|------|------|
| 親 PID が生存（PID 再利用で別プロセスに割当済みを模擬） | サービスを温存（誤削除しない） |
| 親 PID が死亡（3999999） | 孤児を削除 |

### v0.3.2（2026-12-13）

| 条件 | 結果 |
|------|------|
| `-i`（既定）で子の SessionId | 1（コンソール）。`-i 1` も 1。`-i 99` は `-2` |
| `-r mysvc cmd /c whoami` | 稼働中 `sc qc mysvc` の binPath が `"C:\WINDOWS\psexec_rs_<hex>.exe" -service -name mysvc ...`、終了後に消滅 |
| `-r` 既存同名 | `-6`、既存サービスは無傷（メッセージに `-r` のヒント） |
| `-r mysvc -d` | 稼働継続、子の終了後に自己削除 |
| `-r` の不正値（`a\b` / `a/b` / 257 文字） | `-2` |
| `-h` のみ（昇格済み） | 警告なしで通常動作 |
| `-s -h` | 警告 1 行（SYSTEM）、成功 |
| `-i` vs `-h -i` の `whoami /groups` | `-i` は Administrators「deny only」→ `-h -i` は有効（リンク先トークンに切替） |
| `-h -l` | `-l` を優先（警告 1 行）、Low 整合性 |
| `-l cmd /c whoami /groups` | Low 整合性（S-1-16-4096）、特権 1 件（SeChangeNotifyPrivilege のみ）、`whoami` 成功 |
| `-l -s` | 制限 SYSTEM |
| `-background cmd /c whoami` | rc=0、警告なし、子は Idle 優先度 |
| `-background -high` | `-2` |
| `-accepteula` / `-accepteula` x2 | 成功 |
| sweep: detach 稼働中 | sweep しても消えない |
| sweep: 孤児（親 PID 死亡） | 削除される |
| sweep: 他製品のサービス | 触らない |
| sweep: 親 PID 生存の自サービス | 残す |

`-l` の Administrators deny-only（`LUA_TOKEN` / `SidsToDisable`）は、非対話の呼び出し元トークンで子が `0xC0000142` になるため使わない（`docs/TROUBLESHOOTING.md`）。`-h -u` の実測は資格情報が無く未実施（`-h -i` でリンク先トークン経路を確認）。`-background` は `PROCESS_MODE_BACKGROUND_BEGIN` が他プロセスに設定できない（`ERROR_INVALID_PARAMETER`）ため IDLE 優先度で代替した。

**訂正（v0.3.3-1）**: v0.3.2 で「`-high` / `-realtime` / `-abovenormal` は子が Normal のまま」と記録したが、これは `cmd` の孫 powershell を測った**計測アーティファクト**だった。子プロセス（powershell 直下）は `-low`=4 / `-belownormal`=6 / `-abovenormal`=10 / `-high`=13 / `-realtime`=24、`cmd` 本体も Idle/AboveNormal/High/RealTime と**正しく設定される**（回帰ではない）。

### v0.3.1（2026-12-13）

| 条件 | 結果 |
|------|------|
| ローカル `--dry-run cmd /c echo ...` | rc=0、`mode: ローカル実行…` と計画を表示。マーカーは `command_line:` のみで実行されない |
| `-p@d <file>` + 2 ホスト | rc=0、両ホストが実行、ファイルは終了後に存在しない（読み取り・削除は 1 回） |
| `-u nosuchuser -p@d <file>` + 2 ホスト | rc=`-12`（両ホスト）、プロンプト待ちでハングしない、ファイルは存在しない |
| `--parallel 4` で 12MB を出力（2 ホスト） | 出力長 8388710 バイト（約 2 × 4MB）、`[... truncated N bytes]` が 2 件、他ホストも 3.6 秒で完了 |
| `-c -f` + `PSEXEC_RS_TRACE=1` | trace に `copy-app-hash`（ローカル SHA-256 は 1 回計算） |

### 出力の符号化の自動判定（v0.3.0-1、2026-12-13）

子の stdout / stderr を別々に判定する。`\\127.0.0.1` で実測。

| 条件 | 結果 |
|------|------|
| `cmd /c "chcp 65001 >nul & echo 日本語"`（UTF-8） | UTF-8 と判定、日本語が正しい、U+FFFD なし |
| `ipconfig`（CP932） | CP932 と判定、UTF-8 で正しい |
| `dir`（日本語ファイル名、CP932） | 正しい |
| 200 行の日本語（CP932） | 200 行、文字落ちなし、U+FFFD なし |
| 同一ストリームで ASCII → CP932 | ASCII は即時、切替後も正しい |
| `--encoding raw` で exe を `type` | バイナリ無傷 |
| `--encoding cp932` を UTF-8 出力に強制 | auto と異なる（上書きが効く） |
| `dotnet --info`（UTF-8） | 化けない |
| `winget list` | App Execution Alias のため `-9`（起動不可。環境の制約） |

単体テスト（`src/encoding.rs`）: `Undecided` の保留、UTF-8→CP932 切替、BOM 除去、1 バイトずつの持ち越し、stdout/stderr の独立判定。

### 昇格チェック（v0.3.0-2、2026-12-13）

| 条件 | 結果 |
|------|------|
| 非昇格 + `\\127.0.0.1 cmd /c whoami` | `-13`、trace に connect なし |
| 非昇格 + `-s`（ローカル） | `-13` |
| 非昇格 + ローカル（`-s`/`-i` なし） | 実行（昇格不要） |
| 非昇格 + `cred list` | 0 |

### `-c` の完全性検査（v0.3.0-3、2026-12-13）

| 条件 | 結果 |
|------|------|
| 新規コピー | trace に `copy-app-hash`、実行成功 |
| 再利用（同名あり） | trace に `copy-app-size`、`(reused)` |
| 再利用でサイズ不一致（リモートを切り詰め） | `-8`、`size mismatch (reuse): 100001 != 339968`、残留 0 |

SHA-256 は単体テスト（`sha256_of_known_bytes`）で担保。ハッシュ不一致は決定的に再現できないため未実測（サイズ不一致と同じ削除・`-8` 経路）。

### `--dry-run`（v0.3.0-5、2026-12-13）

- 非昇格 + `--dry-run -s -a 1 -c C:\Temp\tool.exe` → rc=0、`Get-Service` に増加なし、計画を表示
- MCP の `dry_run` → `isError` なし、本文に計画
- オプションは app より前に置く（PsExec 互換）

### `--parallel N`（v0.3.0-6、2026-12-13）

| 条件 | 結果 |
|------|------|
| 4 ホスト（1 つ不正）+ `--parallel 4` | rc=`-5`、4 ブロック、残留 0 |
| 直列 4 ホスト / `--parallel 4` の所要 | 4.7 秒 / 2.3 秒（約 1 ホスト分） |
| `--parallel 99` | 16 にクランプし警告 |
| `--parallel 1` | 直列と同一出力 |
| `--parallel 4` + Ctrl-C（`ping -n 60`） | 全ホストが `-11`、残留 0 |
| `--parallel 4 --dry-run` | rc=0、ホストを順に表示 |

### MCP（`tests/mcp.ps1`、2026-12-11）

昇格実行: `ALL OK (pass 9)`（`psexec_run` を含む）。非昇格実行: `ALL OK (pass 9)`（`psexec_run` と昇格メッセージ以外のケースは skip）。`-NoExec` も `ALL OK (pass 9)`。

| ケース | 期待 | 結果 |
|--------|------|------|
| `initialize` | `protocolVersion` を返す | ok |
| `tools/list` | 2 ツール | ok |
| 通知（`notifications/initialized`） | 応答しない | ok |
| 未知ツール | `isError` | ok |
| 未知メソッド | `-32601` | ok |
| 壊れた JSON | `-32700`、`id: null` | ok |
| `--allow-host` 不一致 | `isError`（実行しない） | ok |
| `psexec_run`（`\\127.0.0.1`） | `exit_code=0` | ok |
| 非昇格の `psexec_run` | 子を起動せず `isError`＋昇格メッセージ | ok |
| stdout | 全行 JSON（汚染なし） | ok |

追加で実測した項目:

| 項目 | 期待 | 結果 |
|------|------|------|
| 非昇格の起動 | stderr 1 行、`instructions` 先頭に `【昇格が必要】`、`psexec_run` は `isError` | ok |
| stdin EOF（実行中に切断） | 5 秒以内に `psexec_rs` が消える | ok（0.25 秒、残 0） |
| `args: ["-s"]` | アプリ引数（`echo` で `-s` が出る） | ok |
| `host: "127.0.0.1 -s"` | 1 要素のまま（オプションに分割されない） | 単体テストで確認 |
| `password` 経路 | `%LOCALAPPDATA%\Temp` に作成、所有者のみ ACL、残骸なし | ok（単体テスト＋実行後 0 件） |
| 出力上限 | 4MB で切り詰め | 実測（v0.3.5-1） |

### Ctrl-C（`-11`、2026-12-11）

`CTRL_BREAK_EVENT` を新しいプロセスグループに送出して実測（コンソールの Ctrl-C と同じハンドラに入る）。

- `\\127.0.0.1 -n 3 cmd /c ping -n 60 127.0.0.1` を起動し、5 秒後に送出
- 終了コード: `raw=4294967285`（= `-11`）
- 残留: `service: none / remote exe: none / pipe: none`

### 認証失敗（`-12`、2026-12-11 再確認）

| 経路 | 結果 |
|------|------|
| `-u` + 不正パスワード（`WNetAddConnection2` 1326） | `-12` |
| `--profile` が存在しない | `-12` |

### 基本（`scripts/test_e2e.ps1`）

`\\localhost` に対して実行し、すべて `ok`（`ALL OK` / `E2E_EXIT=0`）。残留チェック `scripts/verify_clean.ps1` も `service: none / remote exe: none / pipe: none`。

| ケース | 期待 | 結果 |
|--------|------|------|
| `-s` | `NT AUTHORITY\SYSTEM` で実行 | ok |
| 通常（現在ユーザー） | 実行 | ok |
| `-t 2`（タイムアウト） | `-10` | ok |
| `-w C:\Windows` | 作業ディレクトリ反映 | ok |
| `-d -s` | 切り離し起動 | ok |
| 不正 exe | `-9` | ok |
| `-c`（転送して実行） | 0、転送ファイルが残らない | ok |
| `-i`（アクティブセッション） | 起動 | ok |

### 別ホスト（実機、2026-12-11）

| 項目 | 結果 |
|------|------|
| `\\ANDROMEDA cmd /c whoami`（Windows Server 2019, 10.0.17763） | `DOMAIN\user`、rc=0、残骸 0 |
| 実行時間（初回） | 約 24 秒（対象機の AV が転送 exe をスキャンするため。回帰の基準） |
| 実行時間（定常） | `total` 約 0.7 秒（`PSEXEC_RS_TRACE=1` で計測。固定待ちなし） |
| 誤パスワード（`-u` + 誤 `-p`） | `-12`（約 1 秒）、残骸 0 |
| `-n 2` × 到達不能ホスト（別サブネット） | `-5`（約 3 秒）で打ち切り |
| 到達不能ホスト複数（別サブネット） | いずれも `-5`、残骸 0 |

### `-a`（CPU アフィニティ）

| 指定 | 子の AFFINITY | 結果 |
|------|------|------|
| なし | 4194303（全 22 CPU） | ok |
| `-a 1` | 1 | ok |
| `-a 2,3` | 6 | ok |
| `-a 1-3` | 7 | ok |
| `-a 1,3-4` | 13 | ok |
| `-a 0` | `-2` | ok |
| `-a 30` / `-a 23`（CPU 数超え） | 警告を stderr に出して全 CPU で続行 | ok |
| `-a 1 -i` | 1 | ok |

### 優先度

| 指定 | 子の PRIORITY | 結果 |
|------|------|------|
| なし | Normal | ok |
| `-low` | Idle | ok |
| `-high` | High | ok |
| `-belownormal` | BelowNormal | ok |
| `-a 1 -low` | Idle かつ AFFINITY=1 | ok |

### `-x`（Winlogon デスクトップ）

| 指定 | 結果 |
|------|------|
| `-x` 単独（`-s` なし） | `-2`（`-x requires -s`） |
| `-s -x` | セッション 0、DESKTOP=Winlogon、`-i` 無しの警告あり |
| `-s -i -x` | セッション 2、DESKTOP=Winlogon、警告なし |
| `-s -i`（`-x` なし） | セッション 2、DESKTOP=Default |
| `-s -i -x -d charmap.exe` | セッション 2 で起動、残留 0 |

`-s` は `-i` と併用しても無視されず、対象セッションの SYSTEM トークンで起動する（Default デスクトップ）。`-i` 単体はセッションユーザーのトークン。`-x` 併用時は Winlogon デスクトップに置く（v0.2.3 で `-s` 無視の警告を削除）。

#### `-s -i` のトークンとデスクトップ（2026-12-13）

| 起動 | 実行者 | デスクトップ | 警告 |
|------|------|------|------|
| `-s -i cmd /c whoami` | `NT AUTHORITY\SYSTEM` | Default | なし |
| `-i cmd /c whoami` | セッションユーザー | Default | なし |
| `-s -i -d charmap.exe` | SYSTEM | Default（charmap のウィンドウ 5 個） | なし |
| `-s -i -x -d charmap.exe` | SYSTEM | Winlogon（charmap のウィンドウ 7 個） | なし |

各ケース残留 0。デスクトップは前掲と同じ列挙手法で判定（ウィンドウ数は生成タイミングで 5〜7 に変わる。判定はデスクトップで行う）。

#### `-x` + `-i` のデスクトップ判定（2026-12-13）

画面の目視の代わりに、charmap のウィンドウが生成されたデスクトップを `EnumDesktopWindows` で列挙して判定した。SYSTEM で Winlogon 側に置いた列挙プロセス（`-s -i -x`）から、現在のデスクトップ（Winlogon）と `Default` の両方を数える。

| 起動 | Winlogon 上の charmap ウィンドウ | Default 上の charmap ウィンドウ | 判定 |
|------|------|------|------|
| `-s -i -x -d charmap.exe` | 7（`#32770` ほか） | 0 | ログオン画面側 |
| `-s -i -d charmap.exe` | 0 | 7（`#32770` ほか） | デスクトップ側 |

両ケースとも残留チェックは `service: none / remote exe: none / pipe: none`。

### 複数ホスト

| 指定 | 結果 |
|------|------|
| `\\127.0.0.1,127.0.0.1` | 2 回実行、終了コード 0 |
| `@file`（有効 2 行＋空行＋`#` 行） | 空行・`#` を無視して 2 回実行、0 |
| `@file`（有効 2 行＋不正ホスト 1 行） | 有効 2 件は実行、終了コード非 0 |

### `\\*`（全ホスト列挙）

| 項目 | 結果 |
|------|------|
| 台数 | 658 台（生 681 から無効アカウント 23 件を除外） |
| 一覧 | 昇順・重複排除、末尾 `$` を除去 |
| 300 台超 | 強い警告（`-n` 必須の旨）を stderr に出力 |
| 実行継続 | 到達不能・アクセス拒否を出しつつ継続 |
| 列挙失敗時 | `-2`（メッセージ明示） |
| 打ち切り後の残骸 | svc=0 / exe=0 |

### `-n`（TCP 445 事前プローブ）

| 指定 | 結果 |
|------|------|
| `-n 2` × `127.0.0.1` | 0（1.5 秒） |
| `-n 0` | `-2` |
| `-n 2` × 不正ホスト名 | `-5`（0.3 秒） |
| `-n 2` × 別サブネットの到達不能ホスト | `-5`（約 3 秒）＝ **timeout 分岐が動作** |

### `-c` 転送ファイルの掃除（1 時間超）

| 条件 | 結果 |
|------|------|
| 2 時間前の `psexec_rs_*_*` | 削除（`[*] 古い転送ファイルを N 個削除`） |
| 現在のもの | 残る |
| 読み取り専用 | 削除失敗を無視、実行は成功 |
| 対象 0 個 | 無言 |

### `PendingFileRenameOperations` の選択掃除

| 条件 | 結果 |
|------|------|
| 存在しない自ツールの削除ペア | 除去 |
| 存在する自ツールのペア | 残る |
| 他製品のペア | 残る、順序も不変 |
| 実運用値 | 自ツール 184 件 → 1 件（他製品 117 件は保持） |

### 履歴・リポジトリ

- `git filter-repo` で `target/`（1776 ファイル）を全コミットから除去、作者を 1 人に統一
- 実環境の値（ドメイン・ユーザー名）を履歴から匿名化
- `.git` 1.3M、`git status` クリーン、Contributors 1 人

## 未検証

| 項目 | 理由 |
|------|------|
| Store アプリ版 `notepad` / `calc` の `-i` 起動 | AppModel 経由の起動は未対応（仕様） |
| ワークグループ環境での `\\*` | 検証機がドメイン参加のため |
| `-u` + 有効パスワードでの接続比較 | 検証用の資格情報が無い |
| x86 の対象機 | x64 のみ対応（仕様） |
| コード署名 | 信頼された証明書が無いため未署名。証明書を調達したら `signtool sign` で署名し、SmartScreen の警告が消えることを確認する |
| `WNetAddConnection2W` の 53（共有なし）→ `-4` | 実装済みだが、`ADMIN$` を無効化したホストが無く経路未達（`-w` の代替は子の cwd 失敗で `-9` になり別経路） |
