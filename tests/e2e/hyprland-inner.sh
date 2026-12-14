#!/usr/bin/env bash
# Runs inside the container made by hyprland.sh.
set -euo pipefail
ROOT=/src
WORK=/tmp/w
kit=$ROOT/target/debug/examples/testkit
app=$ROOT/target/debug/voidside
log=$WORK/app.log

pause() { read -r -t "$1" <> <(:) || true; }
fail() {
    echo "FAIL: $1"
    echo "--- app log"
    cat "$log" 2>/dev/null || true
    echo "--- hyprland log"
    tail -20 "$WORK/hyprland.log"
    exit 1
}
passed=0
ok() { passed=$((passed + 1)); echo "ok: $1"; }

if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    exec dbus-run-session -- bash "$0"
fi

# Short: Hyprland's socket paths must fit in 108 bytes.
export HOME=$WORK/home XDG_RUNTIME_DIR=/tmp/r XDG_CONFIG_HOME=$WORK/config \
    XDG_STATE_HOME=$WORK/state XDG_DATA_HOME=$WORK/data XDG_CACHE_HOME=$WORK/cache \
    VOIDSIDE_DDCUTIL=/bin/false
mkdir -p "$WORK"
mkdir -m 700 "$HOME" "$XDG_RUNTIME_DIR"

kwin_wayland --virtual --width 1280 --height 720 --no-lockscreen --no-global-shortcuts \
    --socket host >"$WORK/kwin.log" 2>&1 &
for _ in $(seq 100); do [ -S "$XDG_RUNTIME_DIR/host" ] && break; pause 0.1; done

cat >"$WORK/hyprland.lua" <<'CONF'
hl.config({
    general = { gaps_in = 0, gaps_out = 0, border_size = 0 },
    decoration = { rounding = 0, shadow = { enabled = false }, blur = { enabled = false } },
    animations = { enabled = false },
    input = { follow_mouse = 0 },
    misc = { disable_hyprland_logo = true, disable_splash_rendering = true, disable_watchdog_warning = true },
    ecosystem = { no_update_news = true, no_donation_nag = true },
})
hl.monitor({ output = "", mode = "1280x720@60", position = "auto", scale = 1 })
CONF
WAYLAND_DISPLAY=host Hyprland --i-am-really-stupid -c "$WORK/hyprland.lua" >"$WORK/hyprland.log" 2>&1 &
for _ in $(seq 100); do
    HYPRLAND_INSTANCE_SIGNATURE=$(ls "$XDG_RUNTIME_DIR/hypr" 2>/dev/null) &&
        [ -S "$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock" ] && break
    pause 0.1
done
export HYPRLAND_INSTANCE_SIGNATURE XDG_CURRENT_DESKTOP=Hyprland
pause 2
hyprctl output create headless >/dev/null || fail "Hyprland did not start"
export WAYLAND_DISPLAY=wayland-1
pause 1
dispatch() { hyprctl dispatch "$1" >"$WORK/dispatch.log" 2>&1 || fail "dispatch $1: $(cat "$WORK/dispatch.log")"; }
monitor_at() { dispatch "hl.dsp.focus({ monitor = \"$1\" })"; }

# A real (virtual) input device: the headless seat has no pointer otherwise, and `swaymsg cursor
# set` would skip focus_follows_mouse.
mkfifo "$WORK/pointer"
"$kit" virtual-pointer 2560 720 <"$WORK/pointer" &
exec 3>"$WORK/pointer"
pause 0.5
move() { echo "$1 $2" >&3; }
click() { echo click >&3; }
move 640 360

VOIDSIDE_LOG=1 "$app" --headless >"$log" 2>&1 &
app_pid=$!
pause 1.5
grep -q '^monitors ' "$log" || fail "no monitors reported"
left=$(grep -a '^monitors ' "$log" | tail -1 | grep -o 'name: "[^"]*"' | sed -n 1p | cut -d'"' -f2)
right=$(grep -a '^monitors ' "$log" | tail -1 | grep -o 'name: "[^"]*"' | sed -n 2p | cut -d'"' -f2)
[ -n "$right" ] || fail "expected two monitors: $(hyprctl monitors)"
ok "started with two monitors: $left $right"

# Brightness (0 to 255) near the centre of each monitor.
shade() { grim -g "$1,200 1x1" -t ppm - | magick ppm:- -format '%[fx:int(255*p{0,0}.r)]' info:; }
near() { [ $(($1 > $2 ? $1 - $2 : $2 - $1)) -le 6 ]; }
expect_shade() { # x expected description
    local got
    got=$(shade "$1")
    near "$got" "$2" || fail "$3: brightness $got, expected $2"
    ok "$3 (brightness $got)"
}
window() { # app-id output mode seconds
    "$kit" window "$@" >/dev/null 2>&1 &
    win=$!
}

monitor_at "$right"
window backdrop "$right" fullscreen 300
backdrop=$win
pause 1.5
monitor_at "$left"
window game "$left" fullscreen 300
game=$win
pause 2
grep -q "focus app=\"game\" monitor=$left fullscreen=true" "$log" || fail "game not detected"
ok "fullscreen game detected"
expect_shade 1920 76 "other monitor dimmed to 70%"
expect_shade 640 255 "game monitor untouched"

move 1920 360
pause 1
grep -q "pointer monitor=Some(\"$right\")" "$log" || fail "pointer not seen on $right"
expect_shade 1920 255 "hover clears the monitor"
move 640 360
pause 1
grep -q "pointer monitor=Some(\"$left\")" "$log" || fail "pointer not seen back on $left"
expect_shade 1920 255 "stays clear during the re-dim delay"
pause 2
expect_shade 1920 76 "dims again after the pointer leaves"

"$app" --toggle
pause 1
expect_shade 1920 255 "pause clears"
"$app" --toggle
pause 1
expect_shade 1920 76 "resume dims"

# A click on a dimmed monitor must reach the window below. Click the instant the pointer
# arrives, before the 150 ms dwell clears the overlay.
: >"$log"
move 1920 360
click
pause 1
grep -q "focus app=\"backdrop\" monitor=$right" "$log" || fail "click did not pass through"
ok "click passes through the overlay"
expect_shade 1920 255 "clicking away ends the dimming"
move 640 360
pause 0.5 # the pointer report and the focus report travel separately
click
pause 1
expect_shade 1920 76 "clicking back into the game dims again"

kill "$game"
pause 1.5
expect_shade 1920 255 "closing the game clears"

monitor_at "$left"
window editor "$left" maximized 4
pause 1.5
grep -q 'focus app="editor" .*fullscreen=false' "$log" || fail "editor not focused"
expect_shade 1920 255 "tiled window filling the monitor does not dim"
pause 3.5

# Borderless: floating and exactly covering the monitor.
window borderless "$left" normal 9
pause 1
w='window = "class:borderless"'
dispatch "hl.dsp.window.float({ action = \"enable\", $w })"
dispatch "hl.dsp.window.resize({ x = 1000, y = 600, $w })"
pause 1
expect_shade 1920 255 "small floating window does not dim"
dispatch "hl.dsp.window.resize({ x = 1280, y = 720, $w })"
dispatch "hl.dsp.window.move({ x = 0, y = 0, $w })"
pause 2 # resizing emits no event; the floating poll finds it
expect_shade 1920 76 "floating window covering the monitor dims"
pause 6
expect_shade 1920 255 "closing the borderless window clears"

monitor_at "$left"
window game "$left" fullscreen 120
game=$win
pause 2
expect_shade 1920 76 "a new game dims again"

# Unplugging and replugging a monitor.
kill "$backdrop" # it would move to the remaining monitor and cover the game
pause 1
hyprctl output remove "$right" >/dev/null
pause 1
hyprctl output create headless "$right" >/dev/null
pause 2
monitor_at "$right"
window backdrop "$right" fullscreen 90
pause 1.5
dispatch 'hl.dsp.focus({ window = "class:game" })'
pause 3
grep -a '^monitors ' "$log" | tail -1 | grep -q "$right" || fail "replugged monitor missing"
expect_shade 1920 76 "replugged monitor is dimmed again"

"$app" --quit
pause 1.5
kill -0 "$app_pid" 2>/dev/null && fail "app did not quit"
expect_shade 1920 255 "quit removes the overlay"

# Backlight mode, with a fake ddcutil that keeps brightness in a file.
echo 80 >"$WORK/brightness"
cat >"$WORK/ddcutil" <<FAKE
#!/usr/bin/env bash
case "\$*" in
detect*) printf 'Display 1\n   I2C bus:  /dev/i2c-9\n   DRM connector:  card0-$right\n' ;;
*getvcp*) echo "VCP 10 C \$(cat '$WORK/brightness') 100" ;;
*setvcp*) echo "\${@: -1}" >'$WORK/brightness' ;;
esac
FAKE
chmod +x "$WORK/ddcutil"
printf '[monitors.%s]\nmethod = "backlight"\n' "$right" >"$XDG_CONFIG_HOME/voidside/config.toml"
VOIDSIDE_DDCUTIL="$WORK/ddcutil" "$app" --headless >"$log" 2>&1 &
pause 2.5
[ "$(cat "$WORK/brightness")" = 24 ] || fail "backlight mode: $(cat "$WORK/brightness")"
ok "backlight mode lowers brightness"
"$app" --quit
pause 1.5
[ "$(cat "$WORK/brightness")" = 80 ] || fail "quit did not restore brightness"
ok "quit restores brightness"

echo "PASS: $passed checks"
