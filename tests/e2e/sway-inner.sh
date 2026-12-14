#!/usr/bin/env bash
# Runs inside the container made by sway.sh.
set -euo pipefail
ROOT=/src
WORK=$(mktemp -d)
kit=$ROOT/target/debug/examples/testkit
app=$ROOT/target/debug/voidside
log=$WORK/app.log

pause() { read -r -t "$1" <> <(:) || true; }
fail() {
    echo "FAIL: $1"
    echo "--- app log"
    cat "$log" 2>/dev/null || true
    echo "--- sway log"
    tail -20 "$WORK/sway.log"
    exit 1
}
passed=0
ok() { passed=$((passed + 1)); echo "ok: $1"; }

if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
    exec dbus-run-session -- bash "$0"
fi

export HOME=$WORK/home XDG_RUNTIME_DIR=$WORK/runtime XDG_CONFIG_HOME=$WORK/config \
    XDG_STATE_HOME=$WORK/state XDG_DATA_HOME=$WORK/data XDG_CACHE_HOME=$WORK/cache \
    XDG_CURRENT_DESKTOP=sway VOIDSIDE_DDCUTIL=/bin/false
mkdir -m 700 "$HOME" "$XDG_RUNTIME_DIR"

cat >"$WORK/sway.conf" <<'CONF'
focus_follows_mouse no
output HEADLESS-1 mode 1280x720 position 0 0
output HEADLESS-2 mode 1280x720 position 1280 0
CONF
env WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman WLR_HEADLESS_OUTPUTS=2 \
    sway -c "$WORK/sway.conf" >"$WORK/sway.log" 2>&1 &
for _ in $(seq 100); do
    SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock 2>/dev/null) && break
    pause 0.1
done
export SWAYSOCK WAYLAND_DISPLAY=wayland-1
pause 1
swaymsg -t get_version >/dev/null || fail "sway did not start"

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
grep -q 'Hover to clear is unavailable' "$log" && fail "no cursor sessions on this Sway"
left=HEADLESS-1
right=HEADLESS-2
ok "started with two monitors"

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

window backdrop "$right" fullscreen 300
backdrop=$win
pause 1.5
swaymsg -q focus output "$left"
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

window editor "$left" maximized 3
pause 1.5
expect_shade 1920 255 "tiled window does not dim"
pause 2.5

# Borderless: floating, undecorated, exactly covering the output.
window borderless "$left" normal 8
pause 1
swaymsg -q '[app_id="borderless"]' floating enable, border normal, resize set 1280 720, move position 0 0
pause 1
expect_shade 1920 255 "floating window with a title bar does not dim"
swaymsg -q '[app_id="borderless"]' border none, resize set 1280 720, move absolute position 0 0
pause 2 # border changes emit no event; the floating poll finds them
expect_shade 1920 76 "borderless window covering the output dims"
pause 5
expect_shade 1920 255 "closing the borderless window clears"

# XWayland reports a class instead of an app id.
DISPLAY=:0 xterm -class x11game -e sleep 20 >"$WORK/xterm.log" 2>&1 &
x11=$!
pause 2
swaymsg -q '[class="x11game"]' fullscreen enable
pause 1.5
grep -q 'focus app="x11game" .*fullscreen=true' "$log" || fail "XWayland game not detected"
ok "XWayland class detected"
kill "$x11"
pause 1

# Sway's default focus_follows_mouse: hovering moves focus, here to the fullscreen window on the
# other monitor, which then counts as the game. Nothing may stay stuck either way.
swaymsg -q focus_follows_mouse yes
swaymsg -q focus output "$left"
move 640 360
window game "$left" fullscreen 60
game=$win
pause 3
expect_shade 1920 76 "dims with focus_follows_mouse"
move 1920 360
pause 1.5
expect_shade 1920 255 "hover clears with focus_follows_mouse"
expect_shade 640 76 "the hovered fullscreen window becomes the trigger"
move 640 360
pause 3.5
expect_shade 640 255 "returning clears the game monitor"
expect_shade 1920 76 "returning dims the other monitor again"

# Unplugging and replugging a monitor.
swaymsg -q focus_follows_mouse no
kill "$backdrop" # it would move to the remaining monitor and cover the game
pause 1
swaymsg -q output "$right" disable
pause 1
swaymsg -q output "$right" enable
pause 1
window backdrop "$right" fullscreen 60
pause 1
swaymsg -q '[app_id="game"]' focus
pause 3
expect_shade 1920 76 "replugged monitor is dimmed again"
move 1920 360
pause 1
grep -q "pointer monitor=Some(\"$right\")" "$log" || fail "no pointer on the replugged monitor"
ok "pointer followed on the replugged monitor"
move 640 360
swaymsg -q '[app_id="game"]' focus
pause 3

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
