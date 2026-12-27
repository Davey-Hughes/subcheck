#!/usr/bin/env bash
# The gate for the web app under web/, which CI's web job (.forgejo/workflows/ci.yml) runs as it is:
# rustfmt, clippy for the browser and for the tests, the Rust tests, the site as it is hosted, and
# Playwright over that site. Run it, as well as dev/check-all.sh, before you push a branch that
# changes web/ or core/, which the site is mostly made of.
#
#   dev/check-web.sh
#
# Needs Trunk at CI's version, the wasm32-unknown-unknown target, clang with llvm-ar, which compile
# SQLite for the browser, node with npm, mkvtoolnix, which applies the fixes that a test imports, and
# python3 with its sqlite3, which reads back the archive the page makes and puts a check of another
# kind in an export. Playwright's packages are installed under web/end2end/ the first time and when
# its lockfile has changed, and its browsers must be there too (`npx playwright install chromium
# firefox` in that directory); SUBCHECK_WEB_BROWSERS="chromium" leaves Firefox out.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

[ "$#" -eq 0 ] || { echo "error: no arguments taken" >&2; exit 2; }

run() { echo; echo "==> $*"; "$@"; }

# Trunk's version, read from CI's job, so that the site is built here as it is there: one value, or
# the run stops.
ci=.forgejo/workflows/ci.yml
trunk=$(sed -n 's#.*/trunk/releases/download/v\([0-9.]*\)/.*#\1#p' "$ci")
[[ $trunk =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
  echo "error: no single Trunk release URL in $ci to read the version from" >&2
  exit 1
}
have=$(trunk --version 2>/dev/null) || have="none"
if [ "$have" != "trunk $trunk" ]; then
  echo "error: needs trunk $trunk, found: $have" >&2
  echo "       cargo install trunk --locked --version $trunk" >&2
  exit 1
fi
# Captured, as in dev/check-all.sh, which says why.
targets=$(rustup target list --installed)
grep -qx 'wasm32-unknown-unknown' <<<"$targets" || {
  echo "error: needs the browser's target: rustup target add wasm32-unknown-unknown" >&2
  exit 1
}

web=(--manifest-path web/Cargo.toml --locked)
run rustc --version
run cargo fmt --manifest-path web/Cargo.toml --check
run cargo clippy "${web[@]}" --target wasm32-unknown-unknown -- -D warnings
run cargo clippy "${web[@]}" --all-targets -- -D warnings
# core for the browser with its own lints, which the line above does not hold a dependency to.
run cargo clippy -p subcheck-core --target wasm32-unknown-unknown --locked -- -D warnings
run cargo test "${web[@]}"
# The program, which the browser tests hand records to and take them from.
run cargo build -p subcheck --no-default-features --locked
(cd web && run trunk build --release --locked)

cd web/end2end
# npm writes this file at the end of an install. `-nt` holds for one that is not there.
if [ package-lock.json -nt node_modules/.package-lock.json ]; then run npm ci; fi
run npx tsc
projects=()
for browser in ${SUBCHECK_WEB_BROWSERS:-chromium firefox}; do projects+=(--project "$browser"); done
run npx playwright test "${projects[@]}"

echo
echo "all green"
