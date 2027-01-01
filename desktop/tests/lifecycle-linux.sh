#!/usr/bin/env bash
# Never drive a caller's display or bus. X11, the installed program, startup
# directories and D-Bus all belong to this one invocation.
set -euo pipefail
[[ $(uname -s) == Linux && $# == 1 && -x $1 ]] || exit 2
for tool in Xvfb xauth xwd xdotool dbus-daemon dbus-send gzip timeout; do command -v "$tool" >/dev/null; done
package=$(realpath "$1")
umask 077
sandbox=$(mktemp -d /tmp/cmspark-life.XXXXXXXX)
server="" bus="" owner=""
cleanup() {
  for pid in "$owner" "$bus" "$server"; do
    if [[ -n "$pid" ]]; then
      kill -TERM "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
    fi
  done
  case $sandbox in /tmp/cmspark-life.????????) rm -rf -- "$sandbox";; esac
}
trap cleanup EXIT
trap 'exit 1' INT TERM HUP
export HOME="$sandbox/home" XDG_DATA_HOME="$sandbox/data" XDG_CACHE_HOME="$sandbox/cache"
export XDG_CONFIG_HOME="$sandbox/config" XDG_RUNTIME_DIR="$sandbox/runtime"
export XAUTHORITY="$sandbox/auth" LC_ALL=C.UTF-8
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET XDG_SESSION_TYPE DBUS_SESSION_BUS_ADDRESS
mkdir "$HOME" "$XDG_RUNTIME_DIR"
display=$((1000+RANDOM))
export DISPLAY=":$display"
[[ ! -e /tmp/.X11-unix/X$display && ! -e /tmp/.X$display-lock ]]
touch "$XAUTHORITY"
xauth -f "$XAUTHORITY" add "$DISPLAY" . "$(tr -d '-' </proc/sys/kernel/random/uuid)"
Xvfb "$DISPLAY" -nolisten tcp -auth "$XAUTHORITY" -screen 0 1440x900x24 -dpi 96 &
server=$!
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
dbus-daemon --session --nofork --address="$DBUS_SESSION_BUS_ADDRESS" &
bus=$!
for ((i=0;i<80;i++)); do
  kill -0 "$server" && kill -0 "$bus"
  if [[ -S $XDG_RUNTIME_DIR/bus && -S /tmp/.X11-unix/X$display ]] && xdotool getdisplaygeometry >/dev/null 2>&1; then break; fi
  sleep .05
done
[[ $i -lt 80 && $(tr -d '[:space:]' <"/tmp/.X$display-lock") == "$server" ]]
# Mesa 22's emulated Vulkan surface may be mapped yet present only black
# pixels on Xvfb. Exercise GPUI's EGL renderer in this process tree only.
export VK_ICD_FILENAMES=/dev/null VK_DRIVER_FILES=/dev/null LIBGL_ALWAYS_SOFTWARE=1
"$package" --install-user
binary="$XDG_DATA_HOME/cmspark-native-app/cmspark-native"
login="$XDG_CONFIG_HOME/autostart/io.cmspark.Native.desktop"
[[ ! -e $login ]]
"$binary" --jobs &
owner=$!
visible() {
  # Some X11 builds only match the legacy title in search --name. Compare
  # _NET_WM_NAME exactly so the Chinese utility titles work as well.
  local id title found=1
  for id in $(xdotool search --onlyvisible --all --pid "$owner" --name '.*'); do
    title=$(xdotool getwindowname "$id" 2>/dev/null) || continue
    if [[ $title == "$1" ]]; then echo "$id"; found=0; fi
  done
  return "$found"
}
await_window() {
  for ((t=0;t<100;t++)); do
    kill -0 "$owner" || return 1
    if wid=$(visible "$1") && [[ $wid =~ ^[0-9]+$ ]]; then echo "$wid"; return 0; fi
    sleep .1
  done
  return 1
}
assert_hidden() {
  if visible "$1" >/dev/null; then
    echo "Unexpected visible window: $1" >&2
    exit 1
  fi
}
await_hidden() {
  local n
  for ((n=0;n<50;n++)); do
    if ! visible "$1" >/dev/null; then return 0; fi
    sleep .1
  done
  return 1
}
main=$(await_window CMspark)
[[ "$binary" -ef "/proc/$owner/exe" ]]
xdotool windowfocus "$main"
# Reject a blank window even when X11 reports it visible.
for ((i=0;i<100;i++)); do
  if (( $(xwd -silent -id "$main" |gzip -1 |wc -c) > 32000 )); then break; fi
  sleep .1
done
[[ $i -lt 100 ]]
click() {
  kill -0 "$server"
  xdotool mousemove --window "$1" "$2" "$3"
  sleep .1
  xdotool mousedown "$4"
  sleep .08
  xdotool mouseup "$4"
}
hide() {
  click "$main" 455 239 1
  await_hidden CMspark
  [[ $(timeout 6 "$binary" --status) == *"\"pid\":$owner,"* ]]
}
click "$main" 365 199 1
tasks=$(await_window 'CMspark · 我的待办')
xdotool windowfocus "$tasks"
sleep .25
xdotool key Escape
await_hidden 'CMspark · 我的待办'
[[ $(visible CMspark) == "$main" ]]
xdotool windowfocus "$main"
# Tasks now has a screenshot picker between personal todos and Mini.
mini_x=535
click "$main" "$mini_x" 199 1
mini=$(await_window 'CMspark Mini')
[[ $(xdotool getwindowfocus) == "$main" ]]
before=$(xdotool getwindowgeometry --shell "$mini")
[[ $before == *'WIDTH=58'* && $before == *'HEIGHT=58'* ]]
xdotool mousemove --window "$mini" 25 26 mousedown 1
xdotool mousemove_relative -- -7 -5
sleep .15
xdotool mousemove_relative -- -23 -13
sleep .15
xdotool mouseup 1
[[ $(xdotool getwindowgeometry --shell "$mini") != "$before" ]]
hide
# A second launch must raise the owner, without opening a second editor.
timeout 6 "$binary"
[[ $(await_window CMspark) == "$main" ]]
hide
click "$mini" 24 24 1
actions=$(await_window 'CMspark Actions')
assert_hidden CMspark
click "$actions" 66 79 1
quick=$(await_window 'CMspark · 快速对话')
assert_hidden CMspark
xdotool windowfocus "$quick"
sleep .25
# The collapse button is at the right edge. A fixed x can hit the
# neighboring "continue in main window" button on a wider chat.
quick_width=$(xdotool getwindowgeometry --shell "$quick" | sed -n 's/^WIDTH=//p')
[[ $quick_width =~ ^[0-9]+$ && $quick_width -gt 45 ]]
click "$quick" "$((quick_width - 45))" 33 1
await_hidden 'CMspark · 快速对话'
# Closing a utility while the editor is hidden must not stop the main event
# pump. Check both the authenticated control socket and the next Mini action.
[[ $(timeout 6 "$binary" --status) == *"\"pid\":$owner,"* ]]
assert_hidden CMspark
click "$mini" 24 24 1
actions=$(await_window 'CMspark Actions')
# Only an explicit entry or a hold should raise the workspace.
click "$actions" 83 244 1
[[ $(await_window CMspark) == "$main" ]]
hide
xdotool mousemove --window "$mini" 24 24 mousedown 1
sleep .6
xdotool mouseup 1
[[ $(await_window CMspark) == "$main" ]]
assert_hidden 'CMspark Actions'
click "$mini" 24 24 3
await_hidden 'CMspark Mini'
# Real session-bus SNI, even without a desktop shell hosting the tray.
sni="org.kde.StatusNotifierItem-$owner-1"
dbus-send --session --print-reply --dest="$sni" /StatusNotifierItem \
  org.freedesktop.DBus.Properties.Get string:org.kde.StatusNotifierItem string:Title |grep -F '"CMspark"'
main_height=$(xdotool getwindowgeometry --shell "$main" | sed -n 's/^HEIGHT=//p')
[[ $main_height =~ ^[0-9]+$ && $main_height -gt 120 ]]
click "$main" 120 "$((main_height - 97))" 1
sleep .3
click "$main" "$mini_x" 199 1
await_window 'CMspark Mini' >/dev/null
hide
dbus-send --session --print-reply --dest="$sni" /StatusNotifierItem \
    org.kde.StatusNotifierItem.Activate int32:0 int32:0
[[ $(await_window CMspark) == "$main" ]]
# Quit while Mini is still open. This must both release the lock and avoid
# re-entering the workspace from its synchronous window-close callback.
timeout 8 "$binary" stop
wait "$owner"
owner=""
[[ ! -e $login && ! -e "$XDG_DATA_HOME/cmspark-native/native-control-v1" ]]
"$package" --uninstall-user
[[ ! -e $binary && -s $XDG_DATA_HOME/cmspark-native/conversations.sqlite3 ]]
echo 'PASS  visible pixels, personal tasks, independent Mini, quick chat, background, authenticated relaunch, system tray and clean exit'
