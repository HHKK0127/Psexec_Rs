#!/usr/bin/env bash
# WSL 側を正として Windows のミラーへ同期し、Windows の cargo でビルドする。
# 使い方: scripts/sync_build.sh [debug]
#   CARGO を環境変数で指定すると、そのパスを使う（実名を含めずに済む）。
set -uo pipefail

SRC="$HOME/Closet/Psexec_rs"
DST="/mnt/c/Temp/psexec_rs-build"
PROFILE="${1:-release}"
LOG="/tmp/psexec_build.log"

# Windows 側のプロファイルを WSL パスに変換する（実名は実行時に解決）
if [ -z "${CARGO:-}" ]; then
  WINPROFILE=$(/mnt/c/Windows/System32/cmd.exe /d /c "echo %USERPROFILE%" 2>/dev/null | tr -d '\r')
  if [ -z "$WINPROFILE" ]; then
    echo "Windows の USERPROFILE を取得できません。CARGO を環境変数で指定してください" >&2
    exit 1
  fi
  WINHOME=$(wslpath -u "$WINPROFILE")
  CARGO="$WINHOME/.cargo/bin/cargo.exe"
fi

if [ ! -x "$CARGO" ]; then
  echo "cargo が見つかりません: $CARGO" >&2
  exit 1
fi

mkdir -p "$DST"
rsync -a --delete \
  --exclude '/target/' --exclude '/.git/' --exclude '/Other/' --exclude '/docs/removed/' \
  "$SRC/" "$DST/"

if [ "$PROFILE" = release ]; then FLAG="--release"; else FLAG=""; fi

cd "$DST"
"$CARGO" build $FLAG 2>&1 | tee "$LOG" | tail -5

if grep -qE '^error(\[|:)' "$LOG"; then
  echo "--- エラー件数: $(grep -cE '^error(\[|:)' "$LOG") ---"
  exit 1
fi
