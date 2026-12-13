#!/usr/bin/env bash
# WSL 側を正として Windows のミラーへ同期し、Windows の cargo でビルドする。
# 使い方: scripts/sync_build.sh [debug]
#   CARGO を環境変数で指定すると、そのパスを直接使う。
#   TOOLCHAIN で rustup のツールチェーンを指定できる（既定: stable-x86_64-pc-windows-msvc）。
#
# 注意: PATH 上の rustc が cargo と別のツールチェーンだと、cargo が渡す TARGET と
# 実際のリンカが食い違い、C 依存（rquickjs 等）のリンクが LNK2019（__mingw_*）で
# 落ちる。`rustup run <toolchain> cargo` で cargo と rustc を一致させる。
set -uo pipefail

SRC="$HOME/Closet/Psexec_rs"
DST="/mnt/c/Temp/psexec_rs-build"
PROFILE="${1:-release}"
LOG="/tmp/psexec_build.log"
TOOLCHAIN="${TOOLCHAIN:-stable-x86_64-pc-windows-msvc}"

# Windows 側のプロファイルを WSL パスに変換する（実名は実行時に解決）
WINPROFILE=$(/mnt/c/Windows/System32/cmd.exe /d /c "echo %USERPROFILE%" 2>/dev/null | tr -d '\r')
if [ -z "$WINPROFILE" ]; then
  echo "Windows の USERPROFILE を取得できません" >&2
  exit 1
fi
WINHOME=$(wslpath -u "$WINPROFILE")

if [ -n "${CARGO:-}" ]; then
  BUILD=("$CARGO")
else
  RUSTUP="$WINHOME/.cargo/bin/rustup.exe"
  if [ ! -x "$RUSTUP" ]; then
    echo "rustup が見つかりません: $RUSTUP" >&2
    exit 1
  fi
  BUILD=("$RUSTUP" run "$TOOLCHAIN" cargo)
fi

mkdir -p "$DST"
rsync -a --delete \
  --exclude '/target/' --exclude '/.git/' --exclude '/Other/' --exclude '/docs/removed/' \
  "$SRC/" "$DST/"

if [ "$PROFILE" = release ]; then FLAG="--release"; else FLAG=""; fi

cd "$DST"
"${BUILD[@]}" build $FLAG 2>&1 | tee "$LOG" | tail -5

if grep -qE '^error(\[|:)' "$LOG"; then
  echo "--- エラー件数: $(grep -cE '^error(\[|:)' "$LOG") ---"
  exit 1
fi
