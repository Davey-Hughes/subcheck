#!/usr/bin/env bash
# The gate for the web app under web/, which CI's web job (.forgejo/workflows/ci.yml) runs as it is:
# rustfmt, clippy for the browser and for the tests, the Rust tests, the site as it is hosted,
# Playwright over that site, and the shares of web/'s Rust and of its JavaScript that Playwright
# reaches. Run it, as well as dev/check-all.sh, before you push a branch that changes web/; core/,
# which the site is mostly made of; or the colour table in gui/qt/src/words.cpp, which the page's
# palettes are compared with (web/tests/palettes.rs).
#
#   dev/check-web.sh
#
# Needs Trunk at CI's version, the wasm32-unknown-unknown target, llvm-tools, clang with llvm-ar, which compile
# SQLite for the browser, node with npm, mkvtoolnix, which applies the fixes that a test imports, and
# python3 with its sqlite3, which reads back the archive the page makes and puts a check of another
# kind in an export. Playwright's packages are installed under web/end2end/ the first time and when
# its lockfile has changed, and its browsers must be there too (`npx playwright install chromium
# firefox` in that directory); SUBCHECK_WEB_BROWSERS="chromium" leaves Firefox out. The shares are
# taken in Chromium whatever that says.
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

components=$(rustup component list --installed)
grep -q '^llvm-tools' <<<"$components" || {
  echo "error: needs llvm-tools: rustup component add llvm-tools" >&2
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
cd ../..

# The share of web/'s Rust lines that the browser tests reach, and that of web/js/. Each has a floor
# of its own: js/ is so small beside the Rust that in one share it could go untested unseen. The Rust
# tests are not in the first: the page and the worker compile for a browser alone, so a share of
# those tests' would leave out most of web/ without saying so. core/ is in neither, having the floor
# of its own tests. The tests run over a second site here, built to count (dev/rustc-for-coverage.sh
# and web/end2end/js-coverage.mjs); the one that is hosted is tested above as it is.
#
# 90 is chosen, as the other floors are (.forgejo/workflows/ci.yml, the subcheck job).
web_floor=90
js_floor=90
counts=$(mktemp -d)
trap 'rm -rf "${counts:?}"' EXIT
(
  cd web
  export RUSTC_WORKSPACE_WRAPPER=$PWD/../dev/rustc-for-coverage.sh
  run trunk build --cargo-profile coverage --features coverage --locked --dist dist-coverage
)
run node web/end2end/js-coverage.mjs instrument web/dist-coverage
(cd web/end2end && SUBCHECK_WEB_COUNTS=$counts run npx playwright test --project chromium)
llvm=$(rustc --print target-libdir)/../bin
built=web/target/wasm32-unknown-unknown/coverage
"$llvm/llvm-profdata" merge -sparse "$counts"/*.profraw -o "$counts/all.profdata"
reached=(-instr-profile="$counts/all.profdata" "$built/page.wasm" -object "$built/worker.wasm" "$PWD/web/src")
run "$llvm/llvm-cov" report "${reached[@]}" --show-region-summary=false --show-branch-summary=false
"$llvm/llvm-cov" export -summary-only "${reached[@]}" | python3 -c '
import json, sys
lines, floor = json.load(sys.stdin)["data"][0]["totals"]["lines"], int(sys.argv[1])
share = "{covered} of {count} lines, {percent:.2f}%".format(**lines)
if lines["covered"] * 100 < floor * lines["count"]:
    sys.exit(f"error: the browser tests reach {share}, under the {floor}% floor")
print(f"the browser tests reach {share} (floor: {floor}%)")
' "$web_floor"
run node web/end2end/js-coverage.mjs report "$counts" "$js_floor"

echo
echo "all green"
