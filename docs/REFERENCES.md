# 参考実装と出典

本プロジェクトは以下の実装・資料を参照しています。コードを写した場合は出典をここに記録します。

## arimaqz/RustExec

- URL: https://github.com/arimaqz/RustExec
- ライセンス: **MIT** (Copyright (c) 2026 RustExec contributors)
- 参照範囲: 設計の参照のみ（コードは含まない）。ジョブオブジェクト、接続元検証、起動後削除マーク
- 採用した設計:
  1. サービスは `CreateServiceW` 直後に `DeleteService` する（異常終了でも SCM に残らない）
  2. Ctrl-C は kill-on-close ジョブオブジェクトでプロセスツリーごと停止する
  3. パイプ接続元を検証し、ストリーム接続が制御パイプと同一主体か確認する
  4. `windows-sys` を使い、newtype 変換の往復をなくす

MIT ライセンスのため、出典明記のうえ利用可能。ただし Microsoft バイナリおよび
その逆コンパイル表現に対する権利は含まれません。
