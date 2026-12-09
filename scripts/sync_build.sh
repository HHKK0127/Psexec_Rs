#!/usr/bin/env bash
# WSL 側を正として Windows のミラーへ同期し、Windows の cargo でビルドする。
# 使い方: scripts/sync_build.sh [debug]
set -uo pipefail

SRC="$HOME/Closet/Psexec_rs"
DST="/mnt/c/Temp/psexec_rs-build"
PROFILE="${1:-release}"
LOG="/tmp/psexec_build.log"

mkdir -p "$DST"
rsync -a --delete \
  --exclude '/target/' --exclude '/.git/' --exclude '/Other/' --exclude '/docs/removed/' \
  "$SRC/" "$DST/"

CARGO="/mnt/c/Users/user/.cargo/bin/cargo.exe"
if [ "$PROFILE" = release ]; then FLAG="--release"; else FLAG=""; fi

cd "$DST"
"$CARGO" build $FLAG 2>&1 | tee "$LOG" | tail -5

if grep -qE '^error(\[|:)' "$LOG"; then
  echo "--- エラー件数: $(grep -cE '^error(\[|:)' "$LOG") ---"
  exit 1
fi
