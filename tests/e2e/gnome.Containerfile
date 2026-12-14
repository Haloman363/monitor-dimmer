ARG FEDORA=45
FROM registry.fedoraproject.org/fedora:${FEDORA}
RUN dnf -y install --setopt=install_weak_deps=False gnome-shell mutter dbus-daemon \
    python3-dbusmock mesa-dri-drivers mesa-libEGL ImageMagick glib2
