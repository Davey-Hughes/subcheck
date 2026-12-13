#!/bin/bash
# Makes the Release Subcheck.app that xcodebuild built into a self-contained bundle: an app that
# loads nothing from outside itself but Apple's system libraries, with the subcheck CLI beside
# subcheck-macos, bundled libmpv + transitive Homebrew dylibs, bundled libMoltenVK.dylib +
# Vulkan ICD manifest, the lowest macOS its files run on, version metadata synced from Cargo.toml,
# the licences of what it carries, and an ad-hoc signature.
#
#   gui/macos/scripts/finish-bundle.sh <Subcheck.app> <cli> <libmpv-prefix> <brew-prefix> <repo-root>
#
# bash 3.2, as macOS ships it, and the system's own tools.
set -euo pipefail

die() {
  echo "error: finish-bundle.sh: $*" >&2
  exit 1
}
[ "$#" -eq 5 ] || {
  echo "usage: $0 <Subcheck.app> <cli> <libmpv-prefix> <brew-prefix> <repo-root>" >&2
  exit 2
}
[ -d "$1/Contents" ] || die "$1 is no bundle with Contents/"
[ -f "$1/Contents/MacOS/subcheck-macos" ] || die "$1 has no Contents/MacOS/subcheck-macos"
[ -f "$2" ] && [ -x "$2" ] || die "the CLI, $2, is no executable file"
[ -d "$3/lib" ] || die "libmpv's prefix, $3, has no lib directory"
[ -f "$3/lib/libmpv.2.dylib" ] || die "libmpv's prefix, $3, has no lib/libmpv.2.dylib"
[ -n "$4" ] || die "no Homebrew prefix was given"
[ -d "$4" ] || die "Homebrew's prefix, $4, is not a directory"
[ -d "$5" ] && [ -f "$5/Cargo.toml" ] || die "the repository, $5, has no Cargo.toml"

scripts=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
built=$(cd "$1" && pwd -P)
[ "${built##*/}" = Subcheck.app ] || die "$1 is not named Subcheck.app"
cli=$2
libmpv=$(cd "$3" && pwd -P)
brew=$(cd "$4" && pwd -P)
repo=$(cd "$5" && pwd -P)
contents=$built/Contents
macos=$contents/MacOS
frameworks=$contents/Frameworks

work=$(mktemp -d)
cleanup() { rm -rf "${work:?}"; }
trap cleanup EXIT

# install_name_tool warns, for each file it changes, that the change breaks the file's signature,
# which sign-bundle.sh makes again over the whole bundle at the end.
name_tool() {
  local out
  if ! out=$(install_name_tool "$@" 2>&1); then
    printf '%s\n' "$out" >&2
    die "install_name_tool $* failed"
  fi
  [ -z "$out" ] || printf '%s\n' "$out" | grep -v 'will invalidate the code signature' >&2 || true
}

# $1 as the bundle names it, from Contents/.
rel() { printf '%s' "${1#"$built"/}"; }

# The absolute path $1 with its empty, . and .. parts taken out, as dyld reads it.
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

# The path dyld makes of the name or rpath $1 in a file in the directory $2.
expand() {
  case $1 in
    @executable_path | @executable_path/*) norm "$macos/${1#@executable_path}" ;;
    @loader_path | @loader_path/*) norm "$2/${1#@loader_path}" ;;
    *) printf '%s\n' "$1" ;;
  esac
}

# True when $1 is a file whose real path, its links followed, is inside the bundle.
in_bundle() {
  local real
  [ -f "$1" ] || return 1
  real=$(realpath "$1" 2>/dev/null) || return 1
  case $real in "$built"/*) return 0 ;; esac
  return 1
}

# True when $1 is there, a file or a directory, and its real path is inside the bundle.
inside() {
  local real
  [ -e "$1" ] || return 1
  real=$(realpath "$1" 2>/dev/null) || return 1
  case $real in "$built"/*) return 0 ;; esac
  return 1
}

# True when the dotted version $1 is lower than $2, a missing part being 0.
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

# The bundle's Mach-O files, one a line in $machos, found as check-bundle.sh finds them.
machos=$work/machos
list_machos() {
  find "$contents" -type f -exec otool -h {} + 2>/dev/null >"$work/headers" || true
  awk '
    $0 == "Mach header" {
      f = prev
      sub(/ \(architecture [^)]*\):$/, "", f)
      sub(/:$/, "", f)
      if (!(f in seen)) { seen[f] = 1; print f }
    }
    { prev = $0 }
  ' "$work/headers" >"$machos"
}

# What the file $1 says of itself, a line each: load, rpath, id, minos.
load_commands() {
  otool -l "$1" | awk '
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
  '
}

bundled_name() {
  local fw
  case $1 in
    *.framework/*)
      fw=${1%%.framework/*}
      printf '%s\n' "${fw##*/}.framework/${1#*.framework/}"
      ;;
    *) printf '%s\n' "${1##*/}" ;;
  esac
}

# Where on this Mac the library a file loads by the name $1 is.
locate() {
  local name dir
  case $1 in
    /*)
      if [ -f "$1" ]; then
        printf '%s\n' "$1"
        return 0
      fi
      ;;
  esac
  name=$(bundled_name "$1")
  for dir in "$libmpv/lib" "$brew/lib" "$brew"/opt/*/lib; do
    if [ -f "$dir/$name" ]; then
      printf '%s\n' "$dir/$name"
      return 0
    fi
  done
  return 1
}

# Copies the library at $1 into Contents/Frameworks as $2, its name there, unless one of that name
# is there already, and gives it @rpath/$2 as its id.
bring_in() {
  local from=$1 name=$2 top=${2%%/*}
  [ ! -e "$frameworks/$top" ] || return 0
  mkdir -p "$frameworks"
  case $name in
    *.framework/*) ditto "$(cd "${from%%.framework/*}.framework" && pwd -P)" "$frameworks/$top" ;;
    *) cp "$from" "$frameworks/$name" ;;
  esac
  chmod -R u+w "$frameworks/$top"
  name_tool -id "@rpath/$name" "$frameworks/$name"
  echo "finish-bundle.sh: brought in $from as Contents/Frameworks/$name"
  changed=1
}

# 1. The CLI, beside subcheck-macos.
rm -f "$macos/subcheck"
cp "$cli" "$macos/subcheck"
chmod 755 "$macos/subcheck"

# 2. Replace any symlinks in Contents/ that point into Homebrew's Cellar with copies; refuse any
# other symlink escaping the bundle.
find "$contents" -type l >"$work/links"
while IFS= read -r link <&3; do
  ! inside "$link" || continue
  text=$(readlink "$link")
  case $text in
    Cellar/* | */Cellar/*) from=$brew/Cellar/${text#*Cellar/} ;;
    *) die "$(rel "$link") is a link to $text, which is nothing inside the bundle" ;;
  esac
  [ -f "$from" ] ||
    die "$(rel "$link") is a link to $text, which names no file in Homebrew's Cellar"
  rm -f "$link"
  cp "$from" "$link"
  chmod u+w "$link"
  echo "finish-bundle.sh: $(rel "$link") is a copy of $from, not a link to it"
done 3<"$work/links"

# 3. Copy Homebrew's libMoltenVK.dylib (loaded dynamically by vulkan-loader via MoltenVK_icd.json,
# not via LC_LOAD_DYLIB) and write the bundle-relative MoltenVK ICD manifest.
moltenvk=
for cand in "$brew/opt/molten-vk/lib/libMoltenVK.dylib" "$brew/lib/libMoltenVK.dylib"; do
  if [ -f "$cand" ]; then
    moltenvk=$cand
    break
  fi
done
[ -n "$moltenvk" ] ||
  die "libMoltenVK.dylib not found in $brew/opt/molten-vk/lib or $brew/lib"
changed=0
bring_in "$moltenvk" "libMoltenVK.dylib"

icd_dir=$contents/Resources/vulkan/icd.d
icd_dst=$icd_dir/MoltenVK_icd.json
mkdir -p "$icd_dir"
icd_src=
for cand in "$brew/opt/molten-vk/etc/vulkan/icd.d/MoltenVK_icd.json" \
            "$brew/etc/vulkan/icd.d/MoltenVK_icd.json"; do
  if [ -f "$cand" ]; then
    icd_src=$cand
    break
  fi
done
if [ -n "$icd_src" ] && command -v jq >/dev/null 2>&1; then
  jq '.ICD.library_path = "../../../Frameworks/libMoltenVK.dylib"' "$icd_src" >"$icd_dst"
else
  cat >"$icd_dst" <<'EOF'
{
    "file_format_version": "1.0.0",
    "ICD": {
        "library_path": "../../../Frameworks/libMoltenVK.dylib",
        "api_version": "1.4.0",
        "is_portability_driver": true
    }
}
EOF
fi
echo "finish-bundle.sh: wrote $(rel "$icd_dst")"

# 4. Ensure executables can resolve @rpath/ in Contents/Frameworks/, then transitively bring in and
# rewrite every non-system Mach-O dependency until nothing outside the bundle is referenced.
for exe in "$macos/subcheck-macos" "$macos/subcheck"; do
  has=$(load_commands "$exe")
  case $'\n'$has$'\n' in
    *$'\n'rpath$'\t'@executable_path/../Frameworks$'\n'*) ;;
    *) name_tool -add_rpath @executable_path/../Frameworks "$exe" ;;
  esac
done
exe_rpaths=$frameworks
passes=0
changed=1
while [ "$changed" -eq 1 ]; do
  changed=0
  passes=$((passes + 1))
  [ "$passes" -le 50 ] || die "the bundle still loads from outside after 50 passes"
  list_machos
  while IFS= read -r f <&3; do
    here=${f%/*}
    load_commands "$f" >"$work/lc"
    rpaths=$exe_rpaths
    while IFS=$'\t' read -r kind value; do
      [ "$kind" = rpath ] || continue
      case $value in
        @executable_path | @executable_path/* | @loader_path | @loader_path/*)
          rpaths=$rpaths$'\n'$(expand "$value" "$here")
          ;;
      esac
    done <"$work/lc"
    while IFS=$'\t' read -r kind value; do
      [ "$kind" = load ] || continue
      case $value in
        *subcheck_ffi*)
          die "$(rel "$f") dynamically loads $value; libsubcheck_ffi.a must be statically linked"
          ;;
        /System/* | /usr/lib/*) continue ;;
        @executable_path/* | @loader_path/*)
          ! in_bundle "$(expand "$value" "$here")" || continue
          ;;
        @rpath/*)
          found=
          while IFS= read -r rp; do
            if [ -n "$rp" ] && in_bundle "$(norm "$rp/${value#@rpath/}")"; then
              found=1
              break
            fi
          done <<EOF
$rpaths
EOF
          [ -z "$found" ] || continue
          ;;
      esac
      from=$(locate "$value") ||
        die "$(rel "$f") loads $value, which is in none of $libmpv/lib, $brew/lib and" \
          "$brew/opt/*/lib"
      name=$(bundled_name "$value")
      bring_in "$from" "$name"
      if [ "$value" != "@rpath/$name" ]; then
        name_tool -change "$value" "@rpath/$name" "$f"
        echo "finish-bundle.sh: $(rel "$f") loads $value as @rpath/$name"
        changed=1
      fi
    done <"$work/lc"
  done 3<"$machos"
done

# 5. Strip all external rpaths.
while IFS= read -r f <&3; do
  load_commands "$f" >"$work/lc"
  while IFS=$'\t' read -r kind value; do
    [ "$kind" = rpath ] || continue
    case $value in
      /System/* | /usr/lib/*) continue ;;
      @executable_path | @executable_path/* | @loader_path | @loader_path/*)
        case $(expand "$value" "${f%/*}") in "$built" | "$built"/*) continue ;; esac
        ;;
    esac
    name_tool -delete_rpath "$value" "$f"
    echo "finish-bundle.sh: $(rel "$f") no longer has the rpath $value"
  done <"$work/lc"
done 3<"$machos"

# 6. Normalize every bundled library's LC_ID_DYLIB to @rpath/<name>.
while IFS= read -r f <&3; do
  load_commands "$f" >"$work/lc"
  while IFS=$'\t' read -r kind value; do
    [ "$kind" = id ] || continue
    case $value in @*) continue ;; esac
    case $f in
      "$frameworks"/*) name=${f#"$frameworks"/} ;;
      *)
        die "$(rel "$f") has the id $value, and is not in Contents/Frameworks, where @rpath/" \
          "leads"
        ;;
    esac
    name_tool -id "@rpath/$name" "$f"
    echo "finish-bundle.sh: $(rel "$f") has the id @rpath/$name, not $value"
  done <"$work/lc"
done 3<"$machos"

# 7. Stamp LSMinimumSystemVersion = max minos across all Mach-O files, and sync bundle version from
# Cargo.toml.
top=
while IFS= read -r f <&3; do
  load_commands "$f" >"$work/lc"
  while IFS=$'\t' read -r kind value; do
    [ "$kind" = minos ] || continue
    if [ -z "$top" ] || version_lt "$top" "$value"; then top=$value; fi
  done <"$work/lc"
done 3<"$machos"
[ -n "$top" ] || die "no file in the bundle says the macOS it was built for"

version=$(awk -F '"' '/^version = "/ { print $2; exit }' "$repo/Cargo.toml")
case $version in
  '' | .* | *. | *..* | *[!0-9.]*)
    die "Cargo.toml's first version line gives no dotted numeric version: ${version:-<missing>}"
    ;;
esac

/usr/libexec/PlistBuddy -c "Set :LSMinimumSystemVersion $top" "$contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $version" "$contents/Info.plist"
echo "finish-bundle.sh: version $version, needs macOS $top or later"

# 8. Generate licence manifest & notices before codesign, which covers Contents/Resources/.
"$scripts/licenses.sh" "$built" "$brew" "$repo" "$libmpv"

# 9. Sign ad hoc over the whole bundle.
"$scripts/sign-bundle.sh" "$built"
