#!/bin/bash
# Verify the actual bundle, not a cargo build directory. No browser, capture or model calls.
set -euo pipefail
[[ "$(uname -s)" == Darwin && $# == 1 && -f "$1" ]] || { echo "Usage: bash tests/standalone-macos.sh <zip>" >&2; exit 2; }
sandbox="$(mktemp -d /private/tmp/cmspark-acceptance.XXXXXXXX)"
owned=""
cleanup() {
  if [[ -n "$owned" ]]; then
    kill -TERM "$owned" 2>/dev/null || true
    wait "$owned" 2>/dev/null || true
  fi
  case "$sandbox" in /private/tmp/cmspark-acceptance.????????) rm -rf -- "$sandbox";; esac
}
trap cleanup EXIT
ditto -x -k "$1" "$sandbox"
app="$sandbox/CMspark Native.app"
binary="$app/Contents/MacOS/CMsparkNative"
codesign --verify --strict --deep "$app"
[[ -x "$binary" && -s "$app/Contents/Resources/whisper-licenses.txt" ]]
[[ "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" = io.cmspark.native ]]
if [[ -n "${CMSPARK_NATIVE_VERSION:-}" ]]; then
  for key in CFBundleVersion CFBundleShortVersionString; do
    [[ "$(plutil -extract "$key" raw "$app/Contents/Info.plist")" = "$CMSPARK_NATIVE_VERSION" ]]
  done
fi
for key in NSSpeechRecognitionUsageDescription NSMicrophoneUsageDescription NSAudioCaptureUsageDescription NSScreenCaptureUsageDescription; do
  plutil -extract "$key" raw -expect string "$app/Contents/Info.plist" >/dev/null
done
# A system dylib (including a framework written in Swift) is not a bundled helper.
[[ "$(find "$app" -type f -perm +111 | wc -l | tr -d ' ')" == 1 ]]
[[ -z "$(find "$app" \( -iname '*.dylib' -o -iname '*.node' -o -iname '*.js' -o -name node_modules -o -iname '*.bin' \) -print)" ]]
otool -L "$binary" | awk 'NR>1 && $1 !~ /^\/(usr\/lib|System\/Library)\// { print "Unexpected library", $1; bad=1 } END { exit bad }'
if grep -aEq '工作台设计评审|离线模拟回复|把评审记录整理成行动清单' "$binary"; then echo "Fixture in build" >&2; exit 1; fi
db="$sandbox/Library/Application Support/CMspark Native/conversations.sqlite3"
control() {
  env HOME="$sandbox" CFFIXED_USER_HOME="$sandbox" TMPDIR="$sandbox" PATH=/usr/bin:/bin "$binary" "--$1"
}
if control status 2>/dev/null; then echo "stale control endpoint" >&2; exit 1; else [[ $? == 1 ]]; fi
monotonic_ms() {
  /usr/bin/perl -MTime::HiRes=clock_gettime,CLOCK_MONOTONIC -e 'printf "%.0f",clock_gettime(CLOCK_MONOTONIC)*1000'
}
run_workspace() {
  # Even the old arguments cannot select the linked host in this package.
  env HOME="$sandbox" CFFIXED_USER_HOME="$sandbox" TMPDIR="$sandbox" PATH=/usr/bin:/bin "$binary" --companion "$1" >"$sandbox/app.log" 2>&1 &
  owned=$!
  # Store::open precedes creation of the GPUI window. The SQLite file can
  # already be readable before Workspace::start_control publishes its record.
  # Publication alone doesn't prove the UI event loop is pumping. Use
  # read-only status for readiness within the original 5-second budget,
  # then require every lifecycle command below to succeed on its first call.
  local i response action endpoint="${db%/*}/native-control-v1" start ready=0
  start=$(monotonic_ms)
  for ((i=0;i<100;i++)); do
    (( $(monotonic_ms) - start < 5000 )) || break
    kill -0 "$owned"
    if [[ -s "$db" && -f "$endpoint" && -s "$endpoint" && ! -L "$endpoint" ]] &&
       [[ "$(sqlite3 -readonly "$db" "SELECT count(*) FROM native_jobs WHERE state='running'" 2>/dev/null || true)" == 0 ]] &&
       response="$(control status 2>/dev/null)"; then
      [[ "$(plutil -extract pid raw -o - - <<< "$response")" == "$owned" ]]
      [[ "$(plutil -extract method raw -o - - <<< "$response")" == status ]]
      [[ "$(plutil -extract accepted raw -o - - <<< "$response")" == true ]]
      [[ "$(plutil -extract status.connected_extensions raw -o - - <<< "$response")" == 0 ]]
      if (( $(monotonic_ms) - start < 5000 )); then ready=1; fi
      break
    fi
    sleep 0.05
  done
  if (( !ready )); then
    echo "$1 workspace did not return authenticated status and settle jobs within 5 seconds" >&2
    exit 1
  fi
  sleep 0.6
  kill -0 "$owned"
  if pgrep -P "$owned"; then echo "Unexpected child process" >&2; exit 1; fi
  [[ "$(sqlite3 -readonly "$db" 'PRAGMA integrity_check')" == ok ]]
  [[ "$(sqlite3 -readonly "$db" 'SELECT count(*) FROM threads')" == 0 ]]
  for action in status show settings stop; do
    response="$(control "$action")" || { echo "$1 rejected control action $action" >&2; exit 1; }
    [[ "$(plutil -extract pid raw -o - - <<< "$response")" == "$owned" ]]
    [[ "$(plutil -extract method raw -o - - <<< "$response")" == "$action" ]]
    [[ "$(plutil -extract accepted raw -o - - <<< "$response")" == true ]]
  done
  for ((i=0;i<150;i++)); do
    kill -0 "$owned" 2>/dev/null || break
    sleep 0.05
  done
  if kill -0 "$owned" 2>/dev/null; then echo "workspace failed to stop" >&2; exit 1; fi
  wait "$owned"
  owned=""
  [[ ! -e "$(dirname "$db")/native-control-v1" ]]
  if control status 2>/dev/null; then echo "control endpoint survived quit" >&2; exit 1; else [[ $? == 1 ]]; fi
}
run_workspace --meeting
[[ "$(sqlite3 "$db" 'SELECT count(*) FROM native_jobs')" == 0 ]]
sqlite3 "$db" "INSERT INTO native_jobs (kind,started,state,file) VALUES ('Click',0,'running','')"
run_workspace --jobs
[[ "$(sqlite3 "$db" "SELECT kind||'/'||state FROM native_jobs")" == "Click/interrupted" ]]
echo "PASS  signed standalone bundle, system libraries, isolated startup, authenticated UI status/show/stop, interruption without replay"
