# 検証環境（WSL + Windows ミラー）

このドキュメントは**検証用の足場**の説明であり、製品の一部ではありません。

## 対象ホスト（検証機）

- **K25280**: Microsoft Windows 11 Pro（クライアント OS）、`10.0.26300`（build 26300）、x64。
  **Windows Server ではない。** RDP は単一セッションのため、リモート接続するとコンソールユーザーが締め出される（`tscon` で戻す作業が必要なのはこのため）
- **App Installer 1.30.320.0 は `C:\Program Files\WindowsApps` に実在**し、既存ユーザー（Administrator / user2）の
  `AppData\Local\Microsoft\WindowsApps\winget.exe` エイリアスもある（2026-12-16 時点）。
  `Test-Path` はワイルドカードを展開しないため、存在確認は `Get-ChildItem -Filter` を使う
- OS 名は `Win32_OperatingSystem.Caption` が `Microsoft Windows 11 Pro`、レジストリの
  `ProductName` は `Windows 10 Pro`（Windows 11 でもこのレジストリ値は Windows 10 のまま）。混同しない
- `psexec_rs` の既定実行は呼び出し元のユーザープロファイルをロードして環境を渡す（v0.4.5 以降）。
  `-e` はプロファイルをロードせず `CreateEnvironmentBlock` だけを行う（`USERPROFILE` は対象ユーザー、
  SYSTEM 環境にはならない）。`-s` は SERVICE/SYSTEM 環境（`systemprofile`）になる。
  ネットワークログオンだけの新規ドメインユーザーは初回に `LoadUserProfileW` でプロファイルが作られるが、
  App Installer のエイリアスはそのユーザーのログオン/登録まで現れないことがある
- winget はエイリアスやポータブルコピーに依存せず、リポジトリの `scripts/win/winget.ps1` で呼ぶ。
  `Get-AppxPackage -AllUsers Microsoft.DesktopAppInstaller` から最新の `InstallLocation` を解決し、
  その `winget.exe` に `@Args` を渡す（SYSTEM でも machine スコープの winget ソースは動く）
- K25280 の PowerShell 実行ポリシーは既定の Restricted（各スコープ Undefined）。スクリプトを
  `-File` で実行するときは **必ず `-ExecutionPolicy Bypass` を付ける**:
  `powershell -NoProfile -ExecutionPolicy Bypass -File scripts\win\winget.ps1 ...`。
  付け忘れると `UnauthorizedAccess` で止まる
- `WindowsApps` 配下の `winget.exe` の実行には、そのユーザーの AppX 登録が必要。
  登録済み（対話ログオンしたことのあるユーザー）なら直接実行できる。登録の無いプロファイル
  （`LoadUserProfile` で作っただけのプロファイルなど）では `Access denied` になる
  （2026-12-16 K25280 実測。`-ExecutionPolicy Bypass` を付けても同じ）。
  `scripts/win/winget.ps1` の確認は `-s`（SYSTEM）で行う
- 長い処理は `-d` で切り離し、対象機のマーカーファイルをポーリングするとタイムアウトを避けられる
  （`runAll` でも同じ型が使える）。例: `wu_launch.ps1` が `wu_done.txt` を書くまで待つ
- 常駐ソフト: Trend Micro Apex One、LanScope Cat DA/MR + Web フィルタリング、RustDesk。
  プロセス・サービス・通信に干渉し得るため、AV 隔離や通信失敗の切り分けではこれらを考慮する

## ビルド

- ソース: WSL `~/Closet/Psexec_rs`
- ビルド先: `C:\Temp\psexec_rs-build`（`scripts/sync_build.sh` 経由）
- ミラーを直接編集しない
- ツールチェーンは同梱の `rust-toolchain.toml`（**1.93.1 / msvc**）で固定する。`rustup` が cwd のファイルを解決し、cargo と rustc を一致させる。更新は意図的に上げる
- **前提: Visual Studio Build Tools の「C++ によるデスクトップ開発」（`cl.exe`）。** 既定ビルドでは `rquickjs` が QuickJS の C ソースを `cc` 経由でビルドするため。無いと `sync_build.sh` が先頭で停止する。MCP を外す `--no-default-features` ビルド（`cargo build --release --no-default-features`）では `rquickjs` をコンパイルしないため不要（`sync_build.sh` 自体は既定の `cl.exe` 確認を行う）
- 注意: PATH 上の `rustc` が別ツールチェーン（例: scoop の rustc）だと、cargo が渡す `TARGET` と実際のリンカが食い違い、C 依存のリンクが `LNK2019`（`__mingw_*`）で落ちる。根本は `rustup default` を msvc にするか、PATH から外すこと
- 成果物にビルド環境の実パスを残さないため、`sync_build.sh` は `--remap-path-prefix=<Windows home>=/build` を付ける。panic メッセージのソースパスは `strip` では消えない（`RUSTFLAGS` は WSL から Windows へ渡らないので `WSLENV` に登録する）

## 資格情報の扱い（検証用）

リモートのコンソールセッションにログオンして `-l` の Default 枝（昇格種別 Default）を実測するときの手順。

- **`cmdkey` は使わない。** `cmdkey /add:<host>` は SMB の資格情報キャッシュにも影響し、
  そのアカウントを後で無効化すると `WNetAddConnection2` が 1331（アカウント無効）で失敗する。
  `cmdkey /delete:<host>` と `/delete:TERMSRV/<host>` の両方を消しておく
- 資格情報は **DPAPI で暗号化したファイル**に置く（`ConvertFrom-SecureString` を
  `%LOCALAPPDATA%\k25280.cred` に `-NoNewline` で保存し、`icacls` で本人のみ R/W にする）。
  値を表示・ログ出力しない
- 接続は **`sdl-freerdp.exe`**（FreeRDP nightly の固定ビルド）を `/args-from:stdin` で起動し、
  引数は**1 行 1 引数**で stdin に書く（1 行にまとめると `/v:` の値に全部吸われる）。
  `/cert:ignore` を外すと証明書プロンプトが stdin を奪って詰まる
- `sdl-freerdp.exe` は **セッション 1（ローカルコンソール）で起動する**（セッション 0 では
  SDL のウィンドウ作成がアクセス拒否になる）。`C:\Tools\frdp` 配下は Users に RX を付ける
- ダウンロード直後の `sdl-freerdp.exe` は Mark-of-the-Web のため実行がアクセス拒否になる。
  **`Unblock-File` してから使う**（`/help` の確認でも同じ。ACL を付けるだけでは足りない）
- `/args-from:stdin` は**1 行 1 引数**。1 行にまとめて `WriteLine` すると `/v:` の値に全部吸われるので、
  `/v:<host>`・`/u:<user>`・`/d:<domain>`・`/cert:ignore`・`/size:...`・`/dynamic-resolution`・`/p:<pw>` を
  別々の行で書く
- セッションの確認は `\\<host> -s cmd /c qwinsta`、コンソールへは
  `\\<host> -s cmd /c tscon <ID> /dest:console`（`-s` = SYSTEM。ドメイン管理者はリモートで
  SeTcbPrivilege を持たない）
- **後始末**: `sdl-freerdp` を停止 → `logoff <ID>` → `net user administrator /active:no` →
  DPAPI ファイル削除 → `qwinsta` で Administrator が残っていないことを確認

## 昇格実行（psworker）

WSL から昇格コマンドをヘッドレスに実行するための常駐ワーカー。

- `C:\Temp\psworker.ps1` を**1本だけ**昇格起動する（UAC 1回）
- 起動時に自分の PID を `C:\Temp\psreq\worker.pid` に書く
- `C:\Temp\psreq\req.ps1` を監視し、置かれたら `powershell -File` で実行する
- 出力は `out.tmp` に書いてから `Move-Item -Force` で `out.txt` にリネームする（読みかけを読まない）
- `.cmd` の拡張子ディスパッチはしない。cmd を実行したいときは `req.ps1` の中で `cmd.exe /d /c ...` を呼ぶ
- **1 リクエストの上限は 600 秒。** 超えたら子とその子孫を `taskkill /PID <pid> /T /F` で止め、`out.txt` に `TIMEOUT` を書いて次のリクエストを受け付ける（ハングした MCP がワーカーを道連れにしない）
- WSL 側の `runreq.sh` もタイムアウト時にハングした `psexec_rs.exe` を WMI（`Win32_Process.Terminate`）で止める。非昇格からでも効く
- **`req.ps1` の中で `Start-Process -NoNewWindow` を使わない。** 子はワーカーのリダイレクト済み stdout ハンドルを継承するため、`$p.Kill()` で親だけ殺すと孫（`net.exe` 等）がパイプを掴んだまま残り、ワーカーの `$outTask.Result` が永久に返らない（ワーカーが恒久停止する）。時間制限つきで外部コマンドを呼ぶときは `[Diagnostics.Process]` + `WaitForExit(ms)` とし、超過時は `taskkill /PID <pid> /T /F` で**ツリーごと**止める（2026-12-18 に `net use` で実際に踏んだ）

### 実行側の規約

1. `C:\Temp\psreq\out.txt` を削除する
2. `C:\Temp\psreq\req.ps1` を置く
3. `out.txt` の出現を最大 60 秒ポーリングする
4. 出現しなければ失敗として扱う。**古い `out.txt` は絶対に読まない**
5. 停止は `C:\Temp\psreq\worker.pid` を読み、その PID を `Stop-Process -Id <pid> -Force`

### 停止（例）

```powershell
$pid = Get-Content C:\Temp\psreq\worker.pid
Stop-Process -Id $pid -Force
```

## テスト専用の環境変数（フック）

**テスト専用です。本番では未設定なので無効**（既定の挙動は変わりません）。値を入れると失敗経路を注入できます。設定したプロセス（とその子）にだけ効きます。

| 変数 | 値 | 効果 |
|---|---|---|
| `PSEXEC_RS_TEST_START_FAIL` | Win32 エラーコード（例 `1053`, `1060`） | `StartServiceW` の失敗を注入する（`tests/log.ps1` の `-6` と 1053 ヒントの確認用） |
| `PSEXEC_RS_TEST_AV_REMOVE_EXE` | 設定されていれば有効（慣例は `1`） | コピー後に転送 exe を削除し、AV 隔離を模擬する（1053 の「転送ファイルが見つかりません」ヒントの確認用） |
| `PSEXEC_RS_TEST_GUARD_DELETE_FAIL` | 失敗させる回数（例 `1`, `4`） | Guard の exe 削除をその回数だけ失敗させる（再試行と warn の確認用。プロセスにつき 1 回だけ読む） |

- 実装: `src/scm.rs`（`START_FAIL`）、`src/client.rs`（`AV_REMOVE_EXE` / `GUARD_DELETE_FAIL`）
- 使い方は `tests/log.ps1` の `Run-Cli -Env` を参照

## 端末描画（`--hyperlink` / `--console-encoding`）

`psexec_rs` が**自分の出力**を端末へどう書くか。子の出力の復号（`--encoding`）とは別物。

- `--console-encoding auto|utf8|cp932|raw`（既定 `auto`）: ローカル出力の符号化。
  `auto` は stderr がコンソールなら `GetConsoleOutputCP`（65001→utf8 / 932→cp932 / 他→raw）、
  リダイレクトなら utf8。`--encoding raw` のときは二重変換を避けるため無視して素通しになる
- `--hyperlink auto|always|never`（既定 `auto`）: メッセージ中の http(s) URL を OSC 8 のリンクにする。
  優先順位は 明示フラグ > `NO_HYPERLINK`(非空) > `FORCE_HYPERLINK`(非空かつ0以外) > TTY と能力。
  能力判定は `WT_SESSION` / `KITTY_WINDOW_ID` / `VTE_VERSION>=5000` / 既知の `TERM_PROGRAM`
  （`iTerm.app` / `wezterm` / `vscode` / `hyper` / `ghostty` / `kitty`）。**conhost は非対応扱い**
- 枠（stderr）の書き出しは anstream を通さない。anstream は `--color=never` のとき
  OSC 8 も落とすため（2026-12-17 実測）。色は `render_cli_frame` が styled/plain を選び、
  VT は `terminal::init` が `ENABLE_VIRTUAL_TERMINAL_PROCESSING` を有効化する

### conhost の OSC 8（実機確認 2026-12-17）

- K25280（Windows 11 Pro build 26300 / 26H2）と K25099 の双方で `WT_SESSION` は未設定（＝conhost）
- conhost へ OSC 8 シーケンスを出力しても、クリック可能なリンクになるかは**プログラムから確認できなかった**
  （画面バッファにハイパーリンク属性は載らない）。ビルド依存の報告があるため、
  対応は `WT_SESSION` / 既知の `TERM_PROGRAM` のみで判定し、**conhost では出さない**

## 注意

- ワーカーは昇格した常駐プロセス。不要になったら停止する
- これは検証専用の足場であり、製品には含まれない
- `powershell.exe` のパイプ出力は OEM コードページ（日本語 Windows は CP932）。WSL の bash が UTF-8 で読むと文字化けする。読むときは `| iconv -f CP932 -t UTF-8`、または PowerShell 側で `[Console]::OutputEncoding=[Text.Encoding]::UTF8` を設定する（データは壊れていない）
- psworker の `out.txt` は UTF-8。`req.ps1` が日本語を stdout に出すときは先頭で `[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false` を設定するか、UTF-8 ファイルに書いて `Get-Content -Encoding UTF8` で読む（既定の CP932 再エンコードで文字化けする）

## git-filter-repo（履歴書き換え用）

M0-6 の履歴書き換えで使う。出所を記録しておく。

- 取得元: `https://raw.githubusercontent.com/newren/git-filter-repo/main/git-filter-repo`
- version: `31ebad4c8fb3`
- sha256: `39d35fb2c35637a9d555353b6a8b53a223a227d3beb61a0ac7e1180bfa5572f1`
- 配置: `~/.local/bin/git-filter-repo`（実行ビット付き）
- `head -5`:

```
#!/usr/bin/env python3

"""
git-filter-repo filters git repositories, similar to git filter-branch, BFG
repo cleaner, and others.  The basic idea is that it works by running
```

