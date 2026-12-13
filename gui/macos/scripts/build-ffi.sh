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
