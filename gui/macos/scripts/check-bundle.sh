#!/bin/bash
# Checks a Subcheck.app on macOS before anyone runs it: that it loads nothing from outside itself
# but Apple's system libraries (and no dynamic libsubcheck_ffi), that MoltenVK and its ICD
# manifest are bundled, that it is signed and says what it is, that subcheck-macos starts cleanly
# against an empty store and with no-such-run (overriding stale Vulkan ICD env vars), that the
# bundled CLI runs, and that all licences and ffmpeg checks pass.
#
#   gui/macos/scripts/check-bundle.sh <path/to/Subcheck.app> [check...]
#
# With no check named it runs them all, otherwise only those named. It goes on past a failure, so
# that one run lists them all: a line `error: <check>: <what failed>` for each, on stderr, then
# exit 1. Exit 0 when every check it ran passed, and 2 when it is called wrong.
#
# bash 3.2, as macOS ships it, and the system's own tools.
set -euo pipefail

all='self-contained signed starts cli licenses'

[ "$#" -ge 1 ] || {
  echo "usage: $0 <path/to/Subcheck.app> [check...], the checks being: $all" >&2
  exit 2
}
given=$1
shift
run=$all
if [ "$#" -gt 0 ]; then
  for name in "$@"; do
    case " $all " in
      *" $name "*) ;;
      *)
        echo "error: no check is named $name; the checks are: $all" >&2
        exit 2
        ;;
    esac
  done
  run=$*
fi
wants() { case " $run " in *" $1 "*) return 0 ;; esac; return 1; }

need() {
  command -v "$1" >/dev/null || {
    echo "error: needs $1, $2" >&2
    exit 2
  }
}
if wants self-contained || wants signed || wants licenses; then
  need otool "from Xcode's command line tools"
  need realpath "which macOS has from 13"
  need jq "which macOS has from 15"
fi
if wants signed; then
  need codesign "from Xcode's command line tools"
  need /usr/libexec/PlistBuddy "which macOS ships"
fi

[ -d "$given/Contents" ] || {
  echo "error: $given is not an app: it has no Contents/ directory" >&2
  exit 1
}
app=$(cd "$given" && pwd -P)
contents=$app/Contents
macos=$contents/MacOS

pid=
work=$(mktemp -d)
cleanup() {
  if [ -n "$pid" ]; then
    kill -KILL "$pid" 2>/dev/null || true
  fi
  rm -rf "${work:?}"
}
trap cleanup EXIT

failures=0
fail() {
  local check=$1
  shift
  echo "error: $check: $*" >&2
  failures=$((failures + 1))
}
indent() { sed 's/^/    /' >&2; }
rel() { printf '%s' "${1#"$app"/}"; }

norm() {
  local rest=$1/ part out=''
  while [ -n "$rest" ]; do
    part=${rest%%/*}
    rest=${rest#*/}
    case $part in
      '' | .) ;;
      ..) out=${out%/*} ;;
      *) out=$out/$part ;;
    esac
  done
  printf '%s\n' "${out:-/}"
}

expand() {
  case $1 in
    @executable_path | @executable_path/*) norm "$macos/${1#@executable_path}" ;;
    @loader_path | @loader_path/*) norm "$2/${1#@loader_path}" ;;
    *) printf '%s\n' "$1" ;;
  esac
}

in_bundle() {
  local real
  [ -f "$1" ] || return 1
  real=$(realpath "$1" 2>/dev/null) || return 1
  case $real in "$app"/*) return 0 ;; esac
  return 1
}

version_lt() {
  local a=$1. b=$2. x y
  while [ -n "$a$b" ]; do
    x=${a%%.*}
    y=${b%%.*}
    a=${a#*.}
    b=${b#*.}
    if [ "${x:-0}" -lt "${y:-0}" ]; then return 0; fi
    if [ "${x:-0}" -gt "${y:-0}" ]; then return 1; fi
  done
  return 1
}
is_version() {
  case $1 in '' | .* | *. | *..* | *[!0-9.]*) return 1 ;; esac
  return 0
}

machos=$work/machos
lc=$work/lc
unread=$work/unread
read_load_commands() {
  local f n=0
  mkdir "$lc"
  find "$contents" -type f -exec otool -h {} + >"$work/headers" 2>"$unread" ||
    echo "otool -h ended with status $?" >>"$unread"
  awk '
    $0 == "Mach header" {
      f = prev
      sub(/ \(architecture [^)]*\):$/, "", f)
      sub(/:$/, "", f)
      if (!(f in seen)) { seen[f] = 1; print f }
    }
    { prev = $0 }
  ' "$work/headers" >"$machos"
  while IFS= read -r f <&3; do
    n=$((n + 1))
    otool -l "$f" >"$work/l" 2>/dev/null || continue
    awk '
      $1 == "cmd" { cmd = $2; next }
      $1 == "name" && cmd ~ /^LC_(LOAD|LOAD_WEAK|REEXPORT|LOAD_UPWARD|LAZY_LOAD)_DYLIB$/ {
        v = $0; sub(/^ *name /, "", v); sub(/ \(offset [0-9]+\)$/, "", v); print "load\t" v; next
      }
      $1 == "name" && cmd == "LC_ID_DYLIB" {
        v = $0; sub(/^ *name /, "", v); sub(/ \(offset [0-9]+\)$/, "", v); print "id\t" v; next
      }
      $1 == "path" && cmd == "LC_RPATH" {
        v = $0; sub(/^ *path /, "", v); sub(/ \(offset [0-9]+\)$/, "", v); print "rpath\t" v; next
      }
      $1 == "minos" && cmd == "LC_BUILD_VERSION" { print "minos\t" $2; next }
    ' "$work/l" >"$lc/$n"
  done 3<"$machos"
}

check_self_contained() {
  local f n at here kind value p rp found rpaths exe_rpaths=''
  local icd mvk lib_path resolved_mvk ffi_file
  if [ -s "$unread" ]; then
    fail self-contained "otool -h cannot read every file in Contents/:"
    indent <"$unread"
  fi
  [ -s "$machos" ] || {
    fail self-contained "otool reads no Mach-O file in Contents/"
    return
  }

  # No dynamic libsubcheck_ffi may be present anywhere in the bundle.
  find "$contents" -name '*subcheck_ffi*' >"$work/ffi-files"
  while IFS= read -r ffi_file <&3; do
    fail self-contained "unexpected dynamic FFI artifact in bundle: $(rel "$ffi_file")"
  done 3<"$work/ffi-files"

  # Collect executable rpaths.
  n=0
  while IFS= read -r f <&3; do
    n=$((n + 1))
    [ "${f%/*}" = "$macos" ] && [ -f "$lc/$n" ] || continue
    while IFS=$'\t' read -r kind value <&4; do
      [ "$kind" = rpath ] || continue
      case $value in
        @*)
          p=$(expand "$value" "$macos")
          case $p in "$app" | "$app"/*) exe_rpaths=$exe_rpaths$p$'\n' ;; esac
          ;;
      esac
    done 4<"$lc/$n"
  done 3<"$machos"

  n=0
  while IFS= read -r f <&3; do
    n=$((n + 1))
    at=$(rel "$f")
    here=${f%/*}
    [ -f "$lc/$n" ] || {
      fail self-contained "otool -l cannot read $at"
      continue
    }
    rpaths=
    while IFS=$'\t' read -r kind value <&4; do
      [ "$kind" = rpath ] || continue
      case $value in
        /System/* | /usr/lib/*) ;;
        /*) fail self-contained "$at has the rpath $value, outside the bundle" ;;
        @executable_path | @executable_path/* | @loader_path | @loader_path/*)
          p=$(expand "$value" "$here")
          case $p in
            "$app" | "$app"/*) rpaths=$rpaths$p$'\n' ;;
            *) fail self-contained "$at has the rpath $value, which is $p, outside the bundle" ;;
          esac
          ;;
        *)
          fail self-contained "$at has the rpath $value, which dyld reads from the" \
            "working directory"
          ;;
      esac
    done 4<"$lc/$n"
    while IFS=$'\t' read -r kind value <&4; do
      [ "$kind" = load ] || continue
      case $value in
        *subcheck_ffi*)
          fail self-contained "$at dynamically loads $value (libsubcheck_ffi.a must be static)"
          continue
          ;;
      esac
      case $value in
        /System/* | /usr/lib/*) ;;
        /*) fail self-contained "$at loads $value, outside the bundle" ;;
        @executable_path/* | @loader_path/*)
          in_bundle "$(expand "$value" "$here")" ||
            fail self-contained "$at loads $value, which is no file inside the bundle"
          ;;
        @rpath/*)
          found=
          while IFS= read -r rp; do
            if [ -n "$rp" ] && in_bundle "$(norm "$rp/${value#@rpath/}")"; then
              found=1
              break
            fi
          done <<EOF
$rpaths$exe_rpaths
EOF
          [ -n "$found" ] ||
            fail self-contained "$at loads $value, which none of its rpaths or the executables'" \
              "makes a file inside the bundle"
          ;;
        *) fail self-contained "$at loads $value, which dyld looks for outside the bundle" ;;
      esac
    done 4<"$lc/$n"
    while IFS=$'\t' read -r kind value <&4; do
      [ "$kind" = id ] || continue
      p=
      case $value in
        /*)
          fail self-contained "$at has the id $value, outside the bundle"
          continue
          ;;
        @executable_path/* | @loader_path/*) p=$(expand "$value" "$here") ;;
        @rpath/*)
          while IFS= read -r rp; do
            if [ -n "$rp" ] && [ -e "$(norm "$rp/${value#@rpath/}")" ]; then
              p=$(norm "$rp/${value#@rpath/}")
              break
            fi
          done <<EOF
$rpaths$exe_rpaths
EOF
          ;;
      esac
      [ -n "$p" ] && in_bundle "$p" && [ "$(realpath "$p")" = "$f" ] ||
        fail self-contained "$at has the id $value, which does not name it inside the bundle"
    done 4<"$lc/$n"
  done 3<"$machos"

  # Bundled MoltenVK dylib + Vulkan ICD manifest pointing inside Contents/Frameworks/.
  mvk=$contents/Frameworks/libMoltenVK.dylib
  icd=$contents/Resources/vulkan/icd.d/MoltenVK_icd.json
  if ! in_bundle "$mvk"; then
    fail self-contained "Contents/Frameworks/libMoltenVK.dylib is missing or points outside the bundle"
  fi
  if ! in_bundle "$icd"; then
    fail self-contained "Contents/Resources/vulkan/icd.d/MoltenVK_icd.json is missing or points outside the bundle"
  elif ! lib_path=$(jq -er '.ICD.library_path // empty' "$icd" 2>/dev/null) || [ -z "$lib_path" ]; then
    fail self-contained "Contents/Resources/vulkan/icd.d/MoltenVK_icd.json has no .ICD.library_path"
  else
    case $lib_path in
      /*)
        fail self-contained "MoltenVK_icd.json library_path ($lib_path) is absolute, must be relative"
        ;;
      *)
        resolved_mvk=$(norm "${icd%/*}/$lib_path")
        if ! in_bundle "$resolved_mvk" || ! in_bundle "$mvk" ||
           [ "$(realpath "$resolved_mvk")" != "$(realpath "$mvk")" ]; then
          fail self-contained "MoltenVK_icd.json library_path ($lib_path) resolves to" \
            "$resolved_mvk, not Contents/Frameworks/libMoltenVK.dylib"
        fi
        ;;
    esac
  fi
}

check_signed() {
  local out pair key want have f n kind value top='' topfile='' plist=$contents/Info.plist
  if ! out=$(codesign --verify --deep --strict "$app" 2>&1); then
    fail signed "codesign --verify --deep --strict does not pass it:"
    printf '%s\n' "$out" | indent
  fi
  if [ -s "$unread" ]; then
    fail signed "otool -h cannot read every file in Contents/, so the macOS each was built for is" \
      "not known:"
    indent <"$unread"
  fi
  [ -f "$plist" ] || {
    fail signed "there is no Contents/Info.plist"
    return
  }
  for pair in CFBundleIdentifier=com.daveyhughes.subcheck CFBundleExecutable=subcheck-macos \
    CFBundleName=Subcheck CFBundleDisplayName=Subcheck; do
    key=${pair%%=*}
    want=${pair#*=}
    if ! have=$(/usr/libexec/PlistBuddy -c "Print :$key" "$plist" 2>/dev/null); then
      fail signed "Info.plist has no $key, which should be $want"
    elif [ "$have" != "$want" ]; then
      fail signed "Info.plist's $key is $have, not $want"
    fi
  done
  for key in CFBundleShortVersionString CFBundleVersion; do
    if ! have=$(/usr/libexec/PlistBuddy -c "Print :$key" "$plist" 2>/dev/null); then
      fail signed "Info.plist has no $key"
    elif ! is_version "$have"; then
      fail signed "Info.plist's $key is $have, which is not a version"
    fi
  done
  n=0
  while IFS= read -r f <&3; do
    n=$((n + 1))
    [ -f "$lc/$n" ] || {
      fail signed "otool -l cannot read $(rel "$f"), so the macOS it was built for is not known"
      continue
    }
    while IFS=$'\t' read -r kind value <&4; do
      [ "$kind" = minos ] || continue
      if ! is_version "$value"; then
        fail signed "$(rel "$f") has the minos $value, which is not a version"
      elif [ -z "$top" ] || version_lt "$top" "$value"; then
        top=$value
        topfile=$f
      fi
    done 4<"$lc/$n"
  done 3<"$machos"
  if ! have=$(/usr/libexec/PlistBuddy -c "Print :LSMinimumSystemVersion" "$plist" 2>/dev/null); then
    fail signed "Info.plist has no LSMinimumSystemVersion${top:+, which should be $top or higher}"
  elif ! is_version "$have"; then
    fail signed "Info.plist's LSMinimumSystemVersion is $have, which is not a version"
  elif [ -n "$top" ] && version_lt "$have" "$top"; then
    fail signed "Info.plist's LSMinimumSystemVersion is $have, lower than the minos $top of" \
      "$(rel "$topfile")"
  fi
}

run_starts_probe() {
  local exe=$1 home=$2 err_file=$3 label='subcheck-macos'
  shift 3
  local status=0 _
  local stale_icd='/nonexistent/stale/MoltenVK_icd.json'
  if [ "$#" -gt 0 ]; then
    label="$label $*"
    env -i HOME="$home" CFFIXED_USER_HOME="$home" PATH=/usr/bin:/bin \
      SUBCHECK_DB="$home/subcheck.db" XDG_STATE_HOME="$home/state" \
      SUBCHECK_CONFIG="$home/config.toml" SUBCHECK_MPV_CONFIG_DIR="$home/mpv-config" \
      VK_ICD_FILENAMES="$stale_icd" VK_DRIVER_FILES="$stale_icd" \
      "$exe" "$@" >/dev/null 2>"$err_file" &
  else
    env -i HOME="$home" CFFIXED_USER_HOME="$home" PATH=/usr/bin:/bin \
      SUBCHECK_DB="$home/subcheck.db" XDG_STATE_HOME="$home/state" \
      SUBCHECK_CONFIG="$home/config.toml" SUBCHECK_MPV_CONFIG_DIR="$home/mpv-config" \
      VK_ICD_FILENAMES="$stale_icd" VK_DRIVER_FILES="$stale_icd" \
      "$exe" >/dev/null 2>"$err_file" &
  fi
  pid=$!
  sleep 5
  if kill -0 "$pid" 2>/dev/null; then
    {
      kill "$pid" || true
      for _ in 1 2 3 4 5 6 7 8 9 10; do
        kill -0 "$pid" || break
        sleep 0.2
      done
      kill -KILL "$pid" || true
      wait "$pid" || true
    } 2>/dev/null
    pid=
    return 0
  fi
  wait "$pid" 2>/dev/null || status=$?
  pid=
  fail starts "$label ended, with status $status, within 5 s; it said:"
  indent <"$err_file"
  return 1
}

check_starts() {
  local exe=$macos/subcheck-macos home
  [ -f "$exe" ] && [ -x "$exe" ] || {
    fail starts "there is no executable Contents/MacOS/subcheck-macos"
    return
  }
  home=$(mktemp -d "$work/home.XXXXXX")
  mkdir -p "$home/state" "$home/mpv-config"
  if run_starts_probe "$exe" "$home" "$work/starts.err"; then
    if grep -qF 'subcheck-macos: ' "$work/starts.err"; then
      fail starts "subcheck-macos ran 5 s on an empty store and reported an error on stderr:"
      indent <"$work/starts.err"
    fi
  fi
  if run_starts_probe "$exe" "$home" "$work/starts-missing.err" no-such-run; then
    if ! grep -qxF 'subcheck-macos: no run named no-such-run' "$work/starts-missing.err"; then
      fail starts "subcheck-macos no-such-run ran 5 s and did not say" \
        "\`subcheck-macos: no run named no-such-run\`; it said:"
      indent <"$work/starts-missing.err"
    fi
  fi
}

check_cli() {
  local exe=$macos/subcheck out status=0
  [ -f "$exe" ] && [ -x "$exe" ] || {
    fail cli "there is no executable Contents/MacOS/subcheck"
    return
  }
  out=$(env -i PATH=/usr/bin:/bin "$exe" --version 2>"$work/cli.err") || status=$?
  if [ "$status" -ne 0 ]; then
    fail cli "subcheck --version ended with status $status; it said:"
  elif ! printf '%s\n' "$out" | grep -q '^subcheck '; then
    fail cli "subcheck --version said no line that starts \`subcheck \`; it said:"
  else
    return 0
  fi
  {
    [ -z "$out" ] || printf '%s\n' "$out"
    cat "$work/cli.err"
  } | indent
}

check_licenses() {
  local dir=$contents/Resources/licenses f project crate mpv_line mvk_line
  local manifest=$dir/manifest.tsv
  if [ -s "$unread" ]; then
    fail licenses "otool -h cannot read every file in Contents/, so not every library is known:"
    indent <"$unread"
  fi
  if [ ! -f "$manifest" ]; then
    fail licenses "there is no Contents/Resources/licenses/manifest.tsv"
  else
    awk -F '\t' 'NR == 1 && $1 == "file" { next } { print $1 }' "$manifest" >"$work/listed"
    while IFS= read -r f <&3; do
      case $f in "$macos/subcheck-macos" | "$macos/subcheck") continue ;; esac
      grep -qxF "${f#"$contents"/}" "$work/listed" ||
        fail licenses "$(rel "$f") has no line in Contents/Resources/licenses/manifest.tsv"
    done 3<"$machos"
    awk -F '\t' 'NR == 1 && $1 == "file" { next } { print $2 }' "$manifest" | sort -u \
      >"$work/projects"
    while IFS= read -r project <&3; do
      if [ -z "$project" ]; then
        fail licenses "a line in Contents/Resources/licenses/manifest.tsv names no project"
      elif [ -z "$(ls -A "$dir/$project" 2>/dev/null)" ]; then
        fail licenses "the manifest names $project, and Contents/Resources/licenses/$project/" \
          "holds no licence file"
      fi
    done 3<"$work/projects"

    mvk_line=$(awk -F '\t' '$1 == "Frameworks/libMoltenVK.dylib" { print; exit }' "$manifest")
    if [ -z "$mvk_line" ]; then
      fail licenses "Frameworks/libMoltenVK.dylib has no entry in manifest.tsv"
    fi

    mpv_line=$(awk -F '\t' '$1 == "Frameworks/libmpv.2.dylib" { print; exit }' "$manifest")
    if [ -z "$mpv_line" ]; then
      fail licenses "Frameworks/libmpv.2.dylib has no entry in manifest.tsv"
    else
      case $mpv_line in
        *https://github.com/mpv-player/mpv*b0841e8c4d156b8403dc1876c4cbd9011eb583f3*mpv-macvk-wid.patch*) ;;
        *)
          fail licenses "Frameworks/libmpv.2.dylib entry in manifest.tsv lacks source URL," \
            "commit SHA, or mpv-macvk-wid.patch provenance"
          ;;
      esac
    fi
    for mpv_file in LICENSE.GPL LICENSE.LGPL mpv-macvk-wid.patch; do
      [ -s "$dir/mpv/$mpv_file" ] ||
        fail licenses "there is no Contents/Resources/licenses/mpv/$mpv_file, or it is empty"
    done
  fi
  [ -s "$dir/subcheck/LICENSE" ] ||
    fail licenses "there is no Contents/Resources/licenses/subcheck/LICENSE, or it is empty"
  if [ ! -s "$dir/rust-crates.txt" ]; then
    fail licenses "there is no Contents/Resources/licenses/rust-crates.txt, or it is empty"
  else
    # A crate named -sys is built with a library that is not Rust, and one that carries the
    # library's source, as whisper-rs-sys does whisper.cpp's, links it into the executables: the
    # library's notice then has to go with the app. licenses.sh writes this line under a crate in
    # which it found no licence file, at the top or below it.
    awk '
      /^=+$/ && length($0) == 78 { head = NR + 1; next }
      NR == head { crate = $0; next }
      $0 == "The crate ships no licence file." && crate ~ /^[^ ]*-sys / { print crate }
    ' "$dir/rust-crates.txt" >"$work/bare-crates"
    while IFS= read -r crate <&3; do
      fail licenses "rust-crates.txt has no licence text for $crate, a crate that links a library" \
        "that is not Rust: the licence of the source it carries has to be in the app"
    done 3<"$work/bare-crates"
  fi
  find "$contents" -type f -name 'libav*' >"$work/libav"
  [ -s "$work/libav" ] ||
    fail licenses "there is no libav* file in Contents/, so no ffmpeg library was checked for" \
      "--enable-nonfree"
  while IFS= read -r f <&3; do
    if LC_ALL=C grep -qaF -e --enable-nonfree "$f"; then
      fail licenses "$(rel "$f") is from an ffmpeg configured --enable-nonfree, which may not be" \
        "passed on"
    fi
  done 3<"$work/libav"
}

if wants self-contained || wants signed || wants licenses; then
  read_load_commands
fi
for check in $all; do
  wants "$check" || continue
  before=$failures
  case $check in
    self-contained) check_self_contained ;;
    signed) check_signed ;;
    starts) check_starts ;;
    cli) check_cli ;;
    licenses) check_licenses ;;
  esac
  if [ "$failures" -eq "$before" ]; then
    echo "ok: $check"
  fi
done
[ "$failures" -eq 0 ] || exit 1
