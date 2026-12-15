#!/bin/bash
# The production archive test runs first. Check the observer separately with
# disposable processes and fixture records, including a real deadline overrun.
set -euo pipefail
tmp=$(mktemp -d /private/tmp/cmspark-readiness.XXXXXXXX)
trap 'rm -rf -- "$tmp"' EXIT
observe() {
  local start
  start=$(/usr/bin/perl -MTime::HiRes=clock_gettime,CLOCK_MONOTONIC -e 'printf "%.0f",clock_gettime(CLOCK_MONOTONIC)*1000')
  /usr/bin/perl "$(dirname "$0")/macos-readiness.pl" "$start" "$$" "$tmp" "$tmp/fixture" "$tmp/conversations.sqlite3" "$1"
}
sqlite3 "$tmp/conversations.sqlite3" "CREATE TABLE native_jobs(state TEXT);"
echo fixture >"$tmp/native-control-v1"
cat >"$tmp/fixture" <<'SH'
#!/bin/bash
set -eu
[[ "$1" == --status ]]
cat "$HOME/response"
SH
chmod 700 "$tmp/fixture"
valid="{\"method\":\"status\",\"pid\":$$,\"accepted\":true,\"status\":{\"connected_extensions\":0}}"
echo "$valid" >"$tmp/response"
observe positive
for invalid in "${valid/status/show}" "${valid/$$/0}" "${valid/true/false}" "${valid/true/1}" "${valid/:0/:1}"; do
  echo "$invalid" >"$tmp/response"
  if observe invalid; then echo 'accepted invalid status' >&2; exit 1; fi
done
echo "$valid" >"$tmp/response"
sqlite3 "$tmp/conversations.sqlite3" "INSERT INTO native_jobs VALUES ('running');"
# A clean status response with an unsettled job cannot satisfy the gate.
if observe pending; then exit 1; fi
sqlite3 "$tmp/conversations.sqlite3" "DELETE FROM native_jobs;"
sed -i '' '/^cat /i\
sleep 5
' "$tmp/fixture"
if observe timeout; then exit 1; fi
echo 'PASS  observer rejects wrong PID, method, receipt, connections, pending jobs and late answers'
