#!/usr/bin/env bash
# End-to-end test against a private Hyprland in a container. Does not touch the running desktop.
# Hyprland needs a GPU allocator, so it runs nested in a virtual KWin and borrows the render node.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build -q
cargo build -q --example testkit
podman build -q --security-opt label=disable -t voidside-e2e-hyprland - >/dev/null <<'IMAGE'
FROM docker.io/library/archlinux:latest
RUN pacman -Syu --noconfirm hyprland kwin grim imagemagick dbus procps-ng mesa fontconfig
# File capabilities cannot be granted in a rootless container; a plain copy drops them.
RUN cp "$(readlink -f /usr/bin/kwin_wayland)" /tmp/k && mv -f /tmp/k /usr/bin/kwin_wayland
IMAGE
exec podman run --rm --network none --security-opt label=disable \
    --device "${RENDER_NODE:-/dev/dri/renderD128}" -v "$PWD:/src:ro" \
    voidside-e2e-hyprland bash /src/tests/e2e/hyprland-inner.sh
