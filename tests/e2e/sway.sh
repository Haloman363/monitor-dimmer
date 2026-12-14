#!/usr/bin/env bash
# End-to-end test against a headless Sway in a container. Does not touch the running desktop.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build -q
cargo build -q --example testkit
podman build -q -t voidside-e2e-sway - >/dev/null <<'IMAGE'
FROM registry.fedoraproject.org/fedora:45
RUN dnf -y -q install sway grim ImageMagick dbus-daemon procps-ng mesa-dri-drivers xorg-x11-server-Xwayland xterm
# Sway carries a file capability that a rootless container cannot grant; a plain copy drops it.
RUN cp --remove-destination "$(readlink -f /usr/bin/sway)" /tmp/sway && mv -f /tmp/sway /usr/bin/sway
IMAGE
exec podman run --rm --network none --security-opt label=disable -v "$PWD:/src:ro" \
    voidside-e2e-sway bash /src/tests/e2e/sway-inner.sh
