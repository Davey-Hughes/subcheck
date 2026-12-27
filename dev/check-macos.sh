#!/usr/bin/env bash
# The local mirror of the gui-macos job in .github/workflows/ci.yml: shell script syntax checks,
# libmpv cache tests and patched libmpv, Rust FFI + Swift UniFFI bindings, XcodeGen project generation,
# Debug unit & seeded integration tests under coverage against CI's SubcheckCore floor, and the
# Release self-contained Subcheck.app bundle + check-bundle.sh verification.
#
#   dev/check-macos.sh
#
# Keep these steps in step with gui-macos in .github/workflows/ci.yml.
#
# Needs Xcode (xcodebuild, xcrun, otool, codesign), jq, rustup (matching rust-toolchain.toml), and
# Homebrew formulae: ffmpeg, libass, libplacebo, vulkan-loader, molten-vk, meson, ninja, pkgconf,
# xcodegen. Pass SUBCHECK_ASR_GPU=metal to build whisper.cpp with Metal acceleration.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

[ "$#" -eq 0 ] || { echo "error: no arguments taken" >&2; exit 2; }

run() { echo; echo "==> $*"; "$@"; }

[ "$(uname -s)" = Darwin ] || {
  echo "error: dev/check-macos.sh runs on macOS only" >&2
  exit 1
}

# The SubcheckCore line-coverage floor, read from CI's gui-macos job so this gate cannot check a
# different threshold than CI's. Must match exactly one `swift_floor=N` line.
ci=.github/workflows/ci.yml
floor=$(sed -n 's/^ *swift_floor=\([0-9][0-9]*\)$/\1/p' "$ci")
[[ $floor =~ ^[0-9]+$ ]] || {
  echo "error: no single \`swift_floor=N\` line in $ci to read the floor from" >&2
  exit 1
}

for cmd in brew xcodegen xcodebuild xcrun jq meson ninja pkgconf cargo rustc shasum codesign otool ditto; do
  command -v "$cmd" >/dev/null 2>&1 || {
    echo "error: needs $cmd on PATH" >&2
    exit 1
  }
done

asr_gpu=$(printf '%s' "${SUBCHECK_ASR_GPU:-}" | tr '[:upper:]' '[:lower:]')
cli_args=(build --locked --release -p subcheck)
case "$asr_gpu" in
  ""|off|none|false|0) ;;
  metal)
    cli_args+=(--features asr-metal)
    ;;
  *)
    echo "error: unsupported SUBCHECK_ASR_GPU='$SUBCHECK_ASR_GPU' (expected 'metal' or unset)" >&2
    exit 2
    ;;
esac

work=$(mktemp -d "${TMPDIR:-/tmp}/subcheck-check-macos.XXXXXX")
cleanup() { rm -rf "${work:?}"; }
trap cleanup EXIT

echo; echo "==> bash -n dev/*.sh gui/macos/scripts/*.sh"
bash -n dev/*.sh gui/macos/scripts/*.sh

run rustc --version
run bash gui/macos/scripts/test-libmpv-cache.sh
run gui/macos/scripts/build-libmpv.sh

# Debug leg: build FFI + Swift bindings, run unit & integration tests, and enforce SubcheckCore line coverage.
run gui/macos/scripts/build-ffi.sh debug
run xcodegen generate --spec gui/macos/project.yml
run xcodebuild test \
  -project gui/macos/Subcheck.xcodeproj \
  -scheme SubcheckTests \
  -configuration Debug \
  -destination 'platform=macOS,arch=arm64' \
  -enableCodeCoverage YES \
  -resultBundlePath "$work/Subcheck.xcresult"

echo; echo "==> SubcheckCore coverage (floor: ${floor}%)"
summary=$(xcrun xccov view --report --json "$work/Subcheck.xcresult" | jq -r '
  [ .targets[].files[]
    | select((.path | contains("/gui/macos/Core/")) and ((.path | contains("/gui/macos/Core/Generated/")) | not)) ]
  | group_by(.path)
  | map(max_by(.coveredLines))
  | [length, (map(.coveredLines) | add // 0), (map(.executableLines) | add // 0)]
  | @tsv
')
IFS=$'\t' read -r file_count covered executable <<<"$summary"
[ -n "$file_count" ] && [ "$file_count" -gt 0 ] && [ "$executable" -gt 0 ] || {
  echo "error: no SubcheckCore coverage data found in $work/Subcheck.xcresult" >&2
  exit 1
}
pct=$(awk -v c="$covered" -v e="$executable" 'BEGIN { printf "%.2f", (c * 100.0) / e }')
echo "SubcheckCore line coverage: ${covered}/${executable} (${pct}%) across ${file_count} files (floor: ${floor}%)"
if [ $((covered * 100)) -lt $((floor * executable)) ]; then
  echo "error: SubcheckCore line coverage ${pct}% is below the ${floor}% floor" >&2
  exit 1
fi

# Release leg: build Release FFI + CLI + Subcheck.app, finish self-contained bundle, and verify all 5 checks.
# GGML_NATIVE is off for the CLI as CI has it, and as build-ffi.sh, which says why, sets it for the
# library: whisper.cpp is not tuned to this Mac's CPU.
export GGML_NATIVE="${GGML_NATIVE:-OFF}"
run gui/macos/scripts/build-ffi.sh release
run cargo "${cli_args[@]}"
run xcodegen generate --spec gui/macos/project.yml
run xcodebuild build \
  -project gui/macos/Subcheck.xcodeproj \
  -scheme Subcheck \
  -configuration Release \
  -destination 'platform=macOS,arch=arm64'

brew_prefix=$(brew --prefix)
mkdir -p "$work/app"
run ditto gui/macos/build/Release/Subcheck.app "$work/app/Subcheck.app"
run gui/macos/scripts/finish-bundle.sh \
  "$work/app/Subcheck.app" \
  target/release/subcheck \
  "$HOME/.cache/subcheck-libmpv" \
  "$brew_prefix" \
  "$PWD"
run gui/macos/scripts/check-bundle.sh "$work/app/Subcheck.app"

echo
echo "all green"
