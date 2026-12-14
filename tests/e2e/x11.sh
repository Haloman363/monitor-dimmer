#!/usr/bin/env bash
# End-to-end test of the X11 backend: Xvfb, openbox and picom in a container.
# Does not touch the running desktop. Screenshots land in <target>/x11-shots.
set -euo pipefail
cd "$(dirname "$0")/../.."
target=$(realpath -m "${CARGO_TARGET_DIR:-target}")
cargo build -q
podman build -q -t voidside-x11-test -f tests/e2e/x11.Containerfile tests/e2e >/dev/null
mkdir -p "$target/x11-shots"
rm -f "$target"/x11-shots/*.png
podman run --rm --init --network none --security-opt label=disable \
    -v "$PWD/tests/e2e:/e2e:ro" -v "$target/debug:/bin-under-test:ro" -v "$target/x11-shots:/shots" \
    voidside-x11-test dbus-run-session -- bash /e2e/x11-inner.sh
