#!/usr/bin/env bash
# Runs inside the private D-Bus session made by kde.sh.
set -euo pipefail
kit=$ROOT/target/debug/examples/testkit
app=${APP:-$ROOT/target/debug/voidside}
log=$WORK/app.log
pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT

pause() { read -r -t "$1" <> <(:) || true; }
fail() { echo "FAIL: $1"; echo "--- app log"; cat "$log"; exit 1; }
passed=0
ok() { passed=$((passed + 1)); echo "ok: $1"; }

kwin_wayland --virtual --output-count 2 --width 1280 --height 720 --scale "${KWIN_SCALE:-1}" \
    --no-lockscreen --no-global-shortcuts --socket vs-test >"$WORK/kwin.log" 2>&1 &
pids+=($!)
for _ in $(seq 100); do [ -S "$XDG_RUNTIME_DIR/vs-test" ] && break; pause 0.1; done
export WAYLAND_DISPLAY=vs-test
pause 1.5

VOIDSIDE_LOG=1 "$app" --headless >"$log" 2>&1 &
pids+=($!); app_pid=$!
pause 1.5
grep -q '^monitors ' "$log" || fail "no monitors reported"
left=$(grep '^monitors ' "$log" | tail -1 | grep -o 'name: "[^"]*"' | sed -n 1p | cut -d'"' -f2)
right=$(grep '^monitors ' "$log" | tail -1 | grep -o 'name: "[^"]*"' | sed -n 2p | cut -d'"' -f2)
[ -n "$right" ] || fail "expected two monitors"
ok "two monitors: $left $right"

# Brightness (0 to 255) at the centre of each monitor.
shade() {
    spectacle -b -n -f -o "$WORK/shot.png" >/dev/null 2>&1 || fail "screenshot failed"
    magick "$WORK/shot.png" -format '%[fx:int(255*p{'"$1"',360}.r)]' info:
}
near() { [ $(($1 > $2 ? $1 - $2 : $2 - $1)) -le 6 ]; }
expect_shade() { # x expected description
    local got
    got=$(shade "$1")
    near "$got" "$2" || fail "$3: brightness $got, expected $2"
    ok "$3 (brightness $got)"
}

"$kit" pointer 640 360
"$kit" window backdrop "$right" fullscreen 120 >/dev/null 2>&1 &
pids+=($!)
pause 1.5
"$kit" window game "$left" fullscreen 120 >/dev/null 2>&1 &
pids+=($!); game=$!
pause 2
grep -q "focus app=\"game\" monitor=$left fullscreen=true" "$log" || fail "game not detected"
ok "fullscreen game detected"
expect_shade 1920 76 "other monitor dimmed to 70%"
expect_shade 640 255 "game monitor untouched"

"$kit" pointer 1920 360
pause 1
expect_shade 1920 255 "hover clears the monitor"
"$kit" pointer 640 360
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

kill "$game"
pause 1.5
expect_shade 1920 255 "closing the game clears"

"$kit" window editor "$left" maximized 3 >/dev/null 2>&1 &
pause 1.5
expect_shade 1920 255 "maximized window does not dim"
pause 3

"$kit" window game "$left" fullscreen 60 >/dev/null 2>&1 &
second=$!
pids+=($second)
pause 2
expect_shade 1920 76 "a second game dims again"
"$app" --quit
pause 1.5
kill -0 "$app_pid" 2>/dev/null && fail "app did not quit"
expect_shade 1920 255 "quit removes the overlay"

kill "$second" # or it keeps triggering in the tests below
pause 1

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
brightness() { # expected description
    [ "$(cat "$WORK/brightness")" = "$1" ] || fail "$2: brightness $(cat "$WORK/brightness"), expected $1"
    ok "$2"
}
start_app() {
    VOIDSIDE_LOG=1 VOIDSIDE_DDCUTIL="$WORK/ddcutil" "$app" --headless >"$log" 2>&1 &
    app_pid=$!
    pids+=($app_pid)
    pause 1.5
}
start_app
"$kit" window game "$left" fullscreen 60 >/dev/null 2>&1 &
game=$!
pids+=($game)
pause 2
brightness 24 "backlight mode lowers brightness to 30% of the original"
expect_shade 1920 255 "backlight mode draws no overlay"
kill -9 "$app_pid"
pause 0.5
brightness 24 "crash leaves it dimmed"
kill "$game" # otherwise the restarted app rightly dims again at once
pause 1
start_app
pause 1
brightness 80 "next start restores the original"
"$app" --quit
pause 1

echo "PASS: $passed checks"
