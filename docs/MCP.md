# MCP サーバ

`psexec_rs mcp` は [MCP](https://modelcontextprotocol.io/)（Model Context Protocol）サーバとして動作し、LLM クライアントからリモート実行を呼び出せるようにします。JSON-RPC 2.0 を stdio 上で直接実装しており、MCP SDK や追加クレートは使いません。

対応メソッドは `initialize` / `tools/list` / `ping` / `tools/call` の 4 つです。

## 前提: MCP クライアントは管理者として起動する

**MCP クライアント（Claude Desktop など）は管理者権限で起動してください。** サーバは ADMIN$ への書き込みと SCM 接続を行うため、非昇格では `psexec_run` を実行できません。

非昇格で起動した場合の挙動:

- 起動時に stderr へ1行:
  `昇格されていません。MCP クライアントを管理者として起動してください（ADMIN$ 書き込みと SCM 接続に必要）`
- `initialize` の `instructions` の先頭に `【昇格が必要】` が付く
- `psexec_run` は子プロセスを起動せず、`isError: true` と上記メッセージを返す（以前は権限不足が子プロセスの失敗コードとしてしか見えず、理由が分からなかった）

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

- `--allow-host <glob>` は任意。**未指定なら全ホストを許可**します。`*` / `?` が使え、大文字小文字は区別しません。複数回指定できます（いずれかに一致すれば許可）。許可外のホストは実行せず `isError` を返します。
- まずは `--allow-host 127.0.0.1` で試し、動作に慣れたら対象を絞った許可リストにしてください。
- パスワードは設定ファイルに書かないでください。`cred` + `--profile` を使います。

## ツール

### `psexec_run`

リモートでコマンドを実行します。

| 引数 | 型 | 対応 CLI | 備考 |
|---|---|---|---|
| `host` | string | 第1引数 | `host` / `a,b` / `*`。必須 |
| `command` | string | cmd | 必須 |
| `args` | string[] | cmd 以降 | |
| `system` | bool | `-s` | |
| `interactive` | bool \| number | `-i [session]` | 入力は不可（下記の制限） |
| `detached` | bool | `-d` | |
| `timeout_sec` | number | `-t` | 既定 300、上限 3600 |
| `working_dir` | string | `-w` | |
| `copy` | object | `-c [-f\|-v] -csrc` | `{path, force, if_newer}` |
| `affinity` | string | `-a` | |
| `priority` | string | `-low` 等 | `low`/`belownormal`/`abovenormal`/`high`/`realtime` |
| `no_profile` | bool | `-e` | |
| `env` | object | `-env` | 文字列値のみ |
| `connect_timeout_sec` | number | `-n` | |
| `profile` | string | `--profile` | `user` が必要 |
| `user` | string | `-u` | |
| `password` | string | `-p@d` | 一時ファイル経由。`cred` + `--profile` を推奨 |

`password` を渡した場合も argv には載せません。一時ファイルに書き、`-p@d` で読ませて使用後に削除します。ただし**平文が MCP のリクエストに含まれる**ため、`cred` + `--profile` の方が安全です。

### `psexec_list_hosts`

`\\*` と同じ列挙だけを行い、実行はしません。結果は改行区切りのホスト名です（ドメイン参加環境のみ）。

### `execute`（Code Mode）

`execute` はサンドボックス内の JavaScript から `psexec.*` を呼びます。スクリプトから見えるのは
`psexec.run` / `psexec.runAll` / `psexec.hosts` と `console.log` だけです（FS・ネットワークは不可）。

```js
const h = psexec.hosts();   // { hosts, total, truncated }
const r = psexec.runAll(h.hosts, { command: "cmd", args: ["/c", "hostname"], parallel: 8 });
```

#### `psexec.hosts(opts?)`

- `\\*` と同じドメイン列挙（`DsGetDcName` + `NetQueryDisplayInformation`）。**DC が必要**です。
  DC 不達は `code:"win32"`（例: `win32:1355`）、非ドメインは `code:"args"`、
  `timeoutSec` 超過は `code:"timeout"` を投げます。
- 戻り値は必ず `{ hosts, total, truncated, partial, enum_error }`。**配列を直接返しません**（無言の切り捨てを防ぐため）。
  - `total` は切り捨て前の件数。`truncated` は `opts.limit` による切り捨て。
  - `partial` は**列挙自体が途中で失敗した**ときだけ `true`（`limit` の切り捨てでは立ちません）。
  - `enum_error` は `{ context, win32, message }`。途中で失敗した API を示します（例: `NetQueryDisplayInformation`）。
    「50 台しか返らなかったのが上限のせいか、DC が途中で落ちたせいか」を区別できます。
- 引数は第1引数のみ。`undefined` / `null` は空 opts、オブジェクト以外は `TypeError`（`code:"type"`）。
  第2引数以降を渡した場合も `TypeError`。
- `opts.limit`（0 または省略で無制限）は正規化・ソートの後に適用します。整数以外・負数は `TypeError`。
- `opts.timeoutSec`（既定 60）。
- 列挙は**許可リストで絞りません**。絞り込みは実行側の責務です。`psexec.runAll` に渡すと、
  許可外ホストはその要素だけ `{ok:false, error}` になります。
- 同じ `execute` 内では列挙結果をキャッシュします（1 回だけ列挙）。

#### 実行の上限

`--mcp-*` で上書きできます（既定は「普通のスクリプトが通る」側）。起動時に検証し、型不正は起動失敗です。

| フラグ | 既定 | 意味 |
|---|---|---|
| `--mcp-time-limit` | 30000 | JS の実行時間（ms）。JS 実行開始から測る |
| `--mcp-mem-limit` | 67108864 | JS ヒープ（バイト）。`0` で無制限 |
| `--mcp-stack-size` | 2097152 | スタック（バイト） |
| `--mcp-max-logs` | 1000 | `console.*` の件数上限 |
| `--mcp-max-log-bytes` | 4096 | 1 件の上限（超えたら `…`） |
| `--mcp-max-logs-total` | 262144 | ログ合計バイト |
| `--mcp-max-body` | 1048576 | 戻り値の上限 |
| `--mcp-max-code` | 262144 | 入力スクリプトの上限 |

**締切はホスト呼び出しにも共有します。** `psexec.run` / `runAll` / `hosts` は開始前に
残り時間を見て、`timeout_sec` / `timeoutSec` を残り時間までクランプします。

- クランプしたときは結果に `timeout_clamped: true` と `timeout_effective_ms` が入ります
- 既に締切を過ぎていれば、その呼び出しは始めません。`run` は
  `{ok:false, error:{code:"timeout", reason:"deadline"}}`、`runAll` の残り項目も同じ形です
- `psexec.limits.timeMs` は実効値（`--mcp-time-limit` または `execute.timeout_sec`）です

暴走は**プロセスを殺さず** `isError` で返します。`content[0].text` は構造化 JSON です。

```json
{
  "code": "syntax", "name": "SyntaxError", "message": "unexpected token in expression: ';'",
  "line": 3, "column": 9, "stack": "  at script:3:9",
  "source_line": "let c = ;", "caret": "        ^",
  "value": null,
  "logs": [], "logs_truncated": false, "logs_dropped": 0
}
```

#### `code` は閉じた集合

| `code` | 意味 |
|---|---|
| `syntax` | 構文エラー（実行に進まない）。`line`/`column`/`source_line`/`caret` 付き |
| `error` | 実行時例外（`name` に `TypeError` 等） |
| `throw` | Error 以外の throw。`value` に JSON（循環・Symbol・BigInt は `[unserializable]`） |
| `timeout` | 時間切れ（コンパイル中も含む） |
| `oom` | メモリ上限 |
| `stack` | スタック超過（`RangeError` + "call stack"） |
| `too_large` | 入力が `--mcp-max-code` 超え |

`psexec.hosts` が投げる `type` / `win32` / `args` は別系統（ホスト API のエラー）です。

#### 整形の規則

- `name` は 256 バイト、`message` は 4096 バイトで切る
- `stack` は上位 10 フレーム・合計 8 KiB。`eval_script` は `script`、ホスト関数や rquickjs 内部は `native` と表記
- `message` / `stack` にホストの実パス（`C:\...` と `/build`）を出さない
- **エラー時も `logs` を返す**（例外前に出したログを捨てない）
- 位置が取れない構文エラーは `line`/`column`/`caret` を `null` にし、`syntax` は維持する

成功時の本文には `logs`、`logs_truncated`、`logs_dropped`、`result_truncated` が入ります。
`psexec.limits` に実効値（`Object.freeze`）を出すので、スクリプト側で分割できます。
Runtime/Context は**リクエストごとに作り直す**ので、OOM 後も次の実行に影響しません。

## 結果の形式

`psexec_run` は次のようなテキストを返します。

```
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

## クライアント切断

MCP クライアントが stdin を閉じる（切断する）と、実行中の子プロセスを停止してサーバも終了します。サービスやリモート exe が `-t` の時間まで残ることはありません。

## 一時パスワードファイル

`password` 引数を渡した場合、平文は argv に載せず `%LOCALAPPDATA%\Temp` の一時ファイル（`psexec_rs_pw_*.tmp`）に書き、`-p@d` で読ませます。

- 作成直後に「現在ユーザーのみ」の ACL（保護 DACL、所有者にフルアクセス）を付けます
- `-p@d` が読後に削除します。失敗してもサーバ側が終了時に削除します

## 制限

- **ストリーミングなし。** 実行完了まで待ってから 1 回で返します。長時間の出力はまとめて届きます。
- **`-i` への入力は不可。** 子の stdin が `null` のため、`interactive` で対話セッションを起動しても文字を送れません。起動だけは可能です。
- **`host: "*"` は既定で 16 並列**です（`parallel` を明示すればそれを尊重）。直列では 659 台で 1 時間以上かかるためです。`parallel` は 16 でクランプします。
- **`timeout_sec` で打ち切ったときの `exit_code` は `-14`** です。子プロセス自身のタイムアウト `-10` とは別の値にしてあります（「子が -10 で死んだ」と誤読しないため）。本文の末尾に「N/総数 ホスト完了」と、`timeout_sec` を上げるか分割する旨を出します。
- **`-x` の目視確認は不可。** 画面表示の確認はクライアント側からはできません。`-x` を使う場合は手元で実行してください。
- **タイムアウトは上限 3600 秒。** 未指定は 300 秒です。3600 を超える指定は 3600 にクランプし、stderr に警告を出します。
- 診断メッセージはすべて stderr に出します。stdout には JSON-RPC だけを書きます。

## 予約語

`mcp` と `cred` は予約語で、PsExec の引数として解釈する前に処理されます。同名のローカルプログラムを実行したい場合は `.\mcp` / `.\cred` のようにパスで指定してください。

```powershell
# ローカルの mcp.exe を実行したい場合
psexec_rs \\srv01 .\mcp /?
```
