# MCP サーバ

`psexec_rs mcp` は [MCP](https://modelcontextprotocol.io/)（Model Context Protocol）サーバとして動作し、LLM クライアントからリモート実行を呼び出せるようにします。JSON-RPC 2.0 を stdio 上で直接実装しており、MCP SDK や追加クレートは使いません。

ツールは `psexec_run`（単発のリモート実行）、`psexec_list_hosts`（`\\*` の列挙）、`execute`（Code Mode、単一の JavaScript スクリプトから複数の実行をまとめる）の 3 つです。

**Code Mode はサンドボックスではありません。** JS エンジン（QuickJS）はファイルシステムやネットワークをスクリプトに露出しませんが、`psexec.run` / `runAll` は許可リストに一致する任意のホストで SMB 経由のリモート実行を行います。安全性の境界は **`--allow-host` の許可リストだけ**です。JS の制限（時間・メモリ・ログ件数など）は暴走対策であって、権限の制限ではありません。必ず `--allow-host` で対象を絞ってください。

## 前提: MCP クライアントは管理者として起動する

**MCP クライアント（Claude Desktop など）は管理者権限で起動してください。** サーバは ADMIN$ への書き込みと SCM 接続を行うため、非昇格では `psexec_run` と `execute` を実行できません。

非昇格で起動した場合の挙動:

- 起動時に stderr へ 1 行:
  `昇格されていません。MCP クライアントを管理者として起動してください（ADMIN$ 書き込みと SCM 接続に必要）`
- `initialize` の `instructions` の先頭に `【昇格が必要】` が付く
- `psexec_run` / `execute` は子プロセスを起動せず、`isError: true` と上記メッセージを返す

昇格して起動する方法（どちらか）:

1. **ショートカットから昇格**: クライアントのショートカットを右クリック → プロパティ → 「詳細設定」→「管理者として実行」を有効にする
2. **タスクスケジューラで最上位実行**: タスクを作成し、「最上位の特権で実行する」を有効にしてクライアントを起動する

サーバ自身が自己昇格することはありません（UAC はコンソールに紐づくため、stdio サーバでは扱いにくい）。昇格ヘルパーも常駐しません。

## 推奨: `cred` + `--profile`

パスワードを argv や設定ファイルに載せないため、先に Credential Manager へ登録し、`--profile` で参照してください。

```powershell
# 登録（プロンプトで入力する。argv には載らない）
psexec_rs cred set srv01

# 一覧
psexec_rs cred list

# 削除
psexec_rs cred del srv01
```

MCP からは `profile`（名前）と `user` を渡します。`--profile` は `-u` が必須です（`-u` が無いと `-2`）。指定した profile が無ければ認証失敗として `-12` になります。

## クライアント設定

Claude Desktop の `claude_desktop_config.json` の例:

```json
{
  "mcpServers": {
    "psexec_rs": {
      "command": "C:\\Tools\\psexec_rs.exe",
      "args": ["mcp", "--allow-host", "srv*"]
    }
  }
}
```

- `--allow-host <glob>` は任意。**未指定なら全ホストを許可**します。`*` / `?` が使え、大文字小文字は区別しません。複数回指定できます（いずれかに一致すれば許可）。許可外のホストは実行せず `isError` を返します。未指定で起動すると stderr に 1 行警告を出します（stdout には出しません）。
- まずは `--allow-host 127.0.0.1` で試し、動作に慣れたら対象を絞った許可リストにしてください。
- パスワードは設定ファイルに書かないでください。`cred` + `--profile` を使います。

## トランスポート

- JSON-RPC 2.0 を stdio 上で話す。**1 行 = 1 メッセージ**（改行区切り）。1 行の上限は 4 MiB で、超えた行は改行まで読み捨てて `-32600`（`id: null`）を返します。
- メソッドは `initialize` / `notifications/initialized` / `ping` / `tools/list` / `tools/call`。
  - `initialize` は `params.protocolVersion` をそのまま返す（省略時は `2024-11-05`）。`capabilities.tools` と `serverInfo`、`instructions` を返す
  - 通知（`id` 無し、例: `notifications/initialized`）には応答しない
  - 応答の `id` はリクエストの `id` をそのまま返す
  - 未知のメソッドは `-32601`、壊れた JSON は `-32700`（`id: null`）
- 行頭の UTF-8 BOM（U+FEFF）は剥がしてから JSON として解析する（PowerShell の `Process.StandardInput` が先頭に BOM を付けることがあるため）。
- **stdout には JSON-RPC の応答行だけを書く**。診断メッセージはすべて stderr に出します。
- クライアントが stdin を閉じる（切断する）と、実行中の子プロセスを停止してサーバも終了します。

対応チェック: `tests/mcp.ps1` の `=== MCP protocol ===`（initialize / tools/list の 3 ツール / notification silent / unknown tool isError / unknown method -32601 / parse error -32700 / allow-host mismatch）。

## ツール: `psexec_run`

リモートでコマンドを 1 回実行します。

| 引数 | 型 | 対応 CLI | 備考 |
|---|---|---|---|
| `host` | string | 第1引数 | `host` / `a,b` / `*`。必須 |
| `command` | string | cmd | 必須 |
| `args` | string[] | cmd 以降 | |
| `system` | bool | `-s` | |
| `interactive` | bool \| number | `-i [session]` | 数値は 0 以上の整数（セッション ID）。bool は `-i`。入力は不可（下記の制約） |
| `detached` | bool | `-d` | |
| `timeout_sec` | number | `-t` | 既定 300、上限 3600 |
| `working_dir` | string | `-w` | |
| `copy` | object | `-c [-f\|-v] -csrc` | `{path, force, if_newer}` |
| `affinity` | string | `-a` | |
| `priority` | string | `-low` 等 | `low`/`belownormal`/`abovenormal`/`high`/`realtime` |
| `no_profile` | bool | `-e` | |
| `env` | object | `-env` | 文字列値のみ。子プロセスの環境変数を上書き |
| `connect_timeout_sec` | number | `-n` | |
| `profile` | string | `--profile` | `user` が必要 |
| `user` | string | `-u` | |
| `password` | string | `-p@d` | 一時ファイル経由。`cred` + `--profile` を推奨 |
| `encoding` | string | `--encoding` | `auto`/`utf8`/`cp932`/`sjis`/`raw` |
| `dry_run` | bool | `--dry-run` | 接続せず計画だけ表示 |
| `parallel` | number | `--parallel` | 1〜16 |
| `service_name` | string | `-r` | |
| `elevated` | bool | `-h` | |
| `limited` | bool | `-l` | |
| `background` | bool | `-background` | |

`password` を渡した場合も argv には載せません。一時ファイルに書き、`-p@d` で読ませて使用後に削除します。ただし**平文が MCP のリクエストに含まれる**ため、`cred` + `--profile` の方が安全です。

結果の形式は「[結果](#結果)」を参照してください。

## ツール: `psexec_list_hosts`

`\\*` と同じ列挙だけを行い、実行はしません。結果は改行区切りのホスト名です（ドメイン参加環境のみ）。

## ツール: `execute`（Code Mode）

`execute` は JavaScript を同期実行し、その中から `psexec.*` を呼びます。スクリプトから見えるのは `psexec.run` / `psexec.runAll` / `psexec.hosts` / `psexec.limits` と `console.*` だけです（FS・ネットワーク・タイマー・非同期処理は不可）。

| 引数 | 型 | 備考 |
|---|---|---|
| `script` | string | 必須。JavaScript ソース |
| `timeout_sec` | number | **全体予算**の上書き（秒）。1〜3600 にクランプ。省略時は `--mcp-time-limit`（既定 360000 ms = 6 分）。JS 予算（`--mcp-js-time-limit`、既定 30 秒）とは別 |
| `ansi` | bool | `true` のときエラー応答に `codeFrameAnsi`（ANSI 付き）を追加する（既定は出さない） |

- スクリプトは**同期実行**です。Promise / `async` はありません。最後の式の値が `return` に入ります（`undefined` は `null`）。
- `timeout_sec` は**全体予算**（`psexec.limits.totalTimeMs`）を `timeout_sec * 1000` に上書きします（範囲外は 1〜3600 にクランプ）。JS 予算（`psexec.limits.jsTimeMs`）は既定 30 秒のままです。`A9` で `jsTimeMs === 30000` かつ `totalTimeMs === timeout_sec * 1000` を確認しています。
- `--mcp-max-code` を超える `script` は実行前に `code: "too_large"` で拒否します（`C19`: 5000 バイトは実行、5001 バイトは拒否）。

```js
const h = psexec.hosts({ limit: 20 }); // ドメイン列挙（DC が必要）
const r = psexec.runAll(h.hosts, { command: "cmd", args: ["/c", "hostname"], parallel: 8 });
({ total: h.total, ok: r.filter(x => x.ok).length, results: r });
```

### `psexec.run(opts)`

ホスト 1 台でコマンドを実行します。`opts` は `psexec_run` の引数と同じオブジェクトです（`host` と `command` が必須）。ただし `psexec.run` の `host` は単一ホストのみで、カンマ区切りの複数ホストや `*` は使えません（`psexec_run` ツールまたは `psexec.runAll` を使ってください）。`psexec.run` は子プロセスを二重に起動せず、CLI と同じ実行経路を直接呼びます。

戻り値:

| キー | 意味 |
|---|---|
| `ok` | `exitCode === 0` のとき `true`。非ゼロ終了は `ok: false`（例外にはしない） |
| `host` | 対象ホスト |
| `exitCode` | 終了コード（負値はツール自身のエラー。[終了コード表](#終了コード表) を参照） |
| `stdout` / `stderr` | 子プロセスの出力（stdout と stderr は分離。`A4`）。`encoding: "raw"` のときは `null` |
| `stdoutBase64` / `stderrBase64` | `encoding: "raw"` のときだけ入る生バイトの標準 base64（`A13`） |
| `durationMs` | 所要ミリ秒（setup を含む壁時計。`setupMs` の分を除いた残りが子の実行時間） |
| `setupMs` | 子起動直前までの setup（接続・コピー・サービス作成・sweep 待ち）のミリ秒 |
| `timeoutClamped` | setup 完了後に残り時間で `timeout_sec` を切り詰めたら `true` |
| `timeoutEffectiveMs` | 子へ `-t` として渡した実効タイムアウト（ms、残りミリ秒の切り捨て） |
| `stdoutTruncated` / `stderrTruncated` | 出力上限（1 ストリーム 4 MiB、または `--mcp-max-response`）で切り詰められたら `true` |

失敗は例外にせず `{ ok: false, ... }` で返します。

- 許可外ホスト: `{ ok: false, host, error: "host '...' is not allowed (--allow-host)" }`（`A6` は `runAll` 内で確認）
- `host` が空: `{ ok: false, error: "host is required" }`
- 締切超過（開始前、または setup 後に残り 1 秒未満）: `{ ok: false, host, error: { code: "timeout", reason: "deadline", message } }`（setup 後は `setupMs` も付く）
- 実行失敗: `{ ok: false, host, error: "...", exitCode }`

例: `psexec.run({host: "127.0.0.1", command: "cmd", args: ["/c", "echo hi"]})`（`A2`）、終了コード 3 は `exitCode: 3`（`A3`）、stdout/stderr 分離（`A4`）、`timeout_sec` クランプは `C17`。

`opts.timeout_sec` は既定 300 秒、上限 3600、`0` は 300 扱い。**`timeout_sec` は接続・コピー・サービス作成・sweep 待ちの setup を含む壁時計**です。クランプは setup 完了後（`svc-start` の直前）に残り時間を測り直して行い、`min(要求, 残り秒)` を子の `-t` に渡します（`timeoutClamped: true`、`timeoutEffectiveMs` に実効値）。**`-t` は秒単位なので実効秒は残りミリ秒の切り捨て**で、最大 999ms は捨てられます（例: 5 秒予算で setup が 123ms なら残り約 4877ms → 実効 4000ms）。残りが 1 秒未満なら子を起動せず `reason: "deadline"` を返します。`setupMs` は `durationMs` のうち setup が占めた分です。`timeout_sec` を過ぎた後の後始末（サービス停止・削除・exe 削除の再試行）は上限超過として許容され、**最大 3 秒程度**（並列実行ではホストごとに増え得る。実測: 330 秒予算の 16 並列で 332.2 秒）`durationMs` が予算を上回ることがあります。

既定の `--mcp-time-limit` は 360000 ms（6 分）なので、`timeout_sec` を省略した 1 回の `run`（300 秒）はクランプされません（`A2b`: `timeoutClamped: false`、`timeoutEffectiveMs: 300000`）。

#### `opts.encoding`（文字コード）

`opts.encoding` は CLI の `--encoding` と同じ経路に渡します。既定は `"auto"` です。優先順位は **`opts.encoding`（JS）> `--encoding`（CLI）> `auto`** で、`--encoding` は `psexec_rs --encoding cp932 mcp ...` のように `mcp` の前でも、`psexec_rs mcp --encoding cp932 ...` のように後でも指定できます（値は `auto|utf8|cp932|sjis|raw`、不正値は `-2`）。`psexec.hosts` には適用しません（`psexec.hosts` は `encoding` を受け付けません）。

| 値 | 意味 |
|---|---|
| `"auto"`（既定） | ストリームごとに自動判定（UTF-8 / CP932。`A14`） |
| `"utf8"` | UTF-8 として扱う（`A12`） |
| `"cp932"` | CP932 として扱う（`A11`） |
| `"raw"` | 検出も変換もせず生バイトを返す（`A13`） |

- 許可値は `"auto"` / `"utf8"` / `"cp932"` / `"raw"`。それ以外（`"sjis"` など）や文字列以外は `TypeError`（`code: "type"`）で、`message` に許可値を列挙します（`A15`）。
- `encoding: "raw"` のときは `stdout` / `stderr` を `null` にし、`stdoutBase64` / `stderrBase64` に生バイトの標準 base64（パディングあり）を入れます。検出しないので `encodingRecovered` は出しません（`A13`）。
- `--mcp-max-response` は base64 後のシリアライズ長で判定します。`raw` で上限を超えた結果は `stdoutBase64` / `stderrBase64` を `[... truncated: response budget]` の base64 に置換し、`stdoutTruncated` / `stderrTruncated` を立てます（`A2e`）。
- `psexec.runAll` の `opts` も同じ規則です（各要素に適用。`A16`）。`psexec.hosts` に `encoding` はありません。渡すと `TypeError`（`code: "type"`）で拒否します（`A20`）。
- `raw` + `runAll` で結果配列をそのまま `return` すると、`results[]` と `return`（`maxBody` の枠）の両方に base64 が載って倍になります。`return` には `.length` など小さな値を返してください。
- `raw` と実行エラー: 子プロセスが時間切れ（`exitCode: -10` / `-14`）しても、そこまでの出力が `stdoutBase64` / `stderrBase64` に残ります（`A19`）。`execute` 自体が `timeout` / `oom` で失敗しても、それまでに集めた `results[]` はエラー JSON に含まれます（`A17` / `A18`）。
- `maxBody` と `raw`: `resultTruncated: true` のとき、`return` は**壊れた JSON 文字列**（パース不可）になります。`raw` 使用時は base64 の payload 開始位置（`"stdoutBase64":"` / `"stderrBase64":"` の直後）からの相対長が 4 の倍数になるよう丸めます。オブジェクトの `return` から `stdoutBase64` を正規表現で抜いた場合も、抜いた長さは 4 の倍数で復号できます（`A22`）。`return` が base64 文字列そのものなら、引用符を含めず 4 の倍数文字の復号可能な base64 を返します（`A21`）。`raw` を使わないスクリプトの切り詰めは従来どおりです。

### `psexec.runAll(hosts, opts)`

`hosts` は文字列の配列、`opts` は `psexec.run` と同じ（`host` は要素ごとに上書き）。結果は**入力と同じ順序**の配列です（並列実行でも順序は保たれます。`A5`）。

- `opts.parallel` は **1〜16 にクランプ**（既定 1）。`parallel` を明示しない場合、`runAll` は直列です。
  （`psexec_run` に `host: "*"` を渡したときの既定 16 並列とは別です）
- 実行中は **stderr** に進捗バー（`indicatif`）を出します。**stderr が TTY のときだけ**で、
  パイプ・リダイレクト時は何も出力しません（JSON-RPC の stdout には混ぜません）。2 台未満では出しません。
  ログ行（`--log-level`）はバーを一時停止して書きます。完了時はバーを消してから
  `done ok=<n> fail=<n>` を 1 行書きます。表示文字は ASCII のみ（ホスト名の非 ASCII は `?`）。
- 進捗バーは `--no-progress`、`NO_PROGRESS`（非空）、`TERM=dumb` で抑止できます。
- 許可外のホストは**その要素だけ** `{ ok: false, error }` になり、他の要素は実行されます（`A6`）。
- スクリプトの締切を過ぎた残りの要素は、実行せず `{ ok: false, error: { code: "timeout", reason: "deadline", ... } }` になります（`C18`）。
- 同じホストを同じスクリプト内で複数回呼んでも、残留掃除（sweep）は 1 ホスト 1 回です（`A7`）。

### `psexec.hosts(opts?)`

`\\*` と同じドメイン列挙（`DsGetDcNameW` + `NetQueryDisplayInformation`）を行います。**DC が必要**です。

戻り値は必ず `{ hosts, total, truncated, partial, enumError }` のオブジェクトで、**配列を直接返しません**（無言の切り捨てを防ぐため）。

| キー | 意味 |
|---|---|
| `hosts` | ホスト名の配列。正規化・重複排除・ソート済み |
| `total` | 切り捨て前の件数 |
| `truncated` | `opts.limit` による切り捨てが起きたら `true` |
| `partial` | **列挙自体が途中で失敗した**ときだけ `true`（`limit` の切り捨てでは立たない） |
| `enumError` | `partial` のときの `{ context, win32, message }`。途中で失敗した API（例: `NetQueryDisplayInformation`） |

正規化の規則: 先頭の `\\` を除去 → trim → 空を除外 → 大文字小文字を無視して重複排除 → 小文字順にソート。自ホストも含みます。

- 引数は第 1 引数のみ。`undefined` / `null` は空 opts。オブジェクト以外や第 2 引数以降は `TypeError`（`code: "type"`）。
- `opts.limit`（0 または省略で無制限）は正規化・ソートの**後**に適用します。整数以外・負数は `code: "type"`。
- `opts.timeoutSec`（既定 60 秒）。超過すると `code: "timeout"` を投げます。
- 列挙の失敗:
  - DC 不達（例: `ERROR_NO_SUCH_DOMAIN` = 1355）は `code: "win32"`（`win32` コード・`context`・`enumError` 付き）を投げます
  - 非ドメイン環境は `code: "args"` を投げます
- 列挙は**許可リストで絞りません**。`psexec.hosts` は全ホストを返し、絞り込みは `runAll` の責務です（許可外は `runAll` 側で `{ok:false}` になる）。
- 同じ `execute` 内では生の列挙結果をキャッシュします（列挙は 1 回だけ。`limit` はキャッシュ後に適用）。
- スクリプトの締切が近ければ `timeoutSec` も残り時間まで縮め、締切超過時は `{ code: "timeout", reason: "deadline", ... }` を投げます。

対応チェック: `=== MCP protocol ===` の `execute psexec.hosts`（成功時は `\\` 付き 0 件・`total >= n`、失敗時は `win32` / `timeout` / `args` を許容）、`A6`（許可外ホストを含む `runAll`）、単体テスト（引数検証・`limit`）。

### `psexec.limits`

実効値を持つ `Object.freeze` 済みオブジェクトです。スクリプト側で分割判断に使えます。

```text
jsTimeMs / totalTimeMs / memoryBytes / stackBytes / maxLogs / maxLogBytes /
maxLogsTotal / maxBody / maxCode / maxResponse
```

- `jsTimeMs` は **JS 1 区間**の予算（既定 30000）。ホスト呼び出しのたびにリセットされます
- `totalTimeMs` は**スクリプト全体**の予算（既定 360000、`execute.timeout_sec` があればその値）。減り続けます
- `timeMs` は 0.4.1 で削除しました（`totalTimeMs` を使ってください）

### `console.log` / `console.warn` / `console.error`

引数を `String()` で文字列化して空白で連結し、`logs` に溜めます。子プロセスの stdout とは混ざりません（`A8`: `console.log("log-line-xyz")` は `logs[0]` に入り、`return` は別）。上限を超えた分は切る／捨てます（`C20`）。

## `--eval`（CLI 評価器）

MCP クライアント無しでスクリプトを 1 回だけ実行します。

```
psexec_rs mcp --eval <file>   ファイルを実行
psexec_rs mcp --eval -        stdin から
```

- **`--eval` のとき stdin はスクリプト専用です。** JSON-RPC のループには入りません（`--eval -` は stdin を全部読んでから実行）。`--eval` の値の省略はエラー（終了コード `-2`）
- 結果は `execute` と同じ形の JSON を stdout に出します（**常に UTF-8**。`--console-encoding` の対象外）。`file` に実行したパス（`--eval -` は `null`）が入ります
- エラー枠は stderr に出て、`--render-errors` / `--color` / `--ascii` / `--width` / `--context-lines` / `--hyperlink` が効きます。`--hyperlink` が有効なら枠のパスを `file://` のリンクにします（`--console-encoding` で表せないパスはリンクしません）
- 制限（`--mcp-js-time-limit` / `--mcp-time-limit` / メモリ / スタック / `--mcp-max-code`）と `--allow-host` は `execute` と同じです。`--mcp-max-code` 超のファイルは**読む前に** `too_large` で拒否します
- 終了コード: 成功 `0` / 時間切れ `-14` / 引数・`too_large` `-2` / その他の JS エラー `-1` / Ctrl-C `-11`（実行中の子を停止し、進捗バーを消して端末を復元）

## 結果

### `execute` の成功時

`content[0].text` は次のキーを持つ JSON です。

| キー | 意味 |
|---|---|
| `return` | スクリプト最後の式の値（`undefined` は `null`） |
| `logs` | `console.*` の出力（文字列の配列） |
| `logsTruncated` | ログが 1 件の上限を超えたか、捨てたログがあるとき `true` |
| `logsDropped` | 上限（件数・合計バイト）で捨てたログの件数 |
| `results` | スクリプト中で `psexec.run` / `runAll` が返した結果を呼び出し順に溜めた配列（`A2`〜`A7`、`C17`、`C18` は `results[0]` 等を検査） |
| `elapsedMs` | 実行に要したミリ秒 |
| `resultTruncated` | `return` の JSON が `max_body` を超えて切り詰められたら `true`（`C21`） |
| `logFile` | `--log-file` 指定時のログファイルパス（未指定ならキーなし） |

`resultTruncated` が `true` のとき `return` は文字列になり、UTF-8 の文字境界で切られます（壊れた文字 U+FFFD は入りません。`C21`）。**切り詰められた `return` は JSON として壊れており、そのままではパースできません。** `raw` の `stdoutBase64` / `stderrBase64` を取り出す場合は正規表現（例: `"stdoutBase64":"([A-Za-z0-9+/=]*)`）で抜いてください。オブジェクト側の切り詰めは payload 開始位置からの相対で 4 の倍数に丸めるため、抜いた base64 の長さは 4 の倍数になり `FromBase64String` で復号できます（`A22`）。

### `psexec_run` の結果

テキストを返します。

```text
exit_code=0
duration_ms=2138
--- stdout ---
...
--- stderr ---
...
```

- `isError` は **`exit_code` が負のときだけ** `true` です。子プロセスの非ゼロ終了は正常な結果として扱います。
- 出力は 4MB で切り詰め、その旨を本文に付けます。
- 子プロセスの stdin は `null` です。対話入力はできません。
- `host` に `*` を含み `timeout_sec` を指定しない場合、本文の先頭に警告行を付けます。
- `timeout_sec` で打ち切ったときは `exit_code=-14`、部分出力、末尾に `N/総数 ホスト完了` の注記（`timeout_sec` を上げるか分割する旨）を出します。

## エラー

`execute` の失敗は `isError: true` で、`content[0].text` は構造化 JSON です。`code` は次の**閉じた集合**です。

| `code` | 意味 | チェック |
|---|---|---|
| `syntax` | 構文エラー（実行に進まない）。`line` / `column` / `sourceLine` / `caret` 付き | `B12` |
| `error` | 実行時例外（`name` に `TypeError` 等） | `B11` |
| `throw` | Error 以外の throw。`value` に JSON 値 | `B13`（`throw 42` → `value: 42`） |
| `timeout` | JS の実行時間切れ（コンパイル中も含む） | `C16` |
| `oom` | メモリ上限 | `limit-oom`（既定サーバ節） |
| `stack` | スタック超過（`RangeError` + "call stack"） | `B15` / `C22` |
| `too_large` | `script` が `--mcp-max-code` 超え | `C19` |
| `type` | `psexec.hosts` の引数が不正（`TypeError` 相当） | 単体テスト（`hosts(2)` / 第 2 引数 / `limit` 非整数） |
| `win32` | DC 不達など Win32 エラー（`win32` / `context` / `enumError`） | `execute psexec.hosts` |
| `args` | 非ドメイン環境（列挙不可） | `execute psexec.hosts` |

- `throw` の `value`: Error 以外の値を JSON 化します。`Symbol` や `BigInt` は `String()` で文字列化し（`10n` → `"10"`）、循環参照は `"[unserializable]"` になります。
- `timeout.reason`: ホスト呼び出しを開始する前にスクリプトの締切を過ぎていた場合、`psexec.run` の戻り値や `runAll` の残り要素の `error`、および `psexec.hosts` の throw に `reason: "deadline"` が入ります（`C18`）。
- `hosts` のエラーだけが `type` / `win32` / `args` を投げます（ホスト API のエラー系統）。スクリプトの構文・実行エラーは `syntax` / `error` / `throw` / `timeout` / `oom` / `stack` / `too_large` です。

失敗時の JSON のキー:

```json
{
  "code": "syntax", "name": "SyntaxError", "message": "unexpected token in expression: ';'",
  "line": 3, "column": 9, "stack": "  at script:3:9",
  "sourceLine": "let c = ;", "caret": "        ^",
  "value": null,
  "logs": [], "logsTruncated": false, "logsDropped": 0,
  "results": [],
  "codeFrame": "```\n  |\n2 | let c = ;\n  |         ^\n```"
}
```

整形の規則:

- 位置は **1 始まりの行・列**（`line` / `column`）。構文エラーには `sourceLine`（該当行）と `caret`（`^` を行内の位置に置いた行）が付きます。`B12` は 2 行目の `;` の下に `^` が来ることを確認しています。
- QuickJS の column は UTF-8 バイト位置なので、全角文字を含む行では文字位置に直して `column` に入れます。`caret` の空白は**表示幅**（全角は 2）で数えます（`B17`）。
- 長い行の `sourceLine` は 200 文字の窓に切り、窓の外は `…` で示します（列が窓の外なら左へずらす）。`sourceLine` / `caret` / `message` に ANSI は入れません。
- `codeFrame` は `sourceLine` と同じ窓・同じ切り出しを ASCII ガター（`|`）付きで描いたフレームです（手書き、ANSI なし、行番号の桁数は行番号から計算、表示幅 120 以内）。Markdown のコードフェンスで囲み、内容に 3 連以上のバッククォートがあれば 5 個のフェンスに切り替えます（`B16`）。
- `codeFrameAnsi` は `execute` の `ansi: true` のときだけ入る、annotate-snippets の styled レンダラによる ANSI 付きフレームです（既定はキー自体が出ません。`B18`）。
- `name` は 256 バイト、`message` は 4096 バイトで切り、切ったときは末尾に `…` を付けます。
- `stack` は上位 10 フレーム・合計 8 KiB。`eval_script` は `script`、ホスト関数や rquickjs 内部は `native` と表記します（`B11`: 10 行以下）。
- `message` / `stack` にホストの実パス（`C:\...` と `/build`）を出しません（`B11` / `B12` / `B15` で検査）。
- **エラー時も `logs` を返します**（例外前に出したログを捨てません。`B14`）。同様に、それまでに集めた `results[]` も返します（`timeout` / `oom` でも途中の `raw` 出力が残ります。`A17` / `A18`）。`--mcp-max-response` の上限はここでも適用されます。
- 位置が取れない構文エラーは `line` / `column` / `caret` を `null` にし、`code: "syntax"` は維持します。
- 暴走しても**プロセスは生き残ります**（`C16` のタイムアウト後、`C22` のスタック後、グループ C の後で既定サーバが生存）。

## 診断のローカル描画（stderr）

`execute` が失敗したとき、JSON 応答を**書いた後**に stderr へ枠付きの診断を出せます。stdout は JSON-RPC 専用のままです。

| フラグ | 既定 | 意味 |
|---|---|---|
| `--render-errors=auto\|always\|never` | `auto` | stderr に枠を描くか（`auto` は stderr が TTY のときだけ） |
| `--color=auto\|always\|never` | `auto` | 色。優先順位: 明示フラグ > `NO_COLOR`（非空）> `CLICOLOR_FORCE` / `FORCE_COLOR`（非空かつ `0` 以外）> `CLICOLOR=0` > TTY と端末能力。`NO_COLOR=""` は未設定扱い。`auto` は環境変数を尊重し、`always` / `never` / `--no-color` だけが上書きする（`--color=auto` と未指定は同じ経路） |
| `--no-color` | | `--color=never` の別名 |
| `--ascii` | 無効 | 罫線を ASCII にする（既定は Unicode） |
| `--width N` | stderr の端末幅（取れなければ 120、最小 40） | 枠の最大表示幅（超える場合は表示幅で切り `…`） |
| `--context-lines N` | `1` | エラー行の前後 N 行を文脈に出す（`0` でもキャレット行は必ず出す） |
| `--no-progress` | 無効 | `psexec.runAll` の進捗バーを出さない（`NO_PROGRESS` 非空・`TERM=dumb` でも抑止） |

- 描画は annotate-snippets（色は anstream の `AutoStream` を stderr に 1 回だけ生成）で行い、タイトル行は出しません。`message` は枠とは別の行に素で出します。
- 枠の前後に空行を 1 行ずつ置きます（`[trace]` と混ざっても区切れるように）。
- JSON の `codeFrame` / `sourceLine` / `caret` / `message` には ANSI を入れません（`--color` は stderr 描画だけに効きます）。
- `tests/diag.ps1` が `--render-errors` 各値・色（`NO_COLOR` / `FORCE_COLOR` の優先順位）・ASCII・幅 40・文脈 0 行・全角を確認します。
- `psexec_rs mcp` のログは `--log-level` / `--debug` / `--log-file` / `--log-append` / `--log-max-bytes`（`PSEXEC_RS_TRACE=1` は trace）で制御し、指定時は `execute` の結果に `logFile` が入ります。`info` では `execute` ごとに `[i] exec start` / `[i] exec end code=... ms=...`、`run` ごとに `[i] run end host=... exit=-10 mapped=-14 clamped=1 ms=...` を出します（`mapped` は MCP 層で `-14` に読み替えた後の値。既定 `warn` では出ません）。詳細は `docs/TROUBLESHOOTING.md` の「ログ」を参照してください。

## 制限

`--mcp-*` で上書きできます（既定は「普通のスクリプトが通る」側）。起動時に検証し、型不正・未知の `--mcp-*` は stderr に出して終了コード 2 で起動失敗します。

| フラグ | 既定 | 意味 |
|---|---|---|
| `--mcp-js-time-limit` | 30000 | **JS 1 区間**の実行時間（ms）。ホスト呼び出しの前後で張り直す |
| `--mcp-time-limit` | 360000 | **スクリプト全体**の締切（ms）。クランプと `remaining` 判定に使う |
| `--mcp-mem-limit` | 67108864 | JS ヒープ（バイト）。`0` で無制限 |
| `--mcp-stack-size` | 2097152 | スタック（バイト） |
| `--mcp-max-logs` | 1000 | `console.*` の件数上限 |
| `--mcp-max-log-bytes` | 4096 | 1 件の上限（超えたら `…`） |
| `--mcp-max-logs-total` | 262144 | ログ合計バイト |
| `--mcp-max-body` | 1048576 | 戻り値の上限 |
| `--mcp-max-code` | 262144 | 入力スクリプトの上限 |
| `--mcp-max-response` | 4194304 | `execute` 応答の `results[]` 累積上限（バイト）。超えた結果は stdout/stderr を置換 |

- **`execute.timeout_sec` の優先**: `timeout_sec` があれば `limits.total_time_ms = clamp(timeout_sec, 1, 3600) * 1000`、無ければ `--mcp-time-limit`。`psexec.limits.totalTimeMs` はこの実効値です。`jsTimeMs` は変わりません。
- **締切はホスト呼び出しにも共有します。** `psexec.run` / `runAll` / `hosts` は開始前に残り時間を見て、`psexec.run` のクランプは setup 完了後（`svc-start` 直前）に残り時間を測り直して `min(timeout_sec, 残り秒)` を子の `-t` に渡します（`C17` / `C17b`）。`timeout_sec` は setup を含む壁時計です。
  - クランプしたときは結果に `timeoutClamped: true` と `timeoutEffectiveMs` が入ります（`C17`）
  - クランプに由来して子が時間切れ（`-10`）になった場合は `-14` に読み替えます（`C17`）
  - 残り秒は切り捨て（最大 999ms は捨てる）。setup で残り 1 秒未満（0 を含む）になれば子を起動せず、`run` は `{ok:false, setupMs, error:{code:"timeout", reason:"deadline"}}` を返します（`C17c`）。サービス作成済みなら Guard が掃除します
  - 既に締切を過ぎていれば、その呼び出しは始めません。`runAll` の残り項目も同じ `{code:"timeout", reason:"deadline"}` です（`C18`）
- **2 本の予算は別物**: `--mcp-js-time-limit`（既定 30 秒）は割り込みハンドラが**JS 実行中だけ**見ます。`psexec.run` / `runAll` / `hosts` の前後で 30 秒から張り直すので、ホスト呼び出しが長くても JS 予算を食いません（`A2c`）。`--mcp-time-limit`（既定 360 秒）は**スクリプト全体**の締切で、`timeout_sec` のクランプと「もう始めない」判定に使います。`while(true){}` は既定で 30 秒で止まり、6 分は待ちません（`A1b`）。
- **JS の時間制限は子プロセスを切らない**: JS 予算が止めるのは JS スレッドだけです。実行中の子プロセス自体は `psexec.run` に渡した `timeout_sec`（クランプ後は `-t` として渡る）で切れます。JS を打ち切ってもサーバのプロセスは生き続けます（`C16` / `C22`）。
- **ログの切り詰め**: `--mcp-max-logs 5` で 20 件出した場合、5 件を残して 15 件を捨て、`logsTruncated: true`、`logsDropped: 15` になります（`C20`）。1 件が `--mcp-max-log-bytes` を超えたら末尾 `…` 付きで切り、`logsTruncated: true` になります。
- **戻り値の切り詰め**: `return` の JSON が `--mcp-max-body` を超えたら文字列として UTF-8 境界で切り、`resultTruncated: true` を付けます（`C21`）。`raw` 使用時は 4 の倍数境界に丸め、base64 文字列そのものの `return` は 4 の倍数文字の復号可能な base64 を返します（`A21`）。
- **レスポンス総量の切り詰め**: `results[]` の累積が `--mcp-max-response` を超えたら、その結果の `stdout` / `stderr` を `[... truncated: response budget]` に置換し、`stdoutTruncated` / `stderrTruncated` を `true` にします。JSON の構造と件数は変えないので、クライアントは常にパースできます（`A2d`）。
- Runtime/Context は**リクエストごとに作り直す**ので、OOM 後も次の実行に影響しません。
- 暴走は**プロセスを殺さず** `isError` で返します。

## 終了コード表

MCP 経由で見える終了コードです。`exit_code`（`psexec_run`）／`exitCode`（`execute` の `results[]`）にそのまま入ります。

| 値 | 意味 |
|---|---|
| `-6` | サービスの登録・起動失敗（`StartServiceW` 失敗を含む） |
| `-9` | リモートでの起動失敗 |
| `-10` | 子プロセス自身の `-t` 超過（`timeout_sec` を `-t` として渡した結果） |
| `-11` | Ctrl-C による中断 |
| `-12` | 認証失敗（資格情報が違う / サービスログオン失敗） |
| `-13` | 非昇格（CLI が接続前に検出。MCP からは `psexec_run` / `execute` の入口で `isError` になる） |
| `-14` | MCP 側の `timeout_sec`（wall-clock）による打ち切り。クランプ由来の `-10` もここへ寄せる |

`StartServiceW` 失敗の error は `StartServiceW: <msg> (service=<name> exe=<remote path>)` で、`exitCode: -6`・`ok: false` になります。1053（`ERROR_SERVICE_REQUEST_TIMEOUT`）では exe の有無で「転送ファイルが見つかりません（AV 隔離の可能性）」／「起動直後に終了しました（依存 DLL 不在などの可能性）」のヒントを error レベルで `[!] run hint host=... hint=...` に出します（`0xC0000135` などは SCM からは 1053 としか見えないためヒントで補う）。ログには `[!] run error host=... code=-6 error=...` も error レベルで出ます。

`-14` は `-10` と**別の値**です。`-10` は「子自身のタイムアウト（`-t`）で落ちた」、`-14` は「MCP/スクリプトの締切で打ち切った」を意味します。同じ値にすると、呼び出し側が「子が自分でタイムアウトした」のか「呼び出し側が打ち切った」のかを区別できなくなります（`C17` で `-14` と `timeoutClamped: true` を確認）。

## 既知の制約

- **サンドボックスではない**: JS から FS・ネットワークは触れませんが、`psexec.run` / `runAll` の実行権限は SMB 経由のリモート実行そのものです。`--allow-host` で絞ってください。
- **`-l` の deny-only はセッションユーザーの昇格状態に依存する**: `Limited`（フィルタ済み）なら Administrators が deny-only になりますが、UAC 無効環境の `Default` では Administrators が有効のまま Low 整合性だけが付きます（`-l` が効いていないわけではありませんが、Limited より制限が緩い）。`Full` は防御的分岐で実機到達不能です。詳細は [`docs/TROUBLESHOOTING.md`](TROUBLESHOOTING.md) の `-l` 節と [`docs/VERIFICATION.md`](VERIFICATION.md) を参照してください。
- **対話入力なし**: 子の stdin は `null` です。`interactive` で起動はできますが文字は送れません。
- **ストリーミングなし**: 実行完了まで待ってから 1 回で返します。長時間の出力はまとめて届きます。
- **`host: "*"` の既定並列は `psexec_run` で 16**: 直列では 659 台で 1 時間以上かかるためです（`--parallel` を明示すればそれを尊重）。`execute` の `psexec.runAll` の既定は 1 並列で、`parallel` は 16 でクランプします。
- **タイムアウトは上限 3600 秒**: `psexec_run` の未指定は 300 秒。3600 を超える指定は 3600 にクランプし、stderr に警告を出します。
- **`timeout_sec` / `-t` の実用下限は 3 秒程度**: サービス起動だけで 700ms 前後かかるため、コールド時の 3 秒未満は子の出力前に時間切れになりやすい。
- **`timeout_sec` の構造上の下限は 2 秒（1 秒は必ず `deadline`）**: 子へ渡す `-t` の実効秒は残りミリ秒の切り捨てで、最大 999ms を捨てる。`timeout_sec: 1` は setup 後に残り 1 秒を割り、子を起動せず `{code: "timeout", reason: "deadline"}` で返る。
- **`timeout_sec` の超過は後始末コストとして許容**: タイムアウト後のサービス停止・削除・exe 削除の再試行で `durationMs` が予算を最大 3 秒程度上回ることがある。並列実行ではホストごとに後始末が重なるため増え得る。
- **`-i` への入力は不可**（子の stdin が `null` のため）。
- **`-x` の目視確認は不可**: 画面表示の確認はクライアント側からはできません。
- **`psexec.hosts` はドメイン参加環境と DC 到達が必須**: ワークグループでは `code: "args"`、DC 不達では `code: "win32"` になります。

## テスト

```powershell
# フル（管理者 PowerShell で実行。SMB 実行も検証）
powershell -File tests\mcp.ps1

# プロトコル・Code Mode のみ（SMB 非依存。CI 用）
powershell -File tests\mcp.ps1 -NoExec
```

- `-NoExec` は **SMB を実行するケースを skip** します: `psexec_run exit_code=0`、`A2`〜`A7`、`A2e`、`A11`〜`A14`、`A16`〜`A19`、`A21`〜`A24`、`C17`、`C17b`、`C17c`、`C18`、および非昇格の `psexec_run` メッセージ。
- 非管理者で実行した場合も SMB ケースは skip され（失敗にはなりません）、`execute` は非昇格のため skip されます。CI は `-NoExec` で実行します。
- 実測: フル **pass 91** / `-NoExec` **pass 52**（`ALL OK`）。`tests/diag.ps1` は別途 **pass 15**、`tests/log.ps1` は **pass 23**、`tests/sweep.ps1` は **pass 10**。
- 各 stdout 行は `ConvertFrom-Json` を通します。非 JSON は即 FAIL（stdout 汚染の検出。`A8b` は `console.log` + 例外時の生応答行が JSON であることを確認）。

### ケース ID 対応表

| ID | 内容 |
|---|---|
| `A1` | `1+1` → `return: 2` |
| `A2` | `psexec.run` で `echo hi` → `exitCode: 0` |
| `A1b` | 既定のまま `while(true){}` → 35 秒未満で `code: "timeout"`（6 分待たない） |
| `A2b` | `timeout_sec` 省略の既定 `run` → `timeoutClamped: false`、`timeoutEffectiveMs: 300000` |
| `A2c` | `--mcp-js-time-limit 1000` でも 3 秒のホスト呼び出しは切られず `timeoutClamped: false` |
| `A2d` | `--mcp-max-response 65536` + 3 ホスト大出力 → JSON はパース可能、`stdoutTruncated: true` |
| `A2e` | `--mcp-max-response 65536` + `raw` 2 ホスト → base64 後の長さで判定され `stdoutBase64` がマーカーの base64 に置換 |
| `A3` | `exit 3` → `exitCode: 3`（`ok: false`） |
| `A4` | stdout / stderr の分離 |
| `A5` | `runAll` 2 ホスト `parallel: 2` → 入力順・両方 `ok: true` |
| `A6` | `--allow-host 127.0.0.1` で `runAll(["127.0.0.1", 許可外])` → 許可外だけ `ok: false` |
| `A7` | 同じホストを 2 回実行（sweep 1 回の回帰） |
| `A8` | `console.log` は `logs` へ、子の stdout と混ざらない |
| `A8b` | `console.log` + 例外時の生応答が JSON のみ |
| `A9` | `psexec.limits.jsTimeMs === 30000` かつ `totalTimeMs === timeout_sec * 1000` |
| `A10` | `\uXXXX` の日本語リテラル往復 |
| `A11` | `encoding: "cp932"` で CP932 を流す → 化けない |
| `A12` | `encoding: "utf8"` で UTF-8 を流す → 化けない |
| `A13` | `encoding: "raw"` → `stdout`/`stderr` は `null`、`stdoutBase64` をデコードすると元バイトと一致 |
| `A14` | `encoding` 省略（`auto`）は従来どおり（CP932 を自動判定） |
| `A15` | `encoding: "sjis"` / `"bogus"` → `code: "type"`（許容値の列挙を含む） |
| `A16` | `runAll` の `opts.encoding: "cp932"` が各要素に適用される |
| `A17` | `raw` + `execute` タイムアウト → エラー JSON の `results[0].stdoutBase64` に途中の出力が残る（`stdout` は `null`） |
| `A18` | `raw` + `oom` → 同上 |
| `A19` | `raw` + 子のタイムアウト（`exitCode: -10`）→ 部分的バイトが `stdoutBase64` に残る |
| `A20` | `psexec.hosts({encoding: "cp932"})` → `code: "type"` |
| `A21` | `raw` + `--mcp-max-body 64` → `resultTruncated: true`、`return` は 64 文字（4 の倍数）で base64 復号可能（48 バイト） |
| `A22` | `raw` のオブジェクト `return` + `--mcp-max-body 64` → 壊れた JSON から正規表現で抜いた `stdoutBase64` が 4 の倍数（44 文字）で復号成功 |
| `A23` | 2 回連続実行の trace で `orphans-start` < `copy` < `svc-create` < `orphans-join` < `svc-start`、`sweep_ms > 0` |
| `A24` | 既定実行と `-e` の子環境が呼び出し元プロファイル（`$env:USERPROFILE`）を使い、`-s` は `systemprofile` になる |
| `B16` | `codeFrame` が ASCII・ANSI 無し・フェンス付き・120 表示幅以内（既定で `codeFrameAnsi` 無し） |
| `B17` | 全角を含む行: `column=10`（文字位置）、`caret` の空白 11（表示幅）、`codeFrame` の桁が一致、各フィールドに ESC 無し |
| `B18` | `execute` の `ansi: true` で `codeFrameAnsi` が付き ESC を含む（`sourceLine` / `caret` は ANSI 無し） |
| `B11` | `throw new Error` → `code: "error"`、`line`/`column` が整数、`stack` 10 行以下、ホストパスなし |
| `B12` | 構文エラー → 2 行目、`caret` が `;` の下、`logs` 空、ホストパスなし |
| `B13` | `throw 42` → `code: "throw"`、`value: 42` |
| `B14` | 例外前に出したログが残る |
| `B15` | スタック超過 → `code: "stack"`、ホストパスなし |
| `C16` | タイムアウト → `code: "timeout"`、続けて `1+1` が通る、プロセス生存 |
| `C17` | `--mcp-time-limit 4000` + `timeout_sec: 60` → クランプされ `-14`、`timeoutClamped: true` |
| `C17b` | `timeout_sec: 5` + 長時間コマンド → `durationMs <= 5500`、`setupMs` あり、`timeoutEffectiveMs < 5000` |
| `C17c` | `timeout_sec: 1` で setup が予算を消費 → 子を起動せず `reason: "deadline"`、サービス/exe の孤児なし |
| `C18` | `runAll` の締切切れ残り要素 → `error.code: "timeout"`、`reason: "deadline"` |
| `C19` | `--mcp-max-code 5000`: 5000 バイトは実行、5001 バイトは `too_large` |
| `C20` | ログ 20 件 → `logsTruncated: true`、`logsDropped: 15` |
| `C21` | 巨大な `return` → `resultTruncated: true`、U+FFFD なし |
| `C22` | スタック超過後もプロセス生存 |

`tests/mcp.ps1` の `=== MCP execute limits ===`（別サーバ、`--mcp-js-time-limit 500` と小さい上限）は `timeout` / `stack` / `oom` / `too_large` / ログ切り詰め / `resultTruncated` / エラー後の復帰を確認します。`=== MCP protocol ===` は initialize / tools/list / ping 相当の通知無視 / unknown method / parse error / `psexec_run` / `psexec.hosts` / allow-host ガードを確認します。`=== MCP StartServiceW failure/hint ===`（管理者・非 `-NoExec`）は 1053 注入で `exitCode: -6`、`ok: false`、error レベルの `run error` / `run hint` を確認します。
