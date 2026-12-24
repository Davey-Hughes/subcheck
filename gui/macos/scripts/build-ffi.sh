#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -gt 1 ]; then
  echo "usage: $0 [debug|release]" >&2
  exit 2
fi

profile=${1:-debug}
case "$profile" in
  debug|release) ;;
  *)
    echo "usage: $0 [debug|release]" >&2
    exit 2
    ;;
esac

REPO_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)
TARGET="aarch64-apple-darwin"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
OUT_DIR="$REPO_ROOT/gui/macos/Core/Generated"

# Xcode links libsubcheck_ffi.a from the checkout's own target/, wherever cargo was told to build
# (SUBCHECK_RUST_TARGET_DIR in gui/macos/Config/Base.xcconfig). With CARGO_TARGET_DIR naming another
# directory this script would pass and Xcode then fail to link, or link the library an earlier
# build left in target/, so it stops here instead. A CARGO_TARGET_DIR that is that directory, by
# its own name or through a link, is fine; target/ is made first because a fresh checkout has none,
# and a directory that is not there cannot be resolved to compare.
if [ "$TARGET_DIR" != "$REPO_ROOT/target" ]; then
  mkdir -p "$REPO_ROOT/target"
  given=$(cd "$TARGET_DIR" 2>/dev/null && pwd -P) || given=
  linked=$(cd "$REPO_ROOT/target" 2>/dev/null && pwd -P) || linked=
  if [ -z "$given" ] || [ "$given" != "$linked" ]; then
    echo "error: CARGO_TARGET_DIR is $TARGET_DIR, but Xcode links libsubcheck_ffi.a from $REPO_ROOT/target (gui/macos/Config/Base.xcconfig): unset it for this build" >&2
    exit 1
  fi
fi

asr_gpu=$(printf '%s' "${SUBCHECK_ASR_GPU:-}" | tr '[:upper:]' '[:lower:]')
cargo_features=()
case "$asr_gpu" in
  ""|off|none|false|0) ;;
  metal)
    cargo_features=(--features asr-metal)
    ;;
  *)
    echo "error: unsupported SUBCHECK_ASR_GPU='$SUBCHECK_ASR_GPU' (expected 'metal' or unset)" >&2
    exit 2
    ;;
esac

cargo_args=(
  build
  --manifest-path "$REPO_ROOT/Cargo.toml"
  --locked
  --package subcheck-ffi
  --target "$TARGET"
)
if [ "$profile" = "release" ]; then
  cargo_args+=(--release)
fi
if [ "${#cargo_features[@]}" -gt 0 ]; then
  cargo_args+=("${cargo_features[@]}")
fi

# whisper.cpp's ggml is compiled for the CPU of the machine that builds it (-mcpu=native, and each
# extension that CPU is found to have) unless GGML_NATIVE is off, and whisper-rs-sys's build script
# hands cmake every GGML_ variable in the environment. The library built here goes into an app that
# other Macs run, so it is off: ggml then gets the compiler's own baseline for the target, the first
# Apple Silicon. A GGML_NATIVE already set is kept. The build script does not ask cargo to run it
# again when the variable changes, so a target directory that holds an earlier build keeps that
# build's whisper.cpp until `cargo clean -p whisper-rs-sys` (with this build's --target and
# profile).
export GGML_NATIVE="${GGML_NATIVE:-OFF}"

echo "==> Building subcheck-ffi ($profile, $TARGET)"
cargo "${cargo_args[@]}"

dylib="$TARGET_DIR/$TARGET/$profile/libsubcheck_ffi.dylib"
staticlib="$TARGET_DIR/$TARGET/$profile/libsubcheck_ffi.a"
[ -f "$dylib" ] || {
  echo "error: expected dylib at $dylib" >&2
  exit 1
}
[ -f "$staticlib" ] || {
  echo "error: expected staticlib at $staticlib" >&2
  exit 1
}

STAGING_DIR=$(mktemp -d "${TMPDIR:-/tmp}/subcheck-ffi-swift.XXXXXX")
cleanup() {
  rm -rf "${STAGING_DIR:?}"
}
trap cleanup EXIT

echo "==> Generating Swift UniFFI bindings"
cargo run \
  --manifest-path "$REPO_ROOT/gui/macos/bindgen/Cargo.toml" \
  --locked \
  -- generate \
  --library "$dylib" \
  --language swift \
  --out-dir "$STAGING_DIR"

mkdir -p "$OUT_DIR"
for existing in "$OUT_DIR"/*; do
  [ -e "$existing" ] || continue
  base=$(basename "$existing")
  if [ ! -e "$STAGING_DIR/$base" ]; then
    rm -f "$existing"
  fi
done
for generated in "$STAGING_DIR"/*; do
  [ -f "$generated" ] || continue
  base=$(basename "$generated")
  if [ ! -f "$OUT_DIR/$base" ] || ! cmp -s "$generated" "$OUT_DIR/$base"; then
    cp "$generated" "$OUT_DIR/$base"
  fi
done

echo "==> Generated Swift bindings in $OUT_DIR"
