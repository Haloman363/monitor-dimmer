#!/usr/bin/env bash
# End-to-end test against a headless GNOME Shell in a container. Does not touch the running desktop.
# FEDORA picks the GNOME version (44: GNOME 50, 45: GNOME 51). The container runs the host-built
# binaries, so its glibc must be new enough for them.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo build -q
cargo build -q --example testkit
target=$(realpath "${CARGO_TARGET_DIR:-target}")
fedora=${FEDORA:-45}
podman build -q --security-opt label=disable --build-arg FEDORA="$fedora" -t "voidside-gnome:$fedora" -f tests/e2e/gnome.Containerfile tests/e2e >/dev/null
timeout 300 podman run --rm --network none --security-opt label=disable \
    -v "$PWD:/src:ro" -v "$target:/target:ro" \
    "voidside-gnome:$fedora" bash /src/tests/e2e/gnome-session.sh
