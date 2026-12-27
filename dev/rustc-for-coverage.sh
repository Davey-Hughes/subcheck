#!/usr/bin/env bash
# rustc for a site that counts which of web/'s lines run: dev/check-web.sh has Cargo call it in
# rustc's place (RUSTC_WORKSPACE_WRAPPER), which it does for web/'s own crate and no dependency's, so
# that the rest stays as fast as it was.
#
# RUSTC_BOOTSTRAP lets the pinned stable Rust take `-Zno-profiler-runtime`: Rust has no runtime of
# LLVM's for the browser, and minicov (web/Cargo.toml) stands in for it. Without --no-gc-sections the
# linker drops names that llvm-cov then misses.
set -euo pipefail

# Cargo asks the same rustc about the machine it builds on, which has no part in this.
case " $* " in
  *" --target wasm32-unknown-unknown "*)
    RUSTC_BOOTSTRAP=1 exec "$@" -Cinstrument-coverage -Zno-profiler-runtime -Clink-args=--no-gc-sections
    ;;
esac
exec "$@"
