#!/usr/bin/env bash
# Cross-build for Windows and test under Wine in a container. Does not touch the running desktop.
# Real Windows behaviour (DDC/CI, games, the shell) still needs a physical Windows machine.
#   tests/e2e/windows.sh          build, clippy, unit tests, smoke test
#   tests/e2e/windows.sh shell    a shell in the same container
set -euo pipefail
cd "$(dirname "$0")/../.."
image=voidside-winbuild

podman build -q -t $image -f tests/e2e/windows.Containerfile tests/e2e >/dev/null

run=(podman run --rm --security-opt label=disable
    -v "$PWD:/src" -w /src
    -v voidside-win-cargo:/root/.cargo -v voidside-win-target:/target)
if [ "${1:-}" = shell ]; then
    exec "${run[@]}" -it $image bash
fi
mkdir -p target/windows
"${run[@]}" $image bash tests/e2e/windows-inner.sh
