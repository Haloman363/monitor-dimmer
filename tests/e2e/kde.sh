#!/usr/bin/env bash
# End-to-end test against a private, headless KWin. Does not touch the running desktop.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build -q
cargo build -q --example testkit
work=$(mktemp -d)
# The document portal can leave a mount behind, which rm cannot remove.
trap 'rm -rf "$work" 2>/dev/null || true' EXIT
mkdir -m 700 "$work/runtime" "$work/home"
export ROOT=$PWD WORK=$work
env -u WAYLAND_DISPLAY -u DISPLAY -u SWAYSOCK -u HYPRLAND_INSTANCE_SIGNATURE -u DBUS_SESSION_BUS_ADDRESS \
    HOME="$work/home" XDG_RUNTIME_DIR="$work/runtime" XDG_CONFIG_HOME="$work/config" \
    XDG_STATE_HOME="$work/state" XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache" \
    XDG_CURRENT_DESKTOP=KDE VOIDSIDE_DDCUTIL=/bin/false \
    KWIN_SCREENSHOT_NO_PERMISSION_CHECKS=1 KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 \
    dbus-run-session -- bash "tests/e2e/${1:-kde-inner.sh}" 2>"$work/noise.log" || { tail -20 "$work/noise.log"; exit 1; }
