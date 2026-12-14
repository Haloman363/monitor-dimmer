#!/usr/bin/python3
"""A white test window: x11-window.py <class> <fullscreen|maximized|borderless|normal|dock> <x>

<x> is the left edge of a 1280x720 monitor. Prints "ready <id>", then "click" per button press."""
import sys

from Xlib import X, Xatom, Xutil, display

name, mode, left = sys.argv[1], sys.argv[2], int(sys.argv[3])
d = display.Display()
screen = d.screen()
atom = d.intern_atom
x, y, w, h = (left + 100, 100, 640, 400) if mode == "normal" else (left, 0, 1280, 720)
window = screen.root.create_window(
    x, y, w, h, 0, screen.root_depth,
    background_pixel=screen.white_pixel,
    event_mask=X.ButtonPressMask,
)
window.set_wm_class(name, name)
window.set_wm_name(name)
window.set_wm_normal_hints(flags=Xutil.USPosition | Xutil.USSize)  # keep it where we put it
states = {
    "fullscreen": ["_NET_WM_STATE_FULLSCREEN"],
    "maximized": ["_NET_WM_STATE_MAXIMIZED_VERT", "_NET_WM_STATE_MAXIMIZED_HORZ"],
}.get(mode)
if states:
    window.change_property(atom("_NET_WM_STATE"), Xatom.ATOM, 32, [atom(s) for s in states])
if mode == "borderless":
    hints = atom("_MOTIF_WM_HINTS")
    window.change_property(hints, hints, 32, [2, 0, 0, 0, 0])
if mode == "dock":
    window.change_property(
        atom("_NET_WM_WINDOW_TYPE"), Xatom.ATOM, 32, [atom("_NET_WM_WINDOW_TYPE_DOCK")]
    )
window.map()
d.flush()
print("ready", hex(window.id), flush=True)
while True:
    if d.next_event().type == X.ButtonPress:
        print("click", flush=True)
