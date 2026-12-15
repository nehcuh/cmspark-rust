#!/usr/bin/env bash
# Only print the draft ID after every uploaded filename and digest agrees with
# the local release, including both the Windows ZIP and standalone installer.
set -euo pipefail
export LC_ALL=C
[[ $# == 2 ]] || exit 1
cd "$2"
id=$(jq -er --arg tag "$1" '
  select(.draft == true and .prerelease == false and .tag_name == $tag and
    (.assets | type == "array" and length == 8 and all(
      .state == "uploaded" and (.size | type == "number" and . > 0) and
      (.name | test("^[A-Za-z0-9_.-]+$")) and
      (.digest | test("^sha256:[a-f0-9]{64}$"))
    ))) | .id
' draft.json)
[[ "$id" =~ ^[0-9]+$ ]]
jq -r '.assets[] | [(.digest | sub("^sha256:"; "")), .name] | join("  ")' draft.json | sort > uploaded
(cd release && sha256sum *) | sort | diff -u - uploaded >&2
printf '%s\n' "$id"
