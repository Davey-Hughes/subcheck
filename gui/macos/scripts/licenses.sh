#!/bin/bash
# Puts the licences of what a Subcheck.app carries in its Contents/Resources/licenses/, with a list
# of each library's exact version and a link to its source: the app carries GPL and LGPL libraries,
# which may be passed on only with their licences and word of where their source is, and its
# executables link Rust crates under MIT and Apache licences, which ask that their notices go with
# every copy. finish-bundle.sh runs it before the signature, which then covers what it writes.
#
#   gui/macos/scripts/licenses.sh <path/to/Subcheck.app> <brew-prefix> <repo-root> [libmpv-prefix]
#
# It writes:
#   manifest.tsv      a line that names the columns, then one for each Mach-O file in Contents/ but
#                     the two executables in Contents/MacOS, which are subcheck's own:
#                     file<TAB>project<TAB>version<TAB>licence<TAB>source<TAB>formula, being its
#                     path from Contents/, the Homebrew formula it is from or mpv, that project's
#                     version as bundled, its licence, where the source of that version is, and the
#                     formula that built it, which source-built libmpv has none of.
#   <project>/        the licence files of each project the manifest names (plus mpv-macvk-wid.patch
#                     under mpv/ for source modification provenance).
#   formulae/         each formula as its keg holds it, which says how Homebrew built it from the
#                     source, with its patches: the source a GPL library is passed on with is the
#                     source it was built from, and the way it was built.
#   subcheck/LICENSE  the repository's own.
#   rust-crates.txt   each Rust crate the executables are built from, but the workspace's own, with
#                     its version, licence and repository and the licence files it ships: those at
#                     its top, and those anywhere below, which are of source it carries from another
#                     project and are named by their path in the crate. whisper-rs-sys has only such
#                     a one, whisper.cpp/LICENSE, the notice of the whisper.cpp and ggml that both
#                     executables link.
#
# A Homebrew library is matched to its formula by the path it had in the formula's keg, which its
# place in the bundle gives: Contents/Frameworks/<name>, a dylib or a framework's binary, was the
# keg's lib/<name>. Where two kegs hold that path, as when an older version of a formula is still in
# the Cellar, the one whose file has the bundled file's UUID is the one it was copied from:
# install_name_tool and codesign change a file's load commands and signature, not its UUID. A file
# that no keg holds fails the script, naming it.
#
# Source-built libmpv (Frameworks/libmpv.*.dylib) is built by gui/macos/scripts/build-libmpv.sh from
# pinned mpv v0.42.0 + gui/macos/patches/mpv-macvk-wid.patch; gui/macos/licenses/mpv/ holds its
# LICENSE.GPL and LICENSE.LGPL texts.
#
# bash 3.2, as macOS ships it, and the system's own tools, with cargo, shasum and Homebrew's brew.
set -euo pipefail

die() {
  echo "error: licenses.sh: $*" >&2
  exit 1
}
[ "$#" -eq 3 ] || [ "$#" -eq 4 ] || {
  echo "usage: $0 <path/to/Subcheck.app> <brew-prefix> <repo-root> [libmpv-prefix]" >&2
  exit 2
}
[ -d "$1/Contents" ] || die "$1 is not an app: it has no Contents/ directory"
[ -d "$2/Cellar" ] && [ -x "$2/bin/brew" ] ||
  die "$2 is not Homebrew's prefix: it has no Cellar/ and bin/brew"
[ -f "$3/LICENSE" ] && [ -f "$3/Cargo.lock" ] ||
  die "$3 is not the repository: it has no LICENSE and Cargo.lock"
command -v otool >/dev/null || die "needs otool, from Xcode's command line tools"
command -v jq >/dev/null || die "needs jq, which macOS has from 15"
command -v cargo >/dev/null || die "needs cargo"
command -v shasum >/dev/null || die "needs shasum"

app=$(cd "$1" && pwd -P)
cellar=$(cd "$2/Cellar" && pwd -P)
brew=$2/bin/brew
repo=$(cd "$3" && pwd -P)
libmpv_prefix=${4:-}
contents=$app/Contents
out=$contents/Resources/licenses
ours=$repo/gui/macos/licenses
tab=$(printf '\t')
# What the crate list's fields are split on, not a tab: a crate need give no licence or repository,
# and read takes two tabs in a row as one, as it does spaces.
unit=$(printf '\037')

mpv_tag=v0.42.0
mpv_version=0.42.0
mpv_abi_version=2.0.0
mpv_commit=b0841e8c4d156b8403dc1876c4cbd9011eb583f3
mpv_licence='GPL-2.0-or-later AND LGPL-2.1-or-later'
mpv_patch=$repo/gui/macos/patches/mpv-macvk-wid.patch
mpv_build_script=$repo/gui/macos/scripts/build-libmpv.sh

[ -f "$mpv_patch" ] || die "missing mpv patch at $mpv_patch"
if [ -f "$mpv_build_script" ]; then
  grep -qF "MPV_TAG=\"$mpv_tag\"" "$mpv_build_script" ||
    die "$mpv_build_script no longer matches MPV_TAG=$mpv_tag"
  grep -qF "MPV_COMMIT=\"$mpv_commit\"" "$mpv_build_script" ||
    die "$mpv_build_script no longer matches MPV_COMMIT=$mpv_commit"
fi
mpv_patch_sha=$(shasum -a 256 "$mpv_patch" | awk '{print $1}')
expected_mpv_stamp="tag=$mpv_tag commit=$mpv_commit patch=$mpv_patch_sha"
if [ -n "$libmpv_prefix" ]; then
  [ -f "$libmpv_prefix/.stamp" ] ||
    die "libmpv prefix $libmpv_prefix has no .stamp; run gui/macos/scripts/build-libmpv.sh"
  actual_mpv_stamp=$(cat "$libmpv_prefix/.stamp")
  [ "$actual_mpv_stamp" = "$expected_mpv_stamp" ] ||
    die "libmpv stamp mismatch in $libmpv_prefix: expected '$expected_mpv_stamp', got '$actual_mpv_stamp'"
fi
mpv_source="https://github.com/mpv-player/mpv/tree/$mpv_tag"
mpv_source="$mpv_source (tag $mpv_tag, commit $mpv_commit; patch gui/macos/patches/mpv-macvk-wid.patch sha256:$mpv_patch_sha)"

work=$(mktemp -d)
cleanup() { rm -rf "${work:?}"; }
trap cleanup EXIT

# The files in the directory $1, at the depths the other arguments give find, whose names say they
# are licences, one a line, in an order that does not change from one Mac to the next.
licence_named() {
  local dir=$1
  shift
  find "$dir" "$@" -type f \( -iname 'LICENSE*' -o -iname 'LICENCE*' \
    -o -iname 'COPYING*' -o -iname 'NOTICE*' -o -iname 'COPYRIGHT*' \) | LC_ALL=C sort
}

# Those at the top of the directory $1.
licence_files() {
  licence_named "$1" -mindepth 1 -maxdepth 1
}

# Those of the crate in the directory $1: the ones at its top, then the ones below it. A crate that
# carries another project's source keeps that project's licence beside the source, not at its own
# top, and it is that source the executables link: whisper-rs-sys ships whisper.cpp/LICENSE and
# nothing else, and ring the licences of what is under its third_party/ and src/polyfill/.
crate_licence_files() {
  licence_files "$1"
  licence_named "$1" -mindepth 2
}

# The UUID of the Mach-O file $1, or nothing when it has none.
uuid() {
  otool -l "$1" 2>/dev/null | awk '$1 == "uuid" && id == "" { id = $2 } END { print id }' || true
}

# What an earlier run left goes first, so that nothing in it outlives the library it was for.
rm -rf "${out:?}"
mkdir -p "$out"

# The bundle's Mach-O files, found as check-bundle.sh finds them, so that the manifest has a line
# for each file the check looks for: otool -h says "Mach header" under each one's name.
find "$contents" -type f -exec otool -h {} + >"$work/headers" 2>"$work/unread" ||
  die "otool -h ended with status $?"
[ ! -s "$work/unread" ] || die "otool -h cannot read every file in Contents/: $(cat "$work/unread")"
awk '
  $0 == "Mach header" {
    f = prev
    sub(/ \(architecture [^)]*\):$/, "", f)
    sub(/:$/, "", f)
    if (!(f in seen)) { seen[f] = 1; print f }
  }
  { prev = $0 }
' "$work/headers" >"$work/machos"

# Each file but the executables, and the path in a keg it was copied from.
: >"$work/keys"
: >"$work/files"
while IFS= read -r f <&3; do
  case $f in "$contents/MacOS/subcheck-macos" | "$contents/MacOS/subcheck") continue ;; esac
  rel=${f#"$contents"/}
  case $rel in
    Frameworks/libmpv.*)
      version=$(otool -l "$f" | awk '
        $1 == "cmd" { cmd = $2 }
        cmd == "LC_ID_DYLIB" && $1 == "current" && $2 == "version" && v == "" { v = $3 }
        END { print v }
      ') || die "otool -l cannot read $rel"
      [ "$version" = "$mpv_abi_version" ] ||
        die "$rel has LC_ID_DYLIB current version ${version:-<none>}, expected $mpv_abi_version for mpv $mpv_tag"
      printf '%s\t%s\t%s\n' "$rel" mpv "$mpv_version" >>"$work/files"
      continue
      ;;
    Frameworks/*) key=lib/${rel#Frameworks/} ;;
    *) key= ;;
  esac
  printf '%s\t%s\n' "$rel" "$key" >>"$work/keys"
done 3<"$work/machos"

# One index of the Cellar: what is under each keg's lib/, where the bundle's libraries were.
# Links count, as a library's name is often a link to its file. Then each match,
# `<file><TAB><formula><TAB><version><TAB><the keg's file>`.
find "$cellar" -mindepth 4 -path "$cellar/*/*/lib/*" \( -type f -o -type l \) >"$work/cellar"
awk -F '\t' -v cellar="$cellar/" '
  FILENAME == ARGV[1] { if ($2 != "") want[$2] = $1; next }
  {
    p = substr($0, length(cellar) + 1)
    i = index(p, "/"); formula = substr(p, 1, i - 1); p = substr(p, i + 1)
    i = index(p, "/"); version = substr(p, 1, i - 1); p = substr(p, i + 1)
    if (p in want) print want[p] "\t" formula "\t" version "\t" $0
  }
' "$work/keys" "$work/cellar" >"$work/matches"

missing=
while IFS="$tab" read -r rel _ <&3; do
  awk -F '\t' -v rel="$rel" '$1 == rel { print $2 "\t" $3 "\t" $4 }' "$work/matches" \
    >"$work/these"
  cut -f1,2 "$work/these" | sort -u >"$work/kegs"
  if [ ! -s "$work/kegs" ]; then
    missing="$missing
    $rel"
    continue
  fi
  if [ "$(wc -l <"$work/kegs")" -gt 1 ]; then
    id=$(uuid "$contents/$rel")
    [ -n "$id" ] ||
      die "$rel is in more than one keg, $(tr '\t\n' '/ ' <"$work/kegs"), and has no UUID to" \
        "say which it is from"
    : >"$work/kegs"
    while IFS="$tab" read -r formula version path <&4; do
      [ "$(uuid "$path")" != "$id" ] || printf '%s\t%s\n' "$formula" "$version" >>"$work/kegs"
    done 4<"$work/these"
    sort -u -o "$work/kegs" "$work/kegs"
    [ "$(wc -l <"$work/kegs")" -eq 1 ] ||
      die "$rel is in more than one keg, and its UUID, $id, is in $(wc -l <"$work/kegs" |
        tr -d ' ') of them"
  fi
  IFS="$tab" read -r formula version <"$work/kegs"
  printf '%s\t%s\t%s\n' "$rel" "$formula" "$version" >>"$work/files"
done 3<"$work/keys"
[ -z "$missing" ] ||
  die "no keg in $cellar holds these, so the project each is from is not known:$missing"

# Each formula the bundle has files from, and its version, which is one version a formula.
awk -F '\t' '$2 != "mpv" { print $2 "\t" $3 }' "$work/files" | sort -u >"$work/formulae"
twice=$(cut -f1 "$work/formulae" | uniq -d | tr '\n' ' ')
[ -z "$twice" ] || die "the bundle has files from more than one version of each of: $twice"

# What each formula's keg records of itself, a line each, its fields split on $unit:
# <formula> <version> <source> <licence> <commit> <path> <copy>.
mkdir "$out/formulae"
: >"$work/kegs-say"
while IFS="$tab" read -r formula version <&3; do
  keg=$cellar/$formula/$version
  stable=$(printf '%s\n' "$version" | sed 's/_[0-9][0-9]*$//')
  source=
  licence=
  head=
  path=
  copy=
  if [ -f "$keg/sbom.spdx.json" ]; then
    said=$(jq -r --arg name "$formula" --arg version "$stable" '
      [.packages[] | select(.name == $name and .versionInfo == $version
        and (.SPDXID | startswith("SPDXRef-Archive-")))][0] // {}
      | [.downloadLocation, .licenseConcluded]
      | map(if . == null or . == "NOASSERTION" then "" else . end) | join("\u001f")
    ' "$keg/sbom.spdx.json") || die "jq cannot read $keg/sbom.spdx.json"
    IFS="$unit" read -r source licence <<EOF || true
$said
EOF
  fi
  if [ -f "$keg/INSTALL_RECEIPT.json" ]; then
    said=$(jq -r '.source // {} | select(.tap == "homebrew/core")
      | [.tap_git_head // "", .path // ""] | join("\u001f")
    ' "$keg/INSTALL_RECEIPT.json") || die "jq cannot read $keg/INSTALL_RECEIPT.json"
    IFS="$unit" read -r head path <<EOF || true
$said
EOF
    case $path in
      */homebrew-core/*) path=${path##*/homebrew-core/} ;;
      *) path= ;;
    esac
  fi
  case $source in
    *.git | git+* | git://*) git=1 ;;
    *) git= ;;
  esac
  if [ -f "$keg/.brew/$formula.rb" ]; then
    cp "$keg/.brew/$formula.rb" "$out/formulae/$formula.rb"
    copy=formulae/$formula.rb
    if [ -n "$git" ]; then
      ref=$(awk -v url="$source" '
        !on && index($0, "url \"" url "\"") { on = 1 }
        on {
          s = $0
          while (match(s, /(tag|revision):[[:space:]]*"[^"]*"/)) {
            m = substr(s, RSTART, RLENGTH)
            s = substr(s, RSTART + RLENGTH)
            v = m
            sub(/^[^"]*"/, "", v)
            sub(/"$/, "", v)
            ref = ref (ref == "" ? "" : ", ") (m ~ /^tag/ ? "tag " : "commit ") v
          }
          if ($0 !~ /,[[:space:]]*$/) exit
        }
        END { print ref }
      ' "$keg/.brew/$formula.rb")
      [ -z "$ref" ] || git=
      [ -z "$ref" ] || source="$source ($ref)"
    fi
  fi
  [ -z "$git" ] || source=
  printf '%s\n' "$formula$unit$version$unit$source$unit$licence$unit$head$unit$path$unit$copy" \
    >>"$work/kegs-say"
done 3<"$work/formulae"

# brew info stands in for what a keg does not record.
awk -F "$unit" '$3 == "" || $4 == "" || ($5 == "" && $7 == "") || ($5 != "" && $6 == "") {
  print $1
}' "$work/kegs-say" >"$work/ask"
: >"$work/brew-says"
if [ -s "$work/ask" ]; then
  set --
  while IFS= read -r formula; do set -- "$@" "$formula"; done <"$work/ask"
  HOMEBREW_NO_AUTO_UPDATE=1 "$brew" info --json=v2 --formula "$@" >"$work/info.json" ||
    die "brew info --json=v2 --formula $* failed"
  jq -r '
    def expression:
      if type == "string" then .
      elif type == "object" and has("any_of") then
        "(" + (.any_of | map(expression) | join(" OR ")) + ")"
      elif type == "object" and has("all_of") then
        "(" + (.all_of | map(expression) | join(" AND ")) + ")"
      elif type == "object" then
        to_entries | map(.key + (if (.value | type) == "object" and .value.with
          then " WITH " + .value.with else "" end)) | join(" AND ")
      else "" end;
    .formulae[] | [
      .name,
      .versions.stable + (if .revision > 0 then "_" + (.revision | tostring) else "" end),
      (.license | expression),
      (.urls.stable | .url + ([if .tag then "tag " + .tag else empty end,
        if .revision then "commit " + .revision else empty end]
        | if length > 0 then " (" + join(", ") + ")" else "" end)),
      .tap_git_head // "",
      .ruby_source_path // ""
    ] | join("\u001f")
  ' "$work/info.json" >"$work/brew-says"
fi

awk -F "$unit" -v OFS="$unit" -v problems="$work/problems" '
  function link(commit, path) {
    return "https://github.com/Homebrew/homebrew-core/blob/" commit "/" path
  }
  FILENAME == ARGV[1] {
    now[$1] = $2; licence[$1] = $3; source[$1] = $4; commit[$1] = $5; path[$1] = $6
    next
  }
  {
    f = $1
    same = (f in now) && now[f] == $2
    lacks = ""
    s = $3
    if (s == "" && same) s = source[f]
    if (s == "") lacks = lacks ", a source"
    l = $4
    if (l == "" && same) l = licence[f]
    if (l == "") lacks = lacks ", a licence"
    p = $6 != "" ? $6 : path[f]
    formula = $7
    if ($5 != "" && p != "") formula = (formula == "" ? "" : formula " (") link($5, p) \
      (formula == "" ? "" : ")")
    if (formula == "" && same && commit[f] != "" && path[f] != "")
      formula = link(commit[f], path[f])
    if (formula == "") lacks = lacks ", its formula"
    if (lacks != "") {
      print "    " f " " $2 ": " substr(lacks, 3) (f in now ? "; brew info speaks of " now[f] \
        : "; brew info does not know it") >problems
      next
    }
    print f, $2, l, s, formula
  }
' "$work/brew-says" "$work/kegs-say" >"$work/said"
[ ! -s "$work/problems" ] ||
  die "neither the keg nor brew info, of the version installed, gives these:
$(cat "$work/problems")"

# The licence files, from each keg or from the repository.
bare=
while IFS="$tab" read -r formula version <&3; do
  mkdir "$out/$formula"
  licence_files "$cellar/$formula/$version" >"$work/texts"
  if [ -s "$work/texts" ]; then
    while IFS= read -r t <&4; do cp "$t" "$out/$formula/"; done 4<"$work/texts"
  elif [ -n "$(ls -A "$ours/$formula" 2>/dev/null)" ]; then
    cp "$ours/$formula"/* "$out/$formula/"
  else
    bare="$bare $formula"
  fi
done 3<"$work/formulae"
[ -z "$bare" ] || die "neither the keg nor gui/macos/licenses/ has the licence files of:$bare;" \
  "add them there, from each one's source at the version bundled"

if awk -F '\t' '$2 == "mpv" { found = 1 } END { exit !found }' "$work/files"; then
  [ -f "$ours/mpv/LICENSE.GPL" ] && [ -f "$ours/mpv/LICENSE.LGPL" ] ||
    die "gui/macos/licenses/mpv/ must hold LICENSE.GPL and LICENSE.LGPL"
  mkdir "$out/mpv"
  cp "$ours/mpv"/* "$out/mpv/"
  cp "$mpv_patch" "$out/mpv/mpv-macvk-wid.patch"
fi

mkdir "$out/subcheck"
cp "$repo/LICENSE" "$out/subcheck/LICENSE"

{
  printf 'file\tproject\tversion\tlicence\tsource\tformula\n'
  awk -F '\t' -v OFS='\t' -v unit="$unit" -v licence="$mpv_licence" -v source="$mpv_source" '
    FILENAME == ARGV[1] { split($0, f, unit); said[f[1]] = f[3] "\t" f[4] "\t" f[5]; next }
    $2 == "mpv" { print $1, $2, $3, licence, source, ""; next }
    { print $1, $2, $3, said[$2] }
  ' "$work/said" "$work/files" | LC_ALL=C sort
} >"$out/manifest.tsv"

# The Rust crates the two executables link, as cargo resolves them for the Mac: normal
# dependencies, not those that only build or test them.
asr_gpu=$(printf '%s' "${SUBCHECK_ASR_GPU:-}" | tr '[:upper:]' '[:lower:]')
set --
case "$asr_gpu" in
  "" | off | none | false | 0) ;;
  metal) set -- --features asr-metal ;;
  *) die "unsupported SUBCHECK_ASR_GPU='$SUBCHECK_ASR_GPU' (expected 'metal' or unset)" ;;
esac

(cd "$repo" && cargo tree --locked -e normal --target aarch64-apple-darwin -p subcheck-ffi \
  -p subcheck "$@" --prefix none --format '{p}|{l}|{r}') >"$work/tree" || die "cargo tree failed"
(cd "$repo" && cargo metadata --locked --format-version 1 --filter-platform aarch64-apple-darwin) \
  >"$work/metadata.json" ||
  die "cargo metadata failed"
jq -r '
  .workspace_members as $members | .packages[] |
    [.name, .version, (.manifest_path | rtrimstr("/Cargo.toml")),
      (if (.id as $id | $members | index([$id])) then "member" else "" end)] | @tsv
' "$work/metadata.json" >"$work/packages"
sed 's/ (\*)$//' "$work/tree" | awk -F '|' -v OFS='\t' '
  {
    split($1, word, " ")
    version = word[2]
    sub(/^v/, "", version)
    print word[1], version, $2, $3
  }
' | LC_ALL=C sort -u >"$work/crates"

awk -F '\t' -v OFS="$unit" -v unknown="$work/unknown" '
  FILENAME == ARGV[1] { dir[$1 "\t" $2] = $3; member[$1 "\t" $2] = $4; next }
  $1 == "" { next }
  !(($1 "\t" $2) in dir) { print $1 " " $2 >unknown; next }
  member[$1 "\t" $2] == "" { print $1, $2, $3, $4, dir[$1 "\t" $2] }
' "$work/packages" "$work/crates" >"$work/rust"
[ ! -s "$work/unknown" ] ||
  die "cargo metadata does not say where these crates that cargo tree names are: $(tr '\n' ' ' \
    <"$work/unknown")"
[ -s "$work/rust" ] || die "cargo tree names no crate but the workspace's own"
rule='=============================================================================='
{
  echo "The Rust crates that Contents/MacOS/subcheck and Contents/MacOS/subcheck-macos are built from,"
  echo "but subcheck's own, each with its version, licence and repository, and the text of each"
  echo "licence file it ships."
  while IFS="$unit" read -r name version licence repository dir <&3; do
    printf '\n%s\n%s %s\nLicence: %s\n' "$rule" "$name" "$version" "$licence"
    [ -z "$repository" ] || printf 'Repository: %s\n' "$repository"
    crate_licence_files "$dir" >"$work/texts"
    [ -s "$work/texts" ] || printf '\nThe crate ships no licence file.\n'
    while IFS= read -r t <&4; do
      printf '\n---- %s ----\n\n' "${t#"$dir"/}"
      cat "$t"
    done 4<"$work/texts"
  done 3<"$work/rust"
} >"$out/rust-crates.txt"

echo "licenses.sh: the kegs say each formula's source, licence and formula, but for these, which" \
  "brew info gave:$(awk '{ printf " %s", $1 }' "$work/ask")$([ -s "$work/ask" ] || echo ' none');" \
  "$(awk -F "$unit" '$5 != ""' "$work/kegs-say" | wc -l | tr -d ' ') receipts name the" \
  "homebrew-core commit"
echo "licenses.sh: Contents/Resources/licenses/ has the licences of $(wc -l <"$work/files" |
  tr -d ' ') libraries from $(cut -f2 "$work/files" | sort -u | wc -l | tr -d ' ') projects, and" \
  "of $(wc -l <"$work/rust" | tr -d ' ') Rust crates"
