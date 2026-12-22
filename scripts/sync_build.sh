#!/usr/bin/env bash
# WSL 側を正として Windows のミラーへ同期し、Windows の cargo でビルドする。
# 使い方: scripts/sync_build.sh [debug]
#   CARGO を環境変数で指定すると、そのパスを直接使う。
#
# ツールチェーンは同梱の rust-toolchain.toml（1.93.1 / msvc）で固定する。
# rustup が cwd の rust-toolchain.toml を解決し、cargo と rustc を一致させる。
# （PATH 上の rustc が別ツールチェーンだと、cargo が渡す TARGET と実際のリンカが
#  食い違い、C 依存のリンクが LNK2019（__mingw_*）で落ちる。以前はそれで失敗した。）
set -uo pipefail

SRC="$HOME/Closet/Psexec_rs"
DST="/mnt/c/Temp/psexec_rs-build"
PROFILE="${1:-release}"
LOG="/tmp/psexec_build.log"

# Windows 側のプロファイルを WSL パスに変換する（実名は実行時に解決）
WINPROFILE=$(/mnt/c/Windows/System32/cmd.exe /d /c "echo %USERPROFILE%" 2>/dev/null | tr -d '\r')
if [ -z "$WINPROFILE" ]; then
  echo "Windows の USERPROFILE を取得できません" >&2
  exit 1
fi
WINHOME=$(wslpath -u "$WINPROFILE")

# MSVC の C コンパイラ（cl.exe）が必要。rquickjs が QuickJS の C ソースを `cc` 経由で
# ビルドするため。Visual Studio Build Tools の「C++ によるデスクトップ開発」が無いと失敗する。
# （WSL から `cl` は見えないので vswhere で存在を確認する。）
VSWHERE="/mnt/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe"
CL_EXE=""
if [ -x "$VSWHERE" ]; then
  CL_EXE=$("$VSWHERE" -latest -products '*' \
    -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 \
    -find 'VC/Tools/MSVC/**/bin/Hostx64/x64/cl.exe' 2>/dev/null | tr -d '\r' | head -1)
fi
if [ -z "$CL_EXE" ]; then
  echo "cl.exe が見つかりません（Visual Studio Build Tools の「C++ によるデスクトップ開発」が必要）" >&2
  exit 1
fi

if [ -n "${CARGO:-}" ]; then
  BUILD=("$CARGO")
else
  CARGO_SHIM="$WINHOME/.cargo/bin/cargo.exe"
  if [ ! -x "$CARGO_SHIM" ]; then
    echo "cargo が見つかりません: $CARGO_SHIM" >&2
    exit 1
  fi
  BUILD=("$CARGO_SHIM")
fi

mkdir -p "$DST"
rsync -a --delete \
  --exclude '/target/' --exclude '/.git/' --exclude '/Other/' --exclude '/docs/removed/' \
  "$SRC/" "$DST/"

if [ "$PROFILE" = release ]; then FLAG="--release"; else FLAG=""; fi

# 成果物にビルド環境の実パス（`C:\Users\<user>\.cargo\...`）を残さない。
# panic メッセージのソースパスは strip では消えないので、パスを remap する。
# RUSTFLAGS を設定すると config の `target.*.rustflags` が無視されるため、`+crt-static` も明示する。
# 注意: WSL は任意の環境変数を Windows へ渡さない。WSLENV に登録して初めて cargo.exe に届く。
export WSLENV="${WSLENV:+${WSLENV}:}RUSTFLAGS"
export RUSTFLAGS="-C target-feature=+crt-static -C link-arg=/Brepro --remap-path-prefix=${WINPROFILE}=/build"

cd "$DST"
"${BUILD[@]}" build $FLAG 2>&1 | tee "$LOG" | tail -5

if grep -qE '^error(\[|:)' "$LOG"; then
  echo "--- エラー件数: $(grep -cE '^error(\[|:)' "$LOG") ---"
  exit 1
fi
