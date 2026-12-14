FROM registry.fedoraproject.org/fedora:45
RUN dnf -y install --setopt=install_weak_deps=False \
    xorg-x11-server-Xvfb xrandr xprop xwininfo xdotool wmctrl openbox picom ImageMagick python3-xlib \
    dbus-daemon xfce4-panel xfconf \
    libX11 libX11-xcb libXcursor libXi libXrandr libXrender libxcb libxkbcommon libxkbcommon-x11 \
    mesa-libEGL mesa-libGL mesa-dri-drivers fontconfig dejavu-sans-fonts && dnf clean all
