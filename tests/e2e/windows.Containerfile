FROM registry.fedoraproject.org/fedora:45
RUN dnf install -y --setopt=install_weak_deps=False \
    cargo rust clippy rust-std-static-x86_64-pc-windows-gnu gcc mingw64-gcc \
    mingw64-winpthreads-static wine-core dejavu-sans-fonts liberation-sans-fonts mesa-dri-drivers mesa-libGL \
    mesa-libEGL sway xorg-x11-server-Xwayland grim ImageMagick && dnf clean all
# Sway's file capability cannot be granted in a rootless container; a copy does not carry it.
RUN cp /usr/bin/sway /usr/local/bin/sway
