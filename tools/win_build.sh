#!/usr/bin/env bash
# WSL 側を正として、Windows ローカルのミラーを作り直してから Windows cargo を実行する。
#
# 背景: WSL の UNC パス（\\wsl.localhost\...）上で Windows の rustc はロック
# ファイルを作れず、環境変数も WSL→Windows に伝播しない。そのため「ソースは
# WSL、ビルドは C: ローカル」に固定し、毎回ミラーを捨てて作り直す（2つの木の
# 分岐を防ぐ）。
#
# 使い方:
#   tools/win_build.sh check
#   tools/win_build.sh build --release
#   tools/win_build.sh clippy
set -euo pipefail

SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DST="/mnt/c/Users/user/AppData/Local/Temp/psexec_rs-build"
CARGO="/mnt/c/Users/user/.cargo/bin/cargo.exe"

if ! command -v rsync >/dev/null 2>&1; then
    echo "rsync が必要です (sudo apt install rsync)" >&2
    exit 1
fi

mkdir -p "$DST"
# --delete で WSL 側に無いファイルをミラーからも消す（削除の追随）。
rsync -a --delete \
    --exclude 'target' \
    --exclude '.git' \
    --exclude 'Other' \
    --exclude '*.exe' \
    "$SRC"/ "$DST"/

cd "$DST"
exec "$CARGO" "$@"
