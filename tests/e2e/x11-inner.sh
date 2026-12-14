#!/usr/bin/env bash
# Runs inside the container and D-Bus session made by x11.sh.
set -Eeuo pipefail
trap 'echo "FAIL: line $LINENO: $BASH_COMMAND"; cat /tmp/app.log 2>/dev/null' ERR
app=/bin-under-test/voidside
export HOME=/tmp/home XDG_CONFIG_HOME=/tmp/config XDG_STATE_HOME=/tmp/state \
    XDG_DATA_HOME=/tmp/data XDG_CACHE_HOME=/tmp/cache XDG_RUNTIME_DIR=/tmp/runtime \
    VOIDSIDE_DDCUTIL=/bin/false DISPLAY=:7
unset WAYLAND_DISPLAY
mkdir -p "$HOME"
mkdir -m 700 "$XDG_RUNTIME_DIR"
log=/tmp/app.log

pause() { read -r -t "$1" <> <(:) || true; }
fail() {
    echo "FAIL: $1"
    echo "--- app log"; cat "$log" 2>/dev/null
    echo "--- picom"; tail -5 /tmp/picom.log 2>/dev/null
    import -window root /shots/failure.png || true
    exit 1
}
passed=0
ok() { passed=$((passed + 1)); echo "ok: $1"; }

Xvfb :7 -screen 0 2560x720x24 -nolisten tcp -noreset >/tmp/xvfb.log 2>&1 &
for _ in $(seq 100); do xprop -root >/dev/null 2>&1 && break; pause 0.1; done
xrandr --setmonitor LEFT 1280/339x720/191+0+0 screen
xrandr --setmonitor RIGHT 1280/339x720/191+1280+0 none
openbox >/tmp/openbox.log 2>&1 &
for _ in $(seq 100); do xprop -root _NET_SUPPORTED 2>/dev/null | grep -q _NET_ACTIVE && break; pause 0.1; done
start_compositor() {
    picom --backend xrender --config /dev/null >/tmp/picom.log 2>&1 &
    picom_pid=$!
    pause 1
    kill -0 "$picom_pid" || fail "picom did not start"
}
start_compositor

start_app() { # arguments for the app
    rm -f "$log"
    VOIDSIDE_LOG=1 "$app" "$@" >"$log" 2>&1 &
    app_pid=$!
    for _ in $(seq 100); do
        grep '^monitors ' "$log" >/dev/null 2>&1 && break
        kill -0 "$app_pid" 2>/dev/null || fail "app exited at start"
        pause 0.1
    done
    grep '^monitors ' "$log" >/dev/null || fail "app did not start within 10 s"
    pause 1
}
quit_app() {
    "$app" --quit
    for _ in $(seq 50); do kill -0 "$app_pid" 2>/dev/null || return 0; pause 0.1; done
    fail "app did not quit"
}

# open <class> <mode> <x>: sets $pid and $win.
open() {
    rm -f "/tmp/$1.out" # or the wait below can see an earlier window's "ready"
    /usr/bin/python3 /e2e/x11-window.py "$@" >"/tmp/$1.out" 2>&1 &
    pid=$!
    for _ in $(seq 50); do grep -q '^ready ' "/tmp/$1.out" && break; pause 0.1; done
    win=$(grep '^ready ' "/tmp/$1.out" | cut -d' ' -f2)
    [ -n "$win" ] || fail "window $1 did not open: $(cat "/tmp/$1.out")"
}
close() { kill "$1"; wait "$1" 2>/dev/null || true; }
activate() { xdotool windowactivate --sync "$(($1))"; }

# Brightness (0 to 255) at the centre of each monitor.
shade() {
    import -window root -crop "1x1+$1+360" -depth 8 gray:- | od -An -tu1 | tr -d ' '
}
near() { [ $(($1 > $2 ? $1 - $2 : $2 - $1)) -le 6 ]; }
expect_shade() { # x expected description
    local got
    got=$(shade "$1")
    near "$got" "$2" || fail "$3: brightness $got, expected $2"
    ok "$3 (brightness $got)"
}
overlays() { xwininfo -root -tree | grep -c '"voidside-overlay"' || true; }
expect_overlays() { # count description
    [ "$(overlays)" = "$1" ] || fail "$2: $(overlays) overlay windows, expected $1"
    ok "$2"
}

xdotool mousemove 640 360
start_app --headless
grep -q '^monitors .*"LEFT".*"RIGHT"' "$log" || fail "monitors LEFT and RIGHT not reported"
ok "two RandR monitors with their names"

open backdrop fullscreen 1280; backdrop=$pid
pause 1
open game fullscreen 0; game=$pid gamewin=$win
pause 1.5
grep -q 'focus app="game" monitor=LEFT fullscreen=true' "$log" || fail "game not detected"
ok "_NET_WM_STATE_FULLSCREEN detected, app id from WM_CLASS"
expect_shade 1920 76 "other monitor dimmed to 70%"
expect_shade 640 255 "game monitor untouched"
expect_overlays 1 "one overlay window"
import -window root /shots/dimmed.png

# Click before the hover delay (150 ms) clears the overlay: it must reach the window below.
xdotool mousemove 1920 360 click 1
pause 0.1
grep -q '^click' /tmp/backdrop.out || fail "click did not pass through the overlay"
ok "overlay is click-through"
pause 2.8 # LEFT counts as hover-cleared from before the game opened: 2 s re-dim delay
expect_shade 640 76 "focus moved to the other fullscreen window: dims swap"
xdotool mousemove 640 360
activate "$gamewin"
pause 2.8
expect_shade 1920 76 "back on the game"
expect_shade 640 255 "game monitor clear again"

xdotool mousemove 1920 360
pause 1
expect_shade 1920 255 "hover clears the monitor"
expect_overlays 0 "a cleared monitor has no overlay window"
xdotool mousemove 640 360
pause 1
expect_shade 1920 255 "stays clear during the re-dim delay"
pause 2
expect_shade 1920 76 "dims again after the pointer leaves"

"$app" --toggle
pause 1
expect_shade 1920 255 "pause clears"
"$app" --toggle
pause 1
expect_shade 1920 76 "resume dims"

wmctrl -i -r "$gamewin" -b remove,fullscreen
pause 1.5
expect_shade 1920 255 "leaving fullscreen in place clears"
wmctrl -i -r "$gamewin" -b add,fullscreen
pause 1.5
expect_shade 1920 76 "entering fullscreen again dims"

open editor normal 0; editor=$pid editorwin=$win
pause 1.5
expect_shade 1920 255 "focusing another window (alt-tab) clears"
activate "$gamewin"
pause 1.5
expect_shade 1920 76 "returning to the game dims"
close "$editor"

lines=$(grep -c '^monitors ' "$log")
xrandr --setmonitor MIRROR 1280/339x720/191+1280+0 none
pause 1
[ "$(grep -c '^monitors ' "$log")" = "$lines" ] || fail "a mirrored monitor was reported separately"
expect_overlays 1 "a mirrored monitor is not dimmed twice"
xrandr --delmonitor MIRROR
pause 1

xrandr --delmonitor RIGHT
pause 1.5
grep '^monitors ' "$log" | tail -1 | grep -qv RIGHT || fail "unplug not reported"
expect_overlays 0 "unplugged monitor loses its overlay"
xrandr --setmonitor RIGHT 1280/339x720/191+1280+0 none
pause 1.5
grep '^monitors ' "$log" | tail -1 | grep -q RIGHT || fail "replug not reported"
# openbox moved the backdrop onto the remaining monitor; put a new one on RIGHT.
close "$backdrop"
open backdrop fullscreen 1280; backdrop=$pid
pause 0.5
activate "$gamewin"
pause 1.5
expect_shade 1920 76 "replugged monitor is dimmed again"

kill "$picom_pid"; wait "$picom_pid" 2>/dev/null || true
pause 1.5
expect_overlays 0 "compositor gone: overlay removed rather than left solid black"
expect_shade 1920 255 "monitor not black without a compositor"
grep -q 'No compositing manager' "$log" || fail "no problem reported"
ok "missing compositor reported as a problem"
start_compositor
pause 1.5
expect_shade 1920 76 "compositor back: dimmed again"

close "$game"
pause 1.5
# The backdrop takes focus and is itself fullscreen, so close it too.
close "$backdrop"
pause 1.5
expect_shade 1920 0 "nothing on the screen" # root window is black
expect_overlays 0 "closing the games removes every overlay"

open backdrop fullscreen 1280; backdrop=$pid
pause 0.5
open editor maximized 0; editor=$pid
pause 1.5
expect_shade 1920 255 "maximized window does not dim"
close "$editor"
open panel dock 0; dock=$pid
pause 0.5
activate "$win" || fail "could not focus the dock"
pause 1.5
grep 'focus app="panel" monitor=LEFT fullscreen=false' "$log" >/dev/null || fail "dock never focused"
expect_shade 1920 255 "a dock covering the monitor does not dim"
close "$dock"
open borderless borderless 0; game=$pid
pause 2
grep -q 'focus app="borderless" monitor=LEFT fullscreen=true' "$log" || fail "borderless not detected"
expect_shade 1920 76 "borderless window covering the monitor dims"

# Idle cost, with a fullscreen app up (the pointer is polled) and without one.
ticks() { awk '{print $14 + $15}' "/proc/$app_pid/stat"; }
before=$(ticks); pause 5; busy=$(($(ticks) - before))
close "$game"
close "$backdrop"
pause 1.5
before=$(ticks); pause 5; idle=$(($(ticks) - before))
echo "cpu ticks (10 ms) in 5 s: playing $busy, idle $idle"
[ "$idle" -le 1 ] || fail "not idle"
ok "no CPU while idle"

open game fullscreen 0; game=$pid
gamewin=$win
open backdrop fullscreen 1280; backdrop=$pid
activate "$gamewin"
pause 2
expect_shade 1920 76 "dimmed before quitting"
quit_app
expect_shade 1920 255 "quit removes the overlay"
close "$game"
close "$backdrop"

# Backlight mode, with a fake ddcutil that keeps brightness in a file.
echo 80 >/tmp/brightness
cat >/tmp/ddcutil <<'FAKE'
#!/usr/bin/env bash
case "$*" in
detect*) printf 'Display 1\n   I2C bus:  /dev/i2c-9\n   DRM connector:  card0-RIGHT\n' ;;
*getvcp*) echo "VCP 10 C $(cat /tmp/brightness) 100" ;;
*setvcp*) echo "${@: -1}" >/tmp/brightness ;;
esac
FAKE
chmod +x /tmp/ddcutil
export VOIDSIDE_DDCUTIL=/tmp/ddcutil
printf '[monitors.RIGHT]\nmethod = "backlight"\n' >"$XDG_CONFIG_HOME/voidside/config.toml"
brightness() { # expected description
    for _ in $(seq 50); do [ "$(cat /tmp/brightness)" = "$1" ] && break; pause 0.1; done
    [ "$(cat /tmp/brightness)" = "$1" ] || fail "$2: brightness $(cat /tmp/brightness), expected $1"
    ok "$2"
}
start_app --headless
open backdrop fullscreen 1280; backdrop=$pid
pause 0.5
open game fullscreen 0; game=$pid
pause 2
brightness 24 "backlight mode lowers brightness to 30% of the original"
expect_shade 1920 255 "backlight mode draws no overlay"
kill -9 "$app_pid"
pause 0.5
brightness 24 "crash leaves it dimmed"
close "$game"
close "$backdrop"
pause 0.5
start_app --headless
pause 1
brightness 80 "next start restores the original"
quit_app
export VOIDSIDE_DDCUTIL=/bin/false
rm "$XDG_CONFIG_HOME/voidside/config.toml"

# Tray, settings window and global hotkey, with a tray host (xfce4-panel).
dbus-update-activation-environment HOME XDG_CONFIG_HOME XDG_CACHE_HOME XDG_DATA_HOME DISPLAY # for xfconfd
mkdir -p "$XDG_CONFIG_HOME/xfce4/xfconf/xfce-perchannel-xml"
cat >"$XDG_CONFIG_HOME/xfce4/xfconf/xfce-perchannel-xml/xfce4-panel.xml" <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<channel name="xfce4-panel" version="1.0">
  <property name="configver" type="int" value="2"/>
  <property name="panels" type="array">
    <value type="int" value="1"/>
    <property name="panel-1" type="empty">
      <property name="position" type="string" value="p=8;x=640;y=704"/>
      <property name="length" type="double" value="100"/>
      <property name="size" type="uint" value="32"/>
      <property name="plugin-ids" type="array"><value type="int" value="1"/></property>
    </property>
  </property>
  <property name="plugins" type="empty">
    <property name="plugin-1" type="string" value="systray">
      <property name="square-icons" type="bool" value="true"/>
    </property>
  </property>
</channel>
XML
xfce4-panel >/tmp/panel.log 2>&1 &
has_watcher() {
    dbus-send --session --print-reply --dest=org.freedesktop.DBus / \
        org.freedesktop.DBus.NameHasOwner string:org.kde.StatusNotifierWatcher | grep 'boolean true' >/dev/null
}
for _ in $(seq 100); do has_watcher && break; pause 0.1; done
has_watcher || fail "no tray host: $(cat /tmp/panel.log)"
pause 1

xdotool mousemove 640 360
start_app
pause 2
dbus-send --session --print-reply --dest=org.kde.StatusNotifierWatcher /StatusNotifierWatcher \
    org.freedesktop.DBus.Properties.Get string:org.kde.StatusNotifierWatcher \
    string:RegisteredStatusNotifierItems | tee /tmp/items | grep -q 'string ":\|StatusNotifierItem' ||
    fail "tray icon not registered: $(cat /tmp/items)"
ok "tray icon registered with the tray host"
settings=$(xdotool search --name '^Voidside$' | head -1 || true)
[ -n "$settings" ] || fail "settings window did not open on first run"
ok "settings window opened on first run"
pause 1
import -window root /shots/settings-and-tray.png
import -window root -crop 1280x34+0+686 /shots/tray.png
wmctrl -c Voidside # ask it to close, as a title bar button does
pause 1
"$app" # a second launch opens Settings in the running instance
pause 2
xwininfo -root -tree | grep '"Voidside":' >/dev/null || fail "second launch did not open settings"
ok "second launch reopens settings"
wmctrl -c Voidside
pause 1

open backdrop fullscreen 1280; backdrop=$pid
pause 0.5
open game fullscreen 0; game=$pid
pause 2
expect_shade 1920 76 "dims with the tray app running"
xdotool key ctrl+alt+d
pause 1
expect_shade 1920 255 "Ctrl+Alt+D pauses"
import -window root /shots/paused.png
xdotool key ctrl+alt+d
pause 1
expect_shade 1920 76 "Ctrl+Alt+D resumes"
quit_app
expect_shade 1920 255 "quit from the tray app removes the overlay"
close "$game"
close "$backdrop"

echo "PASS: $passed checks"
