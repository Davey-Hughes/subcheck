#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -gt 1 ]; then
  echo "usage: $0 [prefix]" >&2
  exit 2
fi

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
PATCH_PATH="$SCRIPT_DIR/../patches/mpv-macvk-wid.patch"
PREFIX=${1:-${HOME}/.cache/subcheck-libmpv}

MPV_TAG="v0.42.0"
MPV_COMMIT="b0841e8c4d156b8403dc1876c4cbd9011eb583f3"

[ -f "$PATCH_PATH" ] || {
  echo "error: missing patch at $PATCH_PATH" >&2
  exit 1
}

for cmd in brew git meson ninja pkgconf shasum /usr/bin/python3; do
  command -v "$cmd" >/dev/null 2>&1 || {
    echo "error: missing required tool: $cmd" >&2
    exit 1
  }
done

patch_sha=$(shasum -a 256 "$PATCH_PATH" | awk '{print $1}')
stamp="tag=${MPV_TAG} commit=${MPV_COMMIT} patch=${patch_sha}"

deps=$("$SCRIPT_DIR/libmpv-deps.sh")

check_install() {
  local dylib="$PREFIX/lib/libmpv.2.dylib"
  local header="$PREFIX/include/mpv/client.h"
  if [ ! -f "$dylib" ] || [ ! -f "$header" ]; then
    echo "error: expected $dylib and $header" >&2
    return 1
  fi
  # Use a fresh process so previously loaded libraries cannot satisfy imports.
  /usr/bin/python3 - "$dylib" <<'PY'
import ctypes
import os
import sys

try:
    ctypes.CDLL(sys.argv[1], mode=os.RTLD_NOW)
except OSError as error:
    sys.exit(f"error: {error}")
PY
}

if [ -f "$PREFIX/.stamp" ] &&
   [ "$(cat "$PREFIX/.stamp")" = "$stamp" ] &&
   [ -f "$PREFIX/.deps" ] &&
   [ "$(cat "$PREFIX/.deps")" = "$deps" ]; then
  if check_install; then
    echo "libmpv already up to date in $PREFIX"
    exit 0
  fi
  echo "==> Cached libmpv failed validation; rebuilding"
fi

brew_prefix=$(brew --prefix)
export PKG_CONFIG_PATH="${brew_prefix}/lib/pkgconfig:${brew_prefix}/opt/vulkan-loader/lib/pkgconfig:${brew_prefix}/opt/libplacebo/lib/pkgconfig:${brew_prefix}/opt/ffmpeg/lib/pkgconfig:${brew_prefix}/opt/libass/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"

WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/subcheck-libmpv.XXXXXX")
cleanup() {
  rm -rf "${WORK_DIR:?}"
}
trap cleanup EXIT

echo "==> Cloning mpv $MPV_TAG ($MPV_COMMIT)"
git clone --quiet --depth 1 --branch "$MPV_TAG" https://github.com/mpv-player/mpv.git "$WORK_DIR/src"
actual_commit=$(git -C "$WORK_DIR/src" rev-parse HEAD)
[ "$actual_commit" = "$MPV_COMMIT" ] || {
  echo "error: expected mpv $MPV_TAG at commit $MPV_COMMIT, got $actual_commit" >&2
  exit 1
}

echo "==> Applying mpv-macvk-wid.patch"
git -C "$WORK_DIR/src" apply --check "$PATCH_PATH"
git -C "$WORK_DIR/src" apply "$PATCH_PATH"

echo "==> Configuring Meson"
meson setup "$WORK_DIR/build" "$WORK_DIR/src" \
  --prefix="$PREFIX" \
  --libdir=lib \
  --buildtype=release \
  -Dlibmpv=true \
  -Dcplayer=false \
  -Dvulkan=enabled \
  -Dbuild-date=false \
  -Dtests=false \
  -Dfuzzers=false \
  -Dmanpage-build=disabled \
  -Dhtml-build=disabled \
  -Dpdf-build=disabled \
  -Dlua=disabled \
  -Djavascript=disabled \
  -Dlibarchive=disabled \
  -Dlibbluray=disabled \
  -Drubberband=disabled \
  -Dvapoursynth=disabled \
  -Duchardet=disabled \
  -Dzimg=disabled \
  -Dlcms2=disabled \
  -Dx11=disabled \
  -Dx11-clipboard=disabled \
  -Dwayland=disabled \
  -Dcaca=disabled \
  -Dsixel=disabled \
  -Ddvdnav=disabled \
  -Dcdda=disabled \
  -Dlibcurl=disabled \
  -Dsubrandr=disabled \
  -Djpeg=disabled

echo "==> Compiling libmpv"
meson compile -C "$WORK_DIR/build"

echo "==> Installing libmpv into $PREFIX"
mkdir -p "$PREFIX"
rm -f "$PREFIX/.stamp" "$PREFIX/.deps"
meson install -C "$WORK_DIR/build" --no-rebuild
check_install
printf '%s\n' "$deps" > "$PREFIX/.deps"
printf '%s\n' "$stamp" > "$PREFIX/.stamp"

echo "==> Installed libmpv into $PREFIX"
