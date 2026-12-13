# AGENTS.md

Psexec_rs の開発作業でエージェントが守る規約。作業規約・報告フォーマット・出力規約をここに集約する。

## 作業規約

- 作業ブランチは **`main` 直**。枝を作らない（履歴書き換え時に merge が混ざるため）
- **1 項目 = 1 コミット**。混ぜない。メッセージは `M4-8: ...` のように項目IDを先頭に置く
- **各コミットの前に `cargo build --release` が 0 エラー 0 警告**であること。警告を残したまま次へ進まない
- `cargo test --release` も通すこと
- 各段階で `git push origin main` してよい。ユーザーの指示があれば必ず push する
- **タグを打つ前に、その HEAD の CI が success であることを確認する**
- `Co-authored-by` は付けない。author は `HHKK0127 <269357119+HHKK0127@users.noreply.github.com>`
- Windows ビルドは `scripts/sync_build.sh`（ミラー `C:\Temp\psexec_rs-build`）経由。ミラーを直接編集しない
- 指示された順序を守る。飛ばさない
- 推測で API を書かない。`windows-sys` の実シグネチャを確認し、不明ならエラーをそのまま貼って止まる
- 未実装フラグは stderr に警告して続行する（`Err` にしない）。ただし**実装済みフラグの不正入力はエラー**にする（例: `-c` の対象がローカルに無ければ `-2`）

## 報告フォーマット

各項目ごとに:

```
## <項目ID> 結果
- 変更ファイルと要点
- cargo build --release: エラー数 / 警告数
- cargo test: passed 数
- 受け入れ項目ごとの実測値
- 詰まった点と回避策
```

ライセンス項目は追加で:

```
## L 結果
cargo metadata license: <値>
LICENSE-MIT / LICENSE-APACHE / NOTICE: あり/なし
LICENSE: あり/なし
LICENSE-APACHE 行数: <n> / yyyy 残存: <n>
README の LICENSE 単体参照: <件数>
cargo tree で見慣れない依存: <あれば>
```

## 出力規約

### 日時の記載

応答の先頭に、その時点の日時を `[YYYY-MM-DD HH:MM JST]` 形式で1行だけ置く。

```
[2026-12-09 14:32 JST]
## M4-8 結果
...
```

- 日時は**推測せず、毎回コマンドで取得する**。会話の文脈や直前の値を流用しない
  - WSL: `date '+%Y-%m-%d %H:%M %Z'`
  - 取得結果のタイムゾーンが `JST` でない場合も、そのまま記載して `JST` に読み替えない
- シェルが使えない場合は `[YYYY-MM-DD HH:MM 不明]` と書く。空欄にしない
- 報告フォーマットの見出し、E2E の各結果行、ログの各事象にも同じ形式で時刻を付ける
  - 例: `[2026-12-09 14:35 JST] --- system  nt authority\system  ok`
- 作業の所要時間を書く場合は、開始と終了の2点を実測して差分で書く。体感で書かない
- 日時を付けるのは**応答とログのみ**。コミットメッセージ、README、ソースのコメントには付けない（git とファイル側が持つ）

### 文書の匿名化

`docs/` と `README.md` に実環境の値を書かない。以下に置き換える。

| 実値 | 表記 |
|---|---|
| ドメイン | `example.local` / `DOMAIN` |
| ユーザー | `user` |
| DC | `DC01` |
| グローバル IP・検証用 IP | `192.0.2.10` |
| メール | `user@example.com` |

社内ホスト名（`ALICE` 等）は残してよい。実値を残したい場合は `docs/VERIFICATION.local.md` を作り `.gitignore` に入れる。
