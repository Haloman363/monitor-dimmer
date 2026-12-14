#!/usr/bin/env bash
# Container entry point: the services GNOME Shell needs, then the test in a fresh session bus.
set -euo pipefail
export WORK=/tmp/work
export HOME=$WORK/home XDG_RUNTIME_DIR=$WORK/runtime XDG_CONFIG_HOME=$WORK/config \
    XDG_STATE_HOME=$WORK/state XDG_DATA_HOME=$WORK/data XDG_CACHE_HOME=$WORK/cache \
    XDG_CURRENT_DESKTOP=GNOME GSETTINGS_BACKEND=keyfile \
    DBUS_SYSTEM_BUS_ADDRESS=unix:path=/run/dbus/system_bus_socket
mkdir -p "$HOME" "$XDG_CONFIG_HOME/glib-2.0/settings" "$XDG_DATA_HOME/gnome-shell/extensions" /run/dbus
mkdir -m 700 "$XDG_RUNTIME_DIR"
cp -r /src/tests/e2e/gnome-helper "$XDG_DATA_HOME/gnome-shell/extensions/voidside-test@voidside.dev"
cat >"$XDG_CONFIG_HOME/glib-2.0/settings/keyfile" <<KEYS
[org/gnome/shell]
enabled-extensions=['voidside-test@voidside.dev', 'voidside@voidside.dev']
welcome-dialog-last-shown-version='999'
[org/gnome/desktop/interface]
enable-hot-corners=false
KEYS
dbus-daemon --system --fork
python3 -m dbusmock --system --template logind >"$WORK/logind.log" 2>&1 &
gdbus wait --system --timeout 10 org.freedesktop.login1
dbus-run-session -- bash /src/tests/e2e/gnome-inner.sh 2>"$WORK/noise.log" || { tail -20 "$WORK/noise.log"; exit 1; }
