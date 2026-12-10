# 履歴の書き換え

2026-12-10 に `git filter-repo` で履歴を書き換えた。

- `target/`（ビルド成果物、1776 ファイル）を全 80 コミットから除去
- コミット作者を `HHKK0127 <269357119+HHKK0127@users.noreply.github.com>` に統一
- 旧ブランチ `claude/dreamy-pike-37aca1` を削除（`target/` を保持していたため）

**書き換え前のクローンはそのままでは push できない。再 clone すること。**
