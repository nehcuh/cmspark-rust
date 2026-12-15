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
version=$(bash "$(dirname "$0")/../../scripts/version.sh")
for key in CFBundleVersion CFBundleShortVersionString; do
  [[ "$(plutil -extract "$key" raw "$app/Contents/Info.plist")" = "$version" ]]
done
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
  # Start the five-second budget before exec. Report which stage was reached
  # without exposing the private control record or its authentication key.
  local i response action jobs_pid authenticated endpoint="${db%/*}/native-control-v1" start now elapsed
  local db_ms=-1 record_ms=-1 settled_ms=-1 response_ms=-1 ready_ms=-1 attempts=0
  start=$(monotonic_ms)
  # Even the old arguments cannot select the linked host in this package.
  env CMSPARK_LAUNCH_TRACE=1 HOME="$sandbox" CFFIXED_USER_HOME="$sandbox" TMPDIR="$sandbox" PATH=/usr/bin:/bin "$binary" --companion "$1" >"$sandbox/app.log" 2>&1 &
  owned=$!
  # Store::open precedes creation of the GPUI window. The SQLite file can
  # already be readable before Workspace::start_control publishes its record.
  # Publication alone doesn't prove the UI event loop is pumping. Use
  # read-only status for readiness within the original 5-second budget,
  # then require every lifecycle command below to succeed on its first call.
  for ((i=0;i<100;i++)); do
    now=$(monotonic_ms)
    elapsed=$((now-start))
    (( elapsed < 5000 )) || break
    kill -0 "$owned" || break
    if [[ -s "$db" ]]; then
      if (( db_ms < 0 )); then db_ms=$elapsed; fi
      if [[ -s "$endpoint" && -f "$endpoint" && ! -L "$endpoint" ]]; then
        if (( record_ms < 0 )); then record_ms=$elapsed; fi
        # Both independent probes must succeed in the same iteration. Serial
        # process launch overhead otherwise counts twice on cold macOS VMs.
        (
          jobs=$(sqlite3 -readonly "$db" "SELECT count(*) FROM native_jobs WHERE state='running'") || exit 1
          [[ "$jobs" == 0 ]] || exit 1
          echo "$(($(monotonic_ms)-start))"
        ) >"$sandbox/jobs.ms" 2>"$sandbox/sql.err" &
        jobs_pid=$!
        attempts=$((attempts+1))
        authenticated=0
        if response="$(control status 2>"$sandbox/status.err")"; then
          response_ms=$(($(monotonic_ms)-start))
          authenticated=1
        fi
        if wait "$jobs_pid"; then
          settled_ms=$(<"$sandbox/jobs.ms")
          if (( authenticated )); then
            # Parse once, including exact PID, status method, boolean receipt
            # and extension count. Count verification time against the budget.
            ready_ms=$(/usr/bin/perl -MTime::HiRes=clock_gettime,CLOCK_MONOTONIC -MJSON::PP -e '
              my ($pid, $start) = @ARGV;
              local $/;
              my $r = decode_json(scalar <STDIN>);
              die "invalid readiness status" unless
                ($r->{pid} // "") eq $pid && ($r->{method} // "") eq "status" &&
                JSON::PP::is_bool($r->{accepted}) && $r->{accepted} &&
                !JSON::PP::is_bool($r->{status}{connected_extensions}) &&
                ($r->{status}{connected_extensions} // "") eq "0";
              printf "%.0f", clock_gettime(CLOCK_MONOTONIC)*1000 - $start
            ' "$owned" "$start" <<< "$response")
            break
          fi
        fi
      fi
    fi
    sleep 0.05
  done
  echo "$1 readiness (ms): database=$db_ms control=$record_ms jobs=$settled_ms status=$response_ms verified=$ready_ms attempts=$attempts"
  if (( ready_ms < 0 || ready_ms >= 5000 )); then
    echo "$1 workspace did not return authenticated status and settle jobs within 5 seconds" >&2
    for log in app.log sql.err status.err; do
      if [[ -s "$sandbox/$log" ]]; then tail -15 "$sandbox/$log" >&2; fi
    done
    if kill -0 "$owned" 2>/dev/null; then
      sample "$owned" 1 10 -file "$sandbox/sample" >/dev/null 2>&1 || true
      if [[ -s "$sandbox/sample" ]]; then head -64 "$sandbox/sample" >&2; fi
    fi
    exit 1
  fi
  sleep 0.6
  grep -E '^desktop init [a-z-]+ [0-9]+ms$' "$sandbox/app.log" || true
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
