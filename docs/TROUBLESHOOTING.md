# トラブルシューティング

症状と対処の一覧。

## AutoRun（Clink 等）が出力を汚す

- 症状: `cmd /c ...` の出力に `Unable to inject Clink` など AutoRun 由来の行が混ざる
- 対処: `cmd /d /c ...` を使う（`/d` で AutoRun を無効化する）

## Store アプリ版の notepad / calc が `-i` でも起動しない

- 症状: `-i notepad.exe` が終了コード 0 を返すのにウィンドウが出ない
- 原因: この Windows の notepad / calc は Store アプリ版で、`CreateProcessAsUserW` では起動しない（AppModel 経由の起動が要る）
- 対処1: 古典 Win32 の exe（`charmap.exe`、`mspaint.exe`、`winver.exe` など）を使う
- 対処2: `explorer.exe` に `shell:AppsFolder\<AUMID>` を渡して起動する

Store アプリは AUMID（Application User Model ID）で起動します。AUMID は対象機で次を実行して調べます（`メモ帳` の部分はアプリ名の一部）。

```powershell
Get-StartApps | Where-Object Name -match 'メモ帳'
```

得た AUMID を `shell:AppsFolder\` に付けて `explorer.exe` に渡します。

```bat
psexec_rs \\host -s -i -d explorer.exe "shell:AppsFolder\Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"
```

- `-i` と `-d` が必須です。`shell:` はセッション内で解決されるため、`-i` が無いと起動しません。`-d` は explorer が即座に戻るためです
- AUMID はアプリとバージョンで異なります。必ず対象機で `Get-StartApps` で確認してください
- 古典 Win32 アプリは従来どおり直接指定します（`-i notepad.exe` ではなく `-i charmap.exe` 等）

## `-i` は `-u` のユーザーでは動かない

- 症状: `-i -u <user>` で子がコンソールユーザーとして動かない、または想定と違うユーザーになる
- 原因: `-i` は**コンソールユーザーのトークン**（`WTSQueryUserToken`）で起動する。`-u` は ADMIN$ 接続にだけ使う。サービスは `-i` のとき LocalSystem 固定
- 対処: `-i` で特定ユーザーとして動かしたい場合は、そのユーザーがコンソール/RDP にログオンしている必要がある

## `-c` で更新したはずのファイルが古いまま

- 症状: `-c` で転送したアプリが、リモートに残っていた古い版のまま実行される
- 原因: `-c` の既定は「リモートに同名があれば再利用」する（PsExec と同じ）
- 対処: 更新するなら `-v`（ローカルの方が新しいときだけコピー）か `-f`（常に上書き）を使う

## 強制終了したクライアントの exe が残る

- 症状: クライアントを強制終了すると、`C:\Windows\psexec_rs_*.exe` が残ることがある
- 原因: 実行中の exe は自己削除できず、再起動時の削除（`PendingFileRenameOperations`）に回される
- 対処: 再起動すれば消える。すぐ消したい場合は手動で `del /f /q C:\Windows\psexec_rs_*.exe`
- 自動回収: 次回実行時の sweep が `known.txt` に載る孤児 exe（同名サービスなし・リモート作成時刻が 60 秒以上前＝転送から 60 秒超）を削除し、known 行も落とす。60 秒未満または削除失敗時は exe と行の両方を残す（半端な掃除をしない）。Guard の exe 削除は 100 / 300 / 700ms で 3 回再試行し、全滅時のみ warn を出す（既に無い場合は warn なし）

## 非昇格で実行したとき

- 症状: 起動直後に `[!] 管理者権限で実行してください` を出して終了コード `-1` で終わる
- 原因: ADMIN$ への書き込みと SCM 接続に管理者権限が要る
- 対処: 管理者権限（昇格したコマンドプロンプト / PowerShell）で実行する

## `\\*` が `-2` になる

- 症状: `psexec_rs \\* cmd /c whoami` が `-2` で終わり、`[*]` の台数行が出ない。MCP の `psexec_list_hosts` も `列挙できませんでした` を返す
- 原因: ドメインの DC に到達できず、コンピュータアカウントを列挙できない。`DsGetDcNameW` が `ERROR_NO_SUCH_DOMAIN`（1355）を返す状態で、DNS の `_ldap._tcp.dc._msdcs.<domain>`（SRV）も引けていない
- 確認:
  ```bat
  nltest /dsgetdc:<domain>
  :: Status = 1355 0x54b ERROR_NO_SUCH_DOMAIN なら DC 不達
  ```
- 対処: ネットワークと DC の稼働を確認し、復旧後に再試行する。列挙は DC の SAM を引くため、Computer Browser が無くても DC が要る
- 注記: ワークグループ環境でも同じ `-2` になる（`\\*` はドメイン参加時のみ）

## 実行が遅い

`PSEXEC_RS_TRACE=1` を設定すると、段階ごとの所要ミリ秒が stderr に出ます。どの段が重いか特定してから報告してください。

```
[trace] stage=copy ms=190
[trace] stage=relay ms=51 total=722
```

sweep（古い転送ファイルと孤児サービスの掃除）は `connect` 後にスレッドで開始され、`copy` / `svc-create` と並行します。trace では `stage=orphans-start` の後に `stage=copy` / `stage=svc-create`、その後に `stage=orphans-join ms=... sweep_ms=...` が出ます（join は `svc-start` の直前）。`sweep_ms` は sweep スレッド自身の実行時間（join 待ちを含まない）です。sweep の候補は `psexec_rs_` プレフィックス・`\\host\<SystemDrive>$\ProgramData\psexec_rs\known.txt`（通常 `C$\ProgramData\psexec_rs\known.txt`、リモートの `%ProgramData%\psexec_rs\known.txt`）・`-r` 名だけで、候補以外は `QueryServiceConfigW` を呼びません。sweep が失敗しても実行は続き、`orphans-join` の行に `failed` が付きます。

初回の実行だけ 20 秒以上かかることがあります。対象機の AV が転送した exe をスキャンするためで、2 回目以降は 1 秒未満になります。

配布先（例: `C:\ProgramData\psexec_rs\psexec_rs.exe`）へコピーした直後は、AV（Apex One 等）のスキャン中のため起動が一時的に「アクセスが拒否されました」になることがあります。スキャン完了を待つか、別名でコピーしてから差し替えてください。

## 出力の日本語が化けて見える

- 症状: 出力を PowerShell の `Get-Content` で読むと `NVIDIA HD オーチE...` のように化ける
- 原因: **受け側の読み方と出力の符号化**。`--encoding auto` はコンソール出力 CP が 65001 以外でも、ASCII を素通ししつつ最初の非 ASCII バイトから strict に UTF-8 を検証する。妥当なマルチバイトなら UTF-8 として復号しコンソール CP に再符号化する（CP932 コンソールなら CP932 バイト列になる）。不正ならコンソール CP のまま素通しする（CP932 コンソールでは CP932 素通し）。65001 のとき（およびコンソール無しのパイプ）は従来どおり sniff し、CP932 なら UTF-8 に変換する。`Get-Content` は既定で ANSI（日本語環境では CP932）として読むため、UTF-8 のバイト列を CP932 として読むと化ける。出力そのものは壊れていない
- 確認: 出力をファイルへリダイレクトし、`[IO.File]::ReadAllBytes` で見ると U+FFFD は 0 件。UTF-8 出力なら `Get-Content <file> -Encoding UTF8`、CP932 出力なら既定（ANSI）で読むと `30aa 30fc 30c7 30a3 30aa`（オーディオ）になる
- 対処: 出力の符号化に合わせて読む（UTF-8 なら `Get-Content -Encoding UTF8`、CP932 なら既定の ANSI）。パイプで UTF-8 を受けたい場合は CP 65001 のコンソールで実行するか、`[Console]::OutputEncoding` を UTF-8 にした環境で確認する
- 自動判定そのもの: `--encoding auto` はストリームごとに判定を固定する。CP 65001 以外でも最初の非 ASCII バイトで UTF-8 妥当性を検査し、妥当なら UTF-8 からコンソール CP へ再符号化、不正ならコンソール CP のまま素通しする。判定できないまま 64KB を超えた場合はその時点で確定する。`cmd /c type <UTF-8 のファイル>` は UTF-8 と判定してコンソール CP に変換し、`cmd /c type <CP932 のファイル>` は CP932 のまま素通しする（CP65001 では従来どおり sniff して CP932 を UTF-8 に変換する）
- `--encoding cp932` は、子が CP932 を出し自動判定を待たずに確定したいときの上書き。`--encoding utf8` は子が UTF-8 を出すと分かっているときの明示指定

## 認証失敗は `-12`

- 症状: 終了コード `-12` で「ユーザー名またはパスワードが正しくありません」
- 原因: `-u` / `-p` の資格情報が違う、または `CreateServiceW` のサービスログオンに失敗した
- 対処: 資格情報を確認する。`-4`（ADMIN$ コピー失敗）や `-5`（到達不能）とは区別される

| 発生元 | Win32 | 終了コード |
|---|---|---|
| `WNetAddConnection2W` | 1326 / 5 | `-12` |
| `WNetAddConnection2W` | 1219（`-u` 明示時、既存セッションと資格情報競合） | `-12`（`net use \\host\IPC$ /delete` を案内） |
| `CreateServiceW` | 1069 | `-12` |
| `WNetAddConnection2W` | 53（共有なし） | `-4` |
| `WNetAddConnection2W` | 1231（到達不能）/ `-n` プローブ timeout | `-5` |
| `CopyFileW` | 任意 | `-4`（自己）/ `-8`（`-c` アプリ） |
| `CreateServiceW` | 1073（同名あり） | `-6` |

## `StartServiceW` の失敗（`-6` と 1053 のヒント）

- 症状: 終了コード `-6`。error 行は `[!] <host>: StartServiceW: <メッセージ> (service=<name> exe=<remote path>)`
- 原因: `StartServiceW`（および `OpenSCManagerW` / `CreateServiceW` / `ControlService` / `QueryServiceStatusEx`）の失敗は `-6`。かつての `-1` は使わない
- `1053`（`ERROR_SERVICE_REQUEST_TIMEOUT`）では exe の有無をリモート `ADMIN$` 越しに確認し、error レベルでヒントを 1 行追加する:
  - exe が無い → `転送ファイルが見つかりません（AV 隔離の可能性）`
  - exe がある → `起動直後に終了しました（依存 DLL 不在などの可能性）`
- `0xC0000135`（依存 DLL 不在）などは SCM からは 1053 としてしか見えないため、ヒントで補う
- MCP のログは `[!] run error host=... code=-6 error=...` の後に `[!] run hint host=... hint=...` を error レベルで出す（CLI は `[!] <host>: <ヒント>`、並列時は同じホストの stderr へ）

## Win32 エラー経路と終了コード

| 発生元 | 終了コード |
|---|---|
| `OpenSCManagerW` | `-6` |
| `CreateServiceW` | 1069 → `-12`、1073 ほか → `-6` |
| `StartServiceW`（`ControlService` / `QueryServiceStatusEx` 含む） | `-6` |
| パイプ作成・DACL・`ReadFile` / `WriteFile` / `ConnectNamedPipe` | `-7` |
| サービス側: `CreateJobObjectW` / `AssignProcessToJobObject` / `CreateEnvironmentBlock` / `WaitForSingleObject` / トークン・セッション API 一式 | `-9` |
| `WNetAddConnection2W` | 1326 / 5 → `-12`、53 ほか → `-4`、1231 → `-5` |
| `NetShareGetInfo(ADMIN$)` | 自己コピー `-4` / `-c` アプリ `-8` |
| `CopyFileW` | 自己コピー `-4` / `-c` アプリ `-8` |
| `WSAStartup` | `-5` |
| `GetModuleFileNameW` | `-1`（既定の内部エラー。分類対象外） |

## `-h` で昇格しない

- 症状: `-u <user> -p <pw> -h` としても Administrators が「deny only」のまま
- 原因: `-h` は**得られたトークンのリンク先**（UAC の昇格トークン）に切り替える。リンクが無い場合は元のトークンで起動する。クライアント自身は昇格している必要がある（`-h` はローカルの UAC プロンプトを出さない）
- 対処: 対象ユーザーが管理者であること、クライアントが管理者として実行されていることを確認する。`-i` と併用すると、コンソールユーザーのフィルタ済みトークンが昇格トークンに切り替わる

## `-l` の用途

- `-l` は制限トークン（特権を `DISABLE_MAX_PRIVILEGE` で落とし、整合性を Low にする）で子を起動する。信頼できないコマンドを低権限で走らせたいときに使う
- **`-l` 単独は、ログオン中のユーザーがいるコンソールセッションに寄せる**（`-i` と同じ経路）。セッションユーザーのフィルタ済みトークンを使うため Administrators が deny-only になる
- コンソールセッションが無い、または**あってもログオン画面のまま（ユーザー未ログオン）**ならセッション 0 で `DISABLE_MAX_PRIVILEGE` のみ（Administrators は deny-only にならない）。このときは警告を 1 行出します
  - ログオン画面のままだと `WTSGetActiveConsoleSessionId` は ID を返すが `WTSQueryUserToken` が `ERROR_NO_TOKEN`(1008) で失敗する。v0.4.0-6 以前はこれを `-9` にしていた（`docs/VERIFICATION.md`）
- **ヘッドレスのサーバ（コンソールセッションが無い）では `-l` が degrade します。** deny-only にならないので、`-i <n>` を明示するか、`-l` に頼らず `-i` + 非管理者ユーザーを使ってください
- deny-only になるかは**セッションユーザーのトークンが昇格済みか**にも依存する。v0.4.0-5c 以降は
  `TokenElevationType` を見て、`Full`（昇格済み）なら `TokenLinkedToken` の**フィルタ済みトークン**へ
  差し替える。差し替え後も deny-only になっていなければ警告を 1 行出す（黙って制限したつもりにしない）
  - `Limited`（フィルタ済み）はそのまま使う。`Default`（UAC 無効・組込 Administrator）もそのまま使う
  - **`Default` では Administrators が有効のまま Low 整合性だけが付く。** `DISABLE_MAX_PRIVILEGE` が
    Low IL を付けるためで `-l` が効いていないわけではないが、Low IL は整合性ラベルで書き込みを止める
    だけで、SACL の無いオブジェクトでは Administrators の DACL 許可が生きるため管理者権限での
    書き込みが通る。つまり **Limited（フィルタ済み）のときより弱い**（`docs/VERIFICATION.md` の
    Default 枝の実測: 警告 1 行・Administrators 有効・Low 整合性）。「Low だから安全」と誤解しないこと
  - `Full` は**防御的分岐**で、実機ではほぼ到達しない。`WTSQueryUserToken` が返すのは
    セッションのログオントークンであり、UAC 有効下の管理者は常にフィルタ済み（`Limited`）だから。
    セッション内で昇格プロセスを起動してもログオントークン自体は変わらない。
    到達した場合に備えてリンクトークンへ切り替える実装だけ残してある（単体テストで固定）
  - どの経路を通ったかは `[info] -l: セッションユーザーのフィルタ済みトークンを使用します` で分かる
  - 昇格済みでリンクトークンが取れない・種別が不明なときは警告して元トークンで続行する
- `-i <n>` を明示すればそのセッション、`-s -l` は制限 SYSTEM で起動する
- 注意: 非対話の呼び出し元（ネットワークログオン）トークンに deny-only を適用すると子が `0xC0000142`（DLL 初期化失敗）になる。ウィンドウステーション / デスクトップの DACL にログオン SID を足し、セッション 0 に固定しても解消しなかった（`docs/VERIFICATION.md`）。そのため `-l` はコンソールセッションへ寄せる方式にした
- `-h` と併用した場合は `-l` を優先する（`-h` は無視。警告 1 行）
- **ICMP の raw ソケットは使えません。** Low 整合性の制限トークンでは raw ソケットが開けず、`ping` は `ping: 転送に失敗しました。一般エラーです。` で失敗します（仕様どおり）。疎通確認は `Test-NetConnection`（TCP）か `-s` を使ってください

## 実行時にコンソールの窓が出る／出ない

- 既定（`-i` なし）の子プロセスは `CREATE_NO_WINDOW` で起動します。**非表示のコンソール**は作られますが窓は出ません。`title` / `mode` / `chcp` などコンソール API を使うコマンドも動きます
- 窓が出るのは **`-i` を付けたときだけ**です。このときだけ `CREATE_NEW_CONSOLE` + `STARTF_USESHOWWINDOW` / `SW_SHOWNORMAL` で可視のコンソールを作ります
- `-x`（Winlogon デスクトップ）は `-i` を併用しない限り非表示です（`-x -i` のときだけ表示）
- `-l` は `-i` が無ければ、コンソールセッションへ寄せた場合でも**窓は出しません**（窓を出すのは利用者が `-i` を付けたときだけ）
- v0.4.11 以前は常に `CREATE_NEW_CONSOLE` だったため、子が対話セッションで動く場合（`-i` や `-l` の適応時、既定でも対象がコンソールセッションに寄る場合）は、**リクエストごとに子のコンソール窓が前面を奪っていました**。v0.4.11 で既定を非表示にしました
- `CREATE_NO_WINDOW` と `CREATE_NEW_CONSOLE` は**排他**です。両方立てると `CREATE_NEW_CONSOLE` が勝って窓が出ます。子の標準入出力はパイプ（`STARTF_USESTDHANDLES`）なので窓は不要です

## ログ（`--log-level` / `--log-file`）

- `--log-level=error|warn|info|debug|trace`（既定 `warn`）。`--debug` は `debug` の別名、
  `PSEXEC_RS_TRACE=1` は `trace` の別名（既存の `[trace] stage=... ms=...` 書式は不変）
- `--log-file <path>` を指定するとログをファイルへ出す（未指定は stderr のみ）。
  指定時は実行ごとに切り詰め、`--log-append` で追記に変更する。
  相対パスは `%LOCALAPPDATA%\psexec_rs\` に置く
- `--log-max-bytes N`（既定 8 MiB、`0` は無制限）。上限に達したら `[log truncated]` を書いて以降を捨てる
  （判定は書く前、マーカーの分も上限内に収める）。`--log-append` では open 時点の残り容量
  `max - 既存サイズ` を予算に固定し、残りが 0 以下ならその実行では何も書かない（上限で止まる）。
  `[log truncated]` は上限内に収まるときだけ最大 1 回書き、既にマーカーで終わるファイルには追記しない
  （20 回追記しても 4096 バイト以内・マーカー 1 回を `tests/log.ps1` で確認）
- ファイルを開けない・書けない場合は stderr に 1 行出して続行する（実行は落とさない）
- **並列実行では同じ `--log-file` を共有しない**: 実行ごとに切り詰めるため、同じパスで 2 本同時に走らせると後勝ちで消える。ホスト名か PID をファイル名に入れる（例: `k25280-<pid>.log`）。追記したいときは `--log-append` を使う（`--log-max-bytes` の判定は既存ファイルサイズを含む）
- `-t` / `timeout_sec` の実用下限は **3 秒程度**。サービス起動だけで 700ms 前後かかるため、コールド時の 3 秒未満は子の出力前に時間切れになりやすい。構造上の下限は **2 秒**（子へ渡す `-t` は残りミリ秒の**切り捨て**で最大 999ms を捨てる。`timeout_sec: 1` は setup 後に残り 1 秒を割り、子を起動せず `reason: "deadline"` で返る）
- `timeout_sec` を過ぎた後の後始末（サービス停止・削除・exe 削除の再試行）に要する時間は上限超過として許容する。**最大 3 秒程度**（実測: 330 秒予算の 16 並列で 332.2 秒）。並列実行ではホストごとに後始末が重なるため超過も増え得る
- MCP `execute` の成功・失敗の結果 JSON に、`--log-file` 指定時は `logFile` を付ける
- MCP の `[i] run end` は子の生コード `exit=` と MCP 層の読み替え後 `mapped=`、クランプ有無 `clamped=` を両方出す
  （例: `[i] run end host=127.0.0.1 exit=-10 mapped=-14 clamped=1 ms=4200`）。`info` では `execute` ごとに
  `[i] exec start` / `[i] exec end code=ok ms=...` も出す（既定 `warn` では出ない）
- **秘匿**: `-p` の値はログに出さない。子の stdout はログに含めない。
  コマンドラインは `debug` で出すが、**子に渡す引数に秘密が入り得る**ため共有時は注意する

| レベル | 内容 |
|---|---|
| `error` | 失敗の確定（Win32 コード、終了コードの決定、MCP execute のエラー） |
| `warn` | 警告（`-l` の deny-only 未成立、孤児掃除の失敗、到達不能/台数の注意） |
| `info` | 実行開始/終了の 1 行（ホスト、`exit`/`mapped`/`clamped`、所要）、`-d` の投入、MCP `execute` の開始/終了（`exec start`/`exec end`） |
| `debug` | コマンドライン、転送先パス、サービス名、トークン/セッション決定、sweep の候補数/削除数、文字コード判定 |
| `trace` | 既存の stage 計測（`[trace] stage=... ms=...`） |
