#!/usr/bin/env bash
# Run inside a dedicated Xvfb display. No clicks, model calls or device access.
set -euo pipefail
[[ $(uname -s) == Linux && $# == 1 && -x "$1" && -n ${DISPLAY:-} ]] || {
  echo "Usage: xvfb-run -a bash tests/standalone-linux.sh <release-binary>" >&2; exit 2
}
for tool in setsid xdotool sqlite3 pgrep timeout; do command -v "$tool" >/dev/null; done
binary=$(realpath "$1")
sandbox=$(mktemp -d /tmp/cmspark-native.XXXXXXXX)
owned=""
cleanup() {
  if [[ -n "$owned" ]]; then
    # setsid gives this launch its own group, including any unexpected helpers.
    kill -KILL -- "-$owned" 2>/dev/null || true
    wait "$owned" 2>/dev/null || true
  fi
  case "$sandbox" in /tmp/cmspark-native.????????) rm -rf -- "$sandbox";; esac
}
trap cleanup EXIT
trap 'exit 1' INT TERM HUP
export HOME="$sandbox/home" XDG_DATA_HOME="$sandbox/data" XDG_RUNTIME_DIR="$sandbox/runtime"
export XDG_CONFIG_HOME="$sandbox/config" XDG_CACHE_HOME="$sandbox/cache"
mkdir -m 700 "$HOME" "$XDG_RUNTIME_DIR"
unset WAYLAND_DISPLAY WAYLAND_SOCKET
db="$XDG_DATA_HOME/cmspark-native/conversations.sqlite3"
setsid "$binary" --companion &
owned=$!

window() { xdotool search --onlyvisible --all --pid "$owned" --name '^CMspark$'; }
for ((i=0; i<150; i++)); do
  kill -0 "$owned"
  if [[ -s "$db" ]] && id=$(window) && [[ $id =~ ^[0-9]+$ ]]; then break; fi
  sleep 0.1
done
[[ $i -lt 150 ]] || { echo "Missing visible CMspark window or isolated database" >&2; exit 1; }
sleep 1
[[ "$binary" -ef "/proc/$owned/exe" && $(window) == "$id" ]]
if pgrep -P "$owned"; then echo "Unexpected child process" >&2; exit 1; else [[ $? == 1 ]]; fi
[[ $(sqlite3 -readonly "$db" 'PRAGMA integrity_check; SELECT count(*) FROM threads; SELECT count(*) FROM native_jobs;') == $'ok\n0\n0' ]]
# An older notebook-only executable can still create threads and native_jobs.
# Check that this release also initialized the local extension backend without
# restoring a pairing, any personal data, or an executable schedule.
[[ ! -e "$(dirname "$db")/extension-pairing-v1" ]]
[[ $(sqlite3 -readonly "$db" '
  SELECT 1 FROM panel_activity WHERE singleton=1 AND revision=0
    AND NOT EXISTS(SELECT 1 FROM host_files)
    AND NOT EXISTS(SELECT 1 FROM panel_documents)
    AND NOT EXISTS(SELECT 1 FROM panel_activity_images)
    AND NOT EXISTS(SELECT 1 FROM panel_personal_todos)
    AND NOT EXISTS(SELECT 1 FROM native_schedules);') == 1 ]]
kill -0 "$owned"
if timeout 8 "$binary" --install-user >"$sandbox/install.log" 2>&1; then
  echo "Replaced an active workspace" >&2; exit 1
else
  [[ $? == 1 && ! -e "$XDG_DATA_HOME/cmspark-native-app/cmspark-native" ]]
fi

# Exercise the same authenticated lifecycle channel as a second invocation.
# Require proof of the process we just started, then use the normal quit path.
control="$(dirname "$db")/native-control-v1"
[[ -f "$control" && ! -L "$control" ]]
for action in status show settings stop; do
  reply=$(timeout 8 "$binary" "--$action")
  [[ "$reply" == *'"accepted":true'* && "$reply" == *"\"method\":\"$action\""* ]]
  [[ "$reply" =~ \"pid\":$owned([,}]) ]]
done
for ((i=0; i<50; i++)); do
  kill -0 "$owned" 2>/dev/null || break
  sleep 0.1
done
[[ $i -lt 50 ]] || { echo "Authenticated stop did not exit the application" >&2; exit 1; }
wait "$owned"
owned=""
[[ ! -e "$control" ]]
if timeout 8 "$binary" --status 2>/dev/null; then
  echo "Stale status accepted after shutdown" >&2; exit 1
else
  [[ $? == 1 ]]
fi
echo "PASS  standalone release, visible X11 window, isolated SQLite database, status, show and clean stop"
