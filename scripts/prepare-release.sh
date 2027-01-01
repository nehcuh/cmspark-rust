#!/usr/bin/env bash
# Assemble only artifacts already checked by the independent desktop and browser jobs.
set -euo pipefail
export LC_ALL=C
shopt -s dotglob nullglob
fail() { echo "Release rejected: $*" >&2; exit 1; }
[[ $# == 2 ]] || fail "expected tag and artifact directory"
repo=$(cd "$(dirname "$0")/.." && pwd)
version=$(bash "$repo/scripts/version.sh" "$1")
tag="v$version"
rev=$(cat "$repo/chrome-extension/scripts/aac-ffmpeg-revision.txt")
[[ "$rev" =~ ^[a-f0-9]{40}$ ]] || fail "invalid AAC source revision"
cd "$2"
[[ ! -e release && ! -L release ]] || fail "output already exists"
check_set() {
  local dir=$1 item
  shift
  [[ -d "$dir" && ! -L "$dir" ]] || fail "missing $dir"
  local files=("$dir"/*)
  [[ ${#files[@]} == $# ]] || fail "wrong number of files in $dir"
  for item in "$@"; do
    [[ -f "$dir/$item" && ! -L "$dir/$item" && -s "$dir/$item" ]] || fail "invalid $item"
  done
}
archives=("CMspark-Native-$tag-"{arm64,linux-x64,windows-x64}.zip)
windows="CMspark-Native-$tag-windows-x64"
installer="$windows-Setup.exe"
client="CMspark-Chrome-Extension-$tag.zip"
source="ffmpeg-$rev.tar.gz"
check_set desktops "${archives[@]}" "$installer" SHA256SUMS
check_set extension "$client" "$client.sha256" "$source"
(cd desktops && sha256sum "${archives[@]}" "$installer" | cmp - SHA256SUMS)
(cd extension && sha256sum "$client" | cmp - "$client.sha256")
for item in "${archives[@]}"; do unzip -tqq "desktops/$item"; done
unzip -p "desktops/$windows.zip" CMsparkNative.exe | cmp - "desktops/$installer" || fail "installer differs from portable executable"
unzip -tqq "extension/$client"
worker=$(unzip -p "extension/$client" manifest.json | jq -ser --arg v "$version" '
  select(length == 1) | .[0]
  | select(.version_name == $v and .manifest_version == 3 and .name == "CMspark Browser Agent")
  | (.version | strings | split(".") | last) as $build
  | select(.version == ($v + "." + $build))
  | select($build | test("\\A[1-9][0-9]{0,4}\\z") and (tonumber <= 65535))
  | .background.service_worker
  | select(type == "string" and test("\\Astatic/background/index\\.[a-f0-9]{16}\\.js\\z"))
') || fail "invalid Chrome worker entry or manifest"
[[ $(unzip -Z1 "extension/$client" | grep -Fxc -- "$worker") == 1 ]] || fail "missing or duplicate Chrome worker"
worker_hash=$(unzip -p "extension/$client" "$worker" | sha256sum)
[[ "$worker_hash" != "$(sha256sum </dev/null)" ]] || fail "empty Chrome worker"
[[ "$worker" == "static/background/index.${worker_hash:0:16}.js" ]] || fail "Chrome worker hash mismatch"
unzip -p "extension/$client" licenses/aac-encoder/SOURCE.txt |
  grep -Fx "https://github.com/nehcuh/cmspark-rust/releases/download/$tag/$source" >/dev/null
id=$(gzip -dc "extension/$source" | { git get-tar-commit-id; cat >/dev/null; })
[[ "$id" == "$rev" ]] || fail "wrong FFmpeg source commit"
stage=$(mktemp -d .assemble.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
for item in "${archives[@]}" "$installer"; do cp "desktops/$item" "$stage/"; done
cp "extension/$client" "extension/$client.sha256" "extension/$source" "$stage/"
(cd "$stage" && sha256sum * > SHA256SUMS && sha256sum -c SHA256SUMS)
mv "$stage" release
echo "Verified $tag with three desktop ZIPs, Windows Setup, the Chrome client and corresponding FFmpeg source."
