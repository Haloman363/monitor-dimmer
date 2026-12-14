#!/usr/bin/env bash
# Screenshots of the settings window in the headless KWin: tests/e2e/kde.sh ui-inner.sh
set -euo pipefail
kit=$ROOT/target/debug/examples/testkit
app=${APP:-$ROOT/target/debug/voidside}
out=$ROOT/target/ui-shots
mkdir -p "$out"
pause() { read -r -t "$1" <> <(:) || true; }
kwin_wayland --virtual --output-count 2 --width 1280 --height 720 \
    --no-lockscreen --no-global-shortcuts --socket vs-test >"$WORK/kwin.log" 2>&1 &
kwin=$!
trap 'kill $kwin 2>/dev/null || true' EXIT
for _ in $(seq 100); do [ -S "$XDG_RUNTIME_DIR/vs-test" ] && break; pause 0.1; done
export WAYLAND_DISPLAY=vs-test
pause 1.5
VOIDSIDE_LOG=1 "$app" >"$out/app.log" 2>&1 &
pause 3
shot() { spectacle -b -n -f -o "$out/$1.png" >/dev/null 2>&1; }
shot monitors
# Optional clicks, as "x,y,name" arguments in UI_CLICKS.
for step in ${UI_CLICKS:-}; do
    IFS=, read -r x y name <<<"$step"
    "$kit" pointer "$x" "$y" click
    pause 1
    shot "$name"
done
cp "$XDG_CONFIG_HOME/voidside/config.toml" "$out/config.toml"
# Closing drops the window; a second launch must bring up a new one.
"$kit" pointer 946 80 click
pause 1
shot closed
"$app"
pause 1.5
shot reopened
"$app" --quit
pause 1
