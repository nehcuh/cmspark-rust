#!/usr/bin/env bash
# Called by the release runner after download-artifact. Every desktop runner
# has already opened its own archive with the production updater. Require those
# exact bytes and the complete matrix before staging anything for publication.
set -euo pipefail
shopt -s dotglob nullglob
fail() { echo "Native release rejected: $*" >&2; exit 1; }

[[ $# == 1 && "$1" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || fail "invalid tag"
[[ -d artifacts && ! -L artifacts && -d dist-release && ! -L dist-release ]] || fail "missing staging root"
roots=(artifacts/native-*)
staged=(dist-release/CMspark-Native-*)
[[ ${#roots[@]} == 3 && ${#staged[@]} == 0 ]] || fail "unexpected native artifact set"

check_digest() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi
}

expected_entries() {
  case "$1" in
    macOS) printf '%s\n' "CMspark Native.app/" "CMspark Native.app/Contents/"{,Info.plist,MacOS/,MacOS/CMsparkNative,Resources/,Resources/CMspark.icns,Resources/whisper-licenses.txt,_CodeSignature/,_CodeSignature/CodeResources} ;;
    Linux) printf '%s\n' cmspark-native README.txt audio-licenses.txt ;;
    Windows) printf '%s\n' CMsparkNative.exe README.txt audio-licenses.txt ;;
  esac
}

payloads=()
check_payload() {
  local dir=$1 name=$2 limit=$3
  local file="$dir/$name"
  [[ -s "$file" && -f "$file" && ! -L "$file" && -f "$file.sha256" && ! -L "$file.sha256" ]] || fail "expected exactly $name and its SHA-256"
  (( $(wc -c < "$file") <= limit )) || fail "oversized $name"
  (cd "$dir" && check_digest "$name" | cmp - "$name.sha256") || fail "digest mismatch for $name"
  payloads+=("$file")
}

for os in macOS Linux Windows; do
  count=2
  case "$os" in
    macOS) target=arm64 ;;
    Linux) target=linux-x64 ;;
    Windows) target=windows-x64; count=4 ;;
  esac
  dir="artifacts/native-$os"
  [[ -d "$dir" && ! -L "$dir" ]] || fail "missing $os"
  entries=("$dir"/*)
  # upload-artifact preserves the directory after its first wildcard.
  if [[ ${#entries[@]} == 1 && -d "${entries[0]}" && ! -L "${entries[0]}" ]]; then
    dir="${entries[0]}"
    entries=("$dir"/*)
  fi
  name="CMspark-Native-$1-$target.zip"
  file="$dir/$name"
  [[ ${#entries[@]} == "$count" ]] || fail "expected exactly $count files for $os"
  check_payload "$dir" "$name" 536870912
  listing=$(unzip -Z1 "$file" | LC_ALL=C sort) || fail "cannot list $name"
  [[ "$listing" = "$(expected_entries "$os" | LC_ALL=C sort)" ]] || fail "wrong platform or contents in $name"
  if [[ "$os" != macOS ]]; then
    label=$(unzip -p "$file" README.txt | sed -n '1,2p') || fail "cannot read $name identity"
    [[ "$label" = "$(printf 'CMspark Native %s\n%s' "${1#v}" "$target")" ]] || fail "wrong build for $name"
  fi
  unzip -tq "$file" || fail "invalid ZIP for $name"
  if [[ "$os" == Windows ]]; then
    setup="${name%.zip}-Setup.exe"
    check_payload "$dir" "$setup" 268435456
    unzip -p "$file" CMsparkNative.exe | cmp - "$dir/$setup" || fail "installer differs from portable executable"
  fi
done

set -C
for file in "${payloads[@]}"; do
  name="${file##*/}"
  cat "$file" > "dist-release/$name"
  (cd dist-release && check_digest "$name") | cmp - "$file.sha256" || fail "staging changed $name"
done
