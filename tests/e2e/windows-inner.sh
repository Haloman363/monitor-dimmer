#!/usr/bin/env bash
# Runs inside the container built by windows.sh.
set -euo pipefail
export CARGO_TARGET_DIR=/target
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine
export WINEDEBUG=-all WINEPREFIX=/tmp/prefix
target=x86_64-pc-windows-gnu
out=/src/target/windows

cargo build --target $target --release
cargo build --target $target --example windows_testkit
cargo clippy --target $target --all-targets -- -D warnings
cp /target/$target/release/voidside.exe "$out/"
wine wineboot -i >"$out/wineboot.log" 2>&1
cargo test --target $target

# Smoke test: two headless sway outputs, with Wine on Xwayland.
# The Wine server started above has no display; a new one must pick up Xwayland.
wineserver -k || true
wineserver -w
export XDG_RUNTIME_DIR=/tmp/runtime
mkdir -p -m 700 $XDG_RUNTIME_DIR
printf '%s\n' 'output HEADLESS-1 resolution 1280x720 position 0 0' \
    'output HEADLESS-2 resolution 1280x720 position 1280 0' \
    'default_border none' 'for_window [class=".*"] floating enable' >/tmp/sway.conf
WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=2 WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman \
    sway --unsupported-gpu -c /tmp/sway.conf >"$out/sway.log" 2>&1 &
for _ in $(seq 100); do
    [ -S /tmp/.X11-unix/X0 ] && break
    sleep 0.1
done
export DISPLAY=:0 WAYLAND_DISPLAY=wayland-1 SWAYSOCK
SWAYSOCK=$(ls $XDG_RUNTIME_DIR/sway-ipc.*.sock)
sleep 1

kit() { wine /target/$target/debug/examples/windows_testkit.exe "$@" 2>/dev/null | tr -d '\r'; }
app=${APP:-/target/$target/release/voidside.exe}
shot() { grim "$out/$1.png"; }
check() { # <label> <expected overlay count>
    local state
    state=$(kit state)
    echo "--- $1"
    echo "$state"
    grep -qx "overlays $2" <<<"$state" || { echo "FAIL: expected $2 overlays"; tail -30 "$out/app.log"; exit 1; }
}

# Sway focuses every new window, even a no-activate one. Unmanaged windows cannot be focused by it.
wine reg add 'HKCU\Software\Wine\X11 Driver' /v Managed /t REG_SZ /d N /f >/dev/null

# Slint asks Windows for Arial and Segoe UI; without them the settings window has no text.
mkdir -p "$WINEPREFIX/drive_c/windows/fonts"
for font in LiberationSans-Regular LiberationSans-Bold; do
    cp /usr/share/fonts/liberation-sans*/$font.ttf "$WINEPREFIX/drive_c/windows/fonts/"
done
for name in Arial 'Segoe UI'; do
    wine reg add 'HKCU\Software\Wine\Fonts\Replacements' /v "$name" /d 'Liberation Sans' /f >/dev/null
done

kit pointer 100 100
VOIDSIDE_LOG=1 wine "$app" >"$out/app.log" 2>&1 &
sleep 8
shot settings
check idle 0
# Something to see under the overlay.
kit window 1 normal 60 &
sleep 2
shot bright
kit window 0 fullscreen 40 &
game=$!
sleep 5
check "fullscreen on monitor 0" 1
shot dimmed
kit pointer 1900 300
sleep 2
check "pointer resting on the dimmed monitor" 0
kit pointer 100 100
sleep 4
check "pointer back" 1
timeout 20 wine "$app" --toggle
sleep 2
check paused 0
timeout 20 wine "$app" --toggle
sleep 2
check resumed 1
wait $game
sleep 2
check "game closed" 0
kit window 0 normal 6 &
sleep 4
check "normal window" 0
sleep 3
timeout 20 wine "$app" # a second launch: must return at once
timeout 20 wine "$app" --quit
sleep 3
if wine tasklist 2>/dev/null | grep -qi voidside.exe; then
    echo "FAIL: still running after --quit"
    exit 1
fi
echo "--- app log"
cat "$out/app.log"
echo PASS
wineserver -k || true
