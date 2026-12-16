#!/usr/bin/env bash
# Build the AppImage inside an old distribution, so it runs on newer ones.
# Needs podman. Output: dist/Voidside-x86_64.AppImage
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p dist
podman build -q -t voidside-appimage - >/dev/null <<'IMAGE'
FROM docker.io/library/ubuntu:22.04
RUN apt-get update -qq && apt-get install -qqy curl ca-certificates gcc g++ pkg-config file squashfs-tools desktop-file-utils zsync
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
RUN curl -sSfLo /usr/local/bin/appimagetool https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage && chmod +x /usr/local/bin/appimagetool
IMAGE
podman run --rm --security-opt label=disable -v "$PWD:/src" -w /src \
    -v voidside-appimage-cargo:/root/.cargo/registry -v voidside-appimage-target:/target \
    voidside-appimage bash packaging/appimage-inner.sh
