#!/usr/bin/env bash
set -euo pipefail
export PATH=$HOME/.cargo/bin:$PATH CARGO_TARGET_DIR=/target APPIMAGE_EXTRACT_AND_RUN=1
cargo build --release --locked
dir=$(mktemp -d)/Voidside.AppDir
mkdir -p "$dir/usr/bin"
cp /target/release/voidside "$dir/usr/bin/"
cp packaging/dev.voidside.App.desktop "$dir/"
cp assets/icon.svg "$dir/dev.voidside.App.svg"
ln -s usr/bin/voidside "$dir/AppRun"
# Update information lets Gear Lever and AppImageUpdate find new releases.
appimagetool -u "gh-releases-zsync|Haloman363|monitor-dimmer|latest|Voidside-x86_64.AppImage.zsync" \
    "$dir" dist/Voidside-x86_64.AppImage
mv Voidside-x86_64.AppImage.zsync dist/
