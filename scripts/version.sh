#!/usr/bin/env bash
# The workspace version is inherited by both crates. Refuse stale lockfiles.
set -euo pipefail
cd "$(dirname "$0")/.."
id=$(cargo pkgid --locked --offline -p cmspark-native)
version=${id##*@}
[[ "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || {
  echo 'Expected a stable workspace version' >&2
  exit 1
}
if [[ $# -gt 1 || ( $# == 1 && "$1" != "v$version" ) ]]; then
  echo "Expected tag v$version" >&2
  exit 1
fi
printf '%s\n' "$version"
