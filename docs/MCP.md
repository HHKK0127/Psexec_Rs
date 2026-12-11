# MCP サーバ

`psexec_rs mcp` は [MCP](https://modelcontextprotocol.io/)（Model Context Protocol）サーバとして動作し、LLM クライアントからリモート実行を呼び出せるようにします。JSON-RPC 2.0 を stdio 上で直接実装しており、MCP SDK や追加クレートは使いません。

対応メソッドは `initialize` / `tools/list` / `ping` / `tools/call` の 4 つです。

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
- 出力（stdout / stderr の合計）は 256KB で切り詰め、その旨を本文に付けます。
- 子プロセスの stdin は `null` です。対話入力はできません。

## 制限

- **ストリーミングなし。** 実行完了まで待ってから 1 回で返します。長時間の出力はまとめて届きます。
- **`-i` への入力は不可。** 子の stdin が `null` のため、`interactive` で対話セッションを起動しても文字を送れません。起動だけは可能です。
- **`-x` の目視確認は不可。** 画面表示の確認はクライアント側からはできません。`-x` を使う場合は手元で実行してください。
- **タイムアウトは上限 3600 秒。** 未指定は 300 秒です。3600 を超える指定は 3600 にクランプし、stderr に警告を出します。
- 診断メッセージはすべて stderr に出します。stdout には JSON-RPC だけを書きます。

## 予約語

`mcp` と `cred` は予約語で、PsExec の引数として解釈する前に処理されます。同名のローカルプログラムを実行したい場合は `.\mcp` / `.\cred` のようにパスで指定してください。

```powershell
# ローカルの mcp.exe を実行したい場合
psexec_rs \\srv01 .\mcp /?
```
