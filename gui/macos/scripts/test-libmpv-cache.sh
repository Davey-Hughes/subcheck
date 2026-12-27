#!/usr/bin/env bash
# Exercise the cache with real macOS dylibs, without Homebrew or a network build.
set -euo pipefail

script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/subcheck-test-libmpv.XXXXXX")
trap 'rm -rf "${work:?}"' EXIT

mkdir -p "$work/bin"
export PATH="$work/bin:$PATH"
versions=$'ffmpeg 9.1_1 9.0\nlibass 0.17.5_1\nlibplacebo 7.387.0\nmolten-vk 1.4.2\nvulkan-loader 1.4.370.0'
export work

cat > "$work/bin/brew" <<'SH'
#!/usr/bin/env bash
case "$*" in
  --prefix) printf '%s\n' "$work" ;;
  'list --versions ffmpeg libass libplacebo vulkan-loader molten-vk')
    printf '%s\n' "$queried_versions"
    exit "$query_status"
    ;;
  *) exit 2 ;;
esac
SH
cat > "$work/bin/git" <<'SH'
#!/usr/bin/env bash
case "$*" in
  'clone --quiet --depth 1 --branch v0.42.0 https://github.com/mpv-player/mpv.git '*)
    echo clone >> "$prefix/clones" ;;
  '-C '*'/src rev-parse HEAD')
    echo b0841e8c4d156b8403dc1876c4cbd9011eb583f3 ;;
  '-C '*'/src apply '*) ;;
  *) exit 2 ;;
esac
SH
cat > "$work/bin/meson" <<'SH'
#!/usr/bin/env bash
set -e
case "$1" in
  setup|compile) ;;
  install)
    [ ! -e "$prefix/.stamp" ]
    [ ! -e "$prefix/.deps" ]
    cp "$install_dylib" "$prefix/lib/libmpv.2.dylib"
    ;;
  *) exit 2 ;;
esac
SH
chmod +x "$work/bin/"*

printf '%s\n' 'int provider(void) { return 1; }' > "$work/provider.c"
printf '%s\n' 'int replacement(void) { return 2; }' > "$work/replacement.c"
printf '%s\n' 'extern int provider(void); int caller(void) { return provider(); }' > "$work/caller.c"
clang -dynamiclib "$work/provider.c" -install_name "$work/provider.dylib" -o "$work/provider.dylib"
clang -dynamiclib "$work/caller.c" "$work/provider.dylib" -Wl,-no_fixup_chains -o "$work/stale.dylib"
clang -dynamiclib "$work/replacement.c" -install_name "$work/provider.dylib" -o "$work/provider.dylib"
clang -dynamiclib "$work/replacement.c" -o "$work/good.dylib"

# Confirm the stale fixture distinguishes lazy and eager binding. ctypes
# always adds RTLD_NOW, so check the lazy mode directly through libSystem.
/usr/bin/python3 - "$work/stale.dylib" <<'PY'
import ctypes
import os
import sys

loader = ctypes.CDLL(None)
loader.dlopen.argtypes = (ctypes.c_char_p, ctypes.c_int)
loader.dlopen.restype = ctypes.c_void_p
loader.dlerror.restype = ctypes.c_char_p
if not loader.dlopen(os.fsencode(sys.argv[1]), os.RTLD_LAZY):
    sys.exit(loader.dlerror().decode())
PY

patch_sha=$(shasum -a 256 "$script_dir/../patches/mpv-macvk-wid.patch" | awk '{print $1}')
stamp="tag=v0.42.0 commit=b0841e8c4d156b8403dc1876c4cbd9011eb583f3 patch=$patch_sha"

fail() { echo "FAIL ($scenario): $*" >&2; exit 1; }

check_cache() (
  scenario=$1
  export prefix="$work/$scenario" install_dylib="$work/good.dylib"
  export queried_versions="$versions" query_status=0
  case "$scenario" in
    query-failure) queried_versions='ffmpeg 9.1_1'; query_status=1 ;;
    query-partial) queried_versions=${versions/$'libass 0.17.5_1\n'/} ;;
    query-versionless) queried_versions=${versions/libass 0.17.5_1/libass} ;;
  esac
  mkdir -p "$prefix/lib" "$prefix/include/mpv" || fail "fixture directories"
  touch "$prefix/include/mpv/client.h" || fail "fixture header"
  cp "$work/good.dylib" "$prefix/lib/libmpv.2.dylib" || fail "fixture library"
  printf '%s\n' "$stamp" > "$prefix/.stamp" || fail "fixture stamp"
  printf '%s\n' "$queried_versions" > "$prefix/.deps" || fail "fixture dependencies"

  case "$scenario" in
    warm) ;;
    legacy) mv "$prefix/.deps" "$prefix/old-deps" || fail "legacy fixture" ;;
    changed) printf '%s\n' "${versions/9.1_1/9.1}" > "$prefix/.deps" || fail "changed fixture" ;;
    stale) cp "$work/stale.dylib" "$prefix/lib/libmpv.2.dylib" || fail "stale fixture" ;;
    bad-install)
      printf '%s\n' "${versions/9.1_1/9.1}" > "$prefix/.deps" || fail "changed fixture"
      install_dylib="$work/stale.dylib"
      ;;
  esac

  status=0
  bash "$script_dir/build-libmpv.sh" "$prefix" > "$prefix/build.log" 2>&1 || status=$?
  case "$scenario" in
    warm)
      [ "$status" = 0 ] && [ ! -e "$prefix/clones" ] || fail "working cache was not reused"
      ;;
    legacy|changed|stale)
      [ "$status" = 0 ] || { cat "$prefix/build.log" >&2; fail "rebuild failed"; }
      [ -f "$prefix/clones" ] && [ "$(cat "$prefix/clones")" = clone ] || fail "expected one rebuild; stale cache was accepted"
      cmp -s "$work/good.dylib" "$prefix/lib/libmpv.2.dylib" || fail "library was not replaced"
      ;;
    bad-install)
      [ "$status" != 0 ] || fail "unloadable library was accepted"
      [ -f "$prefix/clones" ] && [ "$(cat "$prefix/clones")" = clone ] || fail "expected one rebuild"
      [ ! -e "$prefix/.stamp" ] && [ ! -e "$prefix/.deps" ] || fail "bad install was certified"
      grep -q 'provider' "$prefix/build.log" || fail "loader error was not reported"
      echo "PASS: $scenario"
      exit 0
      ;;
    query-*)
      [ "$status" != 0 ] || fail "cache was reused with incomplete dependency versions"
      [ ! -e "$prefix/clones" ] || fail "built with an unknown dependency key"
      ;;
  esac
  [ "$(cat "$prefix/.stamp")" = "$stamp" ] || fail "source stamp was not preserved"
  [ "$(cat "$prefix/.deps")" = "$queried_versions" ] || fail "dependency marker was not preserved or refreshed"
  echo "PASS: $scenario"
)

failed=0
for scenario in warm legacy changed stale bad-install query-failure query-partial query-versionless; do
  check_cache "$scenario" || failed=1
done
exit "$failed"
