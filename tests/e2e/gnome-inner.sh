#!/usr/bin/env bash
# Runs inside the container's session bus, started by gnome-session.sh.
set -euo pipefail
kit=/target/debug/examples/testkit
app=/target/debug/voidside
log=$WORK/app.log
left=Meta-0 right=Meta-1
pids=()
cleanup() { for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT

pause() { read -r -t "$1" <> <(:) || true; }
fail() {
    echo "FAIL: $1"
    echo "--- app log"; cat "$log"
    echo "--- shell log"; grep -i -B2 -A8 'voidside\|JS ERROR' "$WORK/shell.log" | tail -40
    exit 1
}
passed=0
ok() { passed=$((passed + 1)); echo "ok: $1"; }

# Run JavaScript inside GNOME Shell and print the reply.
shell() {
    gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.gnome.Shell.Eval "$1"
}
pointer() {
    shell "const C = imports.gi.Clutter;
        global.vsPointer ??= global.stage.context.get_backend().get_default_seat()
            .create_virtual_device(C.InputDeviceType.POINTER_DEVICE);
        global.vsPointer.notify_absolute_motion(imports.gi.GLib.get_monotonic_time(), $1, $2)" >/dev/null
}
click() {
    pointer "$1" "$2"
    pause 0.3
    shell "const C = imports.gi.Clutter, now = () => imports.gi.GLib.get_monotonic_time();
        global.vsPointer.notify_button(now(), C.BUTTON_PRIMARY, C.ButtonState.PRESSED);
        global.vsPointer.notify_button(now(), C.BUTTON_PRIMARY, C.ButtonState.RELEASED)" >/dev/null
}
ours() { echo "Main.extensionManager.lookup('voidside@voidside.dev').stateObj.$1"; }

# Brightness (0 to 255) at the centre of each monitor.
shade() {
    rm -f "$WORK/shot.png"
    gdbus call --session -d org.gnome.Shell.Screenshot -o /org/gnome/Shell/Screenshot \
        -m org.gnome.Shell.Screenshot.Screenshot false false "$WORK/shot.png" >/dev/null
    magick "$WORK/shot.png" -format '%[fx:int(255*p{'"$1"',360}.r)]' info:
}
near() { [ $(($1 > $2 ? $1 - $2 : $2 - $1)) -le 6 ]; }
expect_shade() { # x expected description
    local got
    got=$(shade "$1")
    near "$got" "$2" || fail "$3: brightness $got, expected $2"
    ok "$3 (brightness $got)"
}
window() { # app-id output mode: sets $window
    "$kit" window "$1" "$2" "$3" 120 >>"$WORK/kit.log" 2>&1 &
    window=$!
    pids+=($window)
}
start_app() {
    VOIDSIDE_LOG=1 VOIDSIDE_DDCUTIL="${1:-/bin/false}" "$app" --headless >"$log" 2>&1 &
    app_pid=$!
    pids+=($app_pid)
    pause 1.5
}

# The app first, with no GNOME Shell at all: it installs the extension and says what is wrong.
export WAYLAND_DISPLAY=vs-test
start_app
pause 5
installed=$XDG_DATA_HOME/gnome-shell/extensions/voidside@voidside.dev
[ "$(cat "$installed/extension.js")" = "$(cat /src/gnome-extension/voidside@voidside.dev/extension.js)" ] || fail "extension not installed"
ok "extension installed into the user data dir"
grep -q 'has not loaded' "$log" || fail "missing extension not reported"
ok "missing extension reported"

env -u WAYLAND_DISPLAY gnome-shell --headless --wayland --no-x11 --force-animations \
    --virtual-monitor 1280x720 --virtual-monitor 1280x720 --wayland-display vs-test >"$WORK/shell.log" 2>&1 &
pids+=($!)
for _ in $(seq 100); do shell 1 2>/dev/null | grep -q true && break; pause 0.2; done
# A new session opens in the overview, and hiding it does nothing until startup has finished.
until_false() { for _ in $(seq 100); do shell "$1" | grep -q false && return; pause 0.2; done; fail "stuck: $1"; }
until_false 'Main.layoutManager._startingUp'
shell 'Main.overview.hide()' >/dev/null
until_false 'Main.overview.visible'
pause 1
grep -q "^monitors .*$left.*$right" "$log" || fail "no monitors reported"
ok "extension starting after the app reports two monitors: $left $right"

pointer 640 360
window backdrop "$right" fullscreen; backdrop=$window
pause 1.5
window game "$left" fullscreen; game=$window
pause 2
grep -q "focus app=\"game\" monitor=$left fullscreen=true" "$log" || fail "game not detected"
ok "fullscreen game detected"
expect_shade 1920 76 "other monitor dimmed to 70%"
expect_shade 640 255 "game monitor untouched"
shell "$(ours _unredirectInhibited)" | grep -q true || fail "scanout not blocked under the overlay"
ok "direct scanout blocked while a fullscreen window is dimmed"

pointer 1920 360
pause 1
expect_shade 1920 255 "hover clears the monitor"
pointer 640 360
pause 0.7
expect_shade 1920 255 "stays clear during the re-dim delay"
pause 2
expect_shade 1920 76 "dims again after the pointer leaves"

"$app" --toggle
pause 1
expect_shade 1920 255 "pause clears"
"$app" --toggle
pause 1
expect_shade 1920 76 "resume dims"

# Rearranged monitors: the overlay follows its connector. The game moves with its own.
arrange() { # x of the left connector, x of the right one
    local serial
    serial=$(gdbus call --session -d org.gnome.Mutter.DisplayConfig -o /org/gnome/Mutter/DisplayConfig \
        -m org.gnome.Mutter.DisplayConfig.GetCurrentState | sed 's/^(uint32 \([0-9]*\),.*/\1/')
    gdbus call --session -d org.gnome.Mutter.DisplayConfig -o /org/gnome/Mutter/DisplayConfig \
        -m org.gnome.Mutter.DisplayConfig.ApplyMonitorsConfig "$serial" 1 \
        "[($1, 0, 1.0, uint32 0, true, [('$left', '1280x720@60.000', @a{sv} {})]),
          ($2, 0, 1.0, uint32 0, false, [('$right', '1280x720@60.000', @a{sv} {})])]" '@a{sv} {}' >/dev/null
    pause 2
}
overlay_x() { shell "$(ours "_overlays.get('$right')?.x")"; }
arrange 1280 0
pointer 1920 360
pause 3
overlay_x | grep -q "'0'" || fail "overlay did not follow its monitor: $(overlay_x)"
ok "overlay follows its monitor when they are rearranged"
arrange 0 1280
pointer 640 360
pause 3
overlay_x | grep -q "'1280'" || fail "overlay did not follow its monitor back: $(overlay_x)"
ok "and back again"
# Mutter may have left the windows elsewhere: place them again.
kill "$backdrop"
window backdrop "$right" fullscreen; backdrop=$window
pause 1.5
click 640 360
pause 3
expect_shade 1920 76 "dims as before afterwards"

# The screen lock disables extensions; so does the user.
gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.gnome.Shell.Extensions.DisableExtension voidside@voidside.dev >/dev/null
pause 1
expect_shade 1920 255 "disabling the extension removes the overlay"
gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.gnome.Shell.Extensions.EnableExtension voidside@voidside.dev >/dev/null
pause 1.5
expect_shade 1920 76 "re-enabled extension gets the level again"

click 1920 360
pause 1
grep "^focus " "$log" | tail -1 | grep -q 'app="backdrop"' || fail "click did not pass through the overlay"
ok "clicks pass through the overlay"
# The backdrop is fullscreen too, so the dimmer now treats its monitor as the game's.
click 640 360
pause 3
expect_shade 1920 76 "back in the game dims again"

window editor "$left" maximized; editor=$window
pause 1.5
expect_shade 1920 255 "focusing another window clears"
kill "$editor"
pause 1.5
expect_shade 1920 76 "returning to the game dims again"

kill "$game"
pause 1.5
expect_shade 1920 255 "closing the game clears"
# The backdrop is fullscreen as well; without it nothing is, and the extension must go quiet.
kill "$backdrop"
pause 1.5
shell "$(ours _tickId)" | grep -q "'0'" || fail "still polling while idle"
ok "no polling while idle"
window backdrop "$right" fullscreen; backdrop=$window
pause 1.5

window editor "$left" maximized; editor=$window
pause 1.5
grep "^focus " "$log" | tail -1 | grep -q 'app="editor".*fullscreen=false' || fail "editor not focused"
expect_shade 1920 255 "maximized window does not dim"
kill "$editor"
pause 1

# No panel on the second monitor, so a maximized window covers all of it.
window left-backdrop "$left" fullscreen; left_backdrop=$window
pause 1.5
pointer 1920 360
window editor "$right" maximized; editor=$window
pause 1.5
grep "^focus " "$log" | tail -1 | grep -q "app=\"editor\" monitor=$right fullscreen=false" || fail "maximized on second monitor"
expect_shade 640 255 "maximized window on the second monitor does not dim"
kill "$editor" "$left_backdrop"
pause 1

# A borderless game: an ordinary window that covers its monitor.
window borderless "$right" normal; borderless=$window
pause 1.5
shell "global.display.focus_window.move_resize_frame(false, 1280, 0, 1280, 720)" >/dev/null
pause 1.5
grep "^focus " "$log" | tail -1 | grep -q "app=\"borderless\" monitor=$right fullscreen=true" || fail "borderless window not detected"
ok "borderless window detected"
kill "$borderless"
pause 1.5

pointer 640 360
window game "$left" fullscreen; second=$window
pause 3 # past the re-dim delay: the pointer has only just left the right monitor
expect_shade 1920 76 "a second game dims again"
"$app" --quit
pause 1.5
kill -0 "$app_pid" 2>/dev/null && fail "app did not quit"
expect_shade 1920 255 "quit removes the overlay"

start_app
pause 1
# Make sure the game has focus, whatever was focused last.
click 640 360
pause 1
expect_shade 1920 76 "extension starting before the app dims"
kill -9 "$app_pid"
pause 1
expect_shade 1920 255 "a crash removes the overlay"

# A slow fade, to see that it is eased and not a jump.
mkdir -p "$XDG_CONFIG_HOME/voidside"
echo 'fade_in_ms = 6000' >"$XDG_CONFIG_HOME/voidside/config.toml"
start_app
pause 1.5
middle=$(shade 1920)
[ "$middle" -gt 90 ] && [ "$middle" -lt 240 ] || fail "no fade: brightness $middle half way"
ok "fade is gradual (brightness $middle part way)"
pause 5
expect_shade 1920 76 "fade ends at the level"
"$app" --quit
pause 1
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
window backdrop "$right" fullscreen
pause 1
start_app "$WORK/ddcutil"
window game "$left" fullscreen; game=$window
pause 2
brightness 24 "backlight mode lowers brightness to 30% of the original"
expect_shade 1920 255 "backlight mode draws no overlay"
kill -9 "$app_pid"
pause 0.5
brightness 24 "crash leaves it dimmed"
kill "$game" # otherwise the restarted app rightly dims again at once
pause 1
start_app "$WORK/ddcutil"
pause 1
brightness 80 "next start restores the original"
"$app" --quit
pause 1

if grep -E 'JS ERROR.*voidside|voidside@voidside.dev/' "$WORK/shell.log"; then fail "the extension logged errors"; fi
ok "no extension errors in the shell log"
echo "PASS: $passed checks"
