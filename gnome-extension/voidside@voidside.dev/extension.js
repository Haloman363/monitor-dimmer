// Installed by Voidside. Reports monitors, the focused window and the pointer, and draws the
// dimming overlays the app asks for. Every decision is made by the app.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const APP = 'dev.voidside.App';
const APP_PATH = '/dev/voidside/App';
const GNOME_PATH = '/dev/voidside/App/Gnome';
const GNOME_IFACE = 'dev.voidside.Gnome';

// Pointer sampling and overlay upkeep. Only runs during a fullscreen app or while dimming.
const TICK_MS = 50;

export default class Voidside extends Extension {
    enable() {
        this._levels = new Map(); // connector -> level asked for
        this._overlays = new Map(); // connector -> actor
        this._monitors = new Map(); // connector -> index in layoutManager.monitors
        this._cancellable = new Gio.Cancellable();
        this._window = null;
        this._appPresent = false;
        this._fullscreen = false;
        this._pointer = null;
        this._tickId = 0;
        this._unredirectInhibited = false;

        const bus = Gio.DBus.session;
        // Matching on the well-known name means only its owner can ask for dimming.
        const listen = (member, callback) => bus.signal_subscribe(
            APP, GNOME_IFACE, member, GNOME_PATH, null, Gio.DBusSignalFlags.NONE, callback);
        this._signals = [
            listen('Dim', (...args) => this._dim(...args[5].deepUnpack())),
            listen('Label', (...args) => this._label(...args[5].deepUnpack())),
            listen('Refresh', () => this._refresh()),
        ];

        global.display.connectObject('notify::focus-window', () => this._watchFocus(), this);
        Main.overview.connectObject(
            'showing', () => this._reportFocus(),
            'hidden', () => this._reportFocus(), this);
        Main.layoutManager.connectObject('monitors-changed', () => {
            // Connector to index is stale: rebuild once the new layout is known.
            this._destroyOverlays();
            this._monitors.clear();
            this._refresh();
        }, this);
        this._watchFocus();

        // Fires now if the app already runs. When it quits or crashes, everything goes.
        this._nameId = Gio.bus_watch_name_on_connection(
            bus, APP, Gio.BusNameWatcherFlags.NONE,
            () => {
                this._appPresent = true;
                this._refresh();
            },
            () => {
                this._appPresent = false;
                this._levels.clear();
                this._destroyOverlays();
                this._updateTick();
            });
    }

    disable() {
        this._cancellable.cancel();
        Gio.bus_unwatch_name(this._nameId);
        this._signals.forEach(id => Gio.DBus.session.signal_unsubscribe(id));
        global.display.disconnectObject(this);
        Main.overview.disconnectObject(this);
        Main.layoutManager.disconnectObject(this);
        this._window?.disconnectObject(this);
        this._window = null;
        this._appPresent = false;
        this._fullscreen = false;
        this._levels.clear();
        this._destroyOverlays();
        this._updateTick();
    }

    _call(path, iface, method, parameters) {
        Gio.DBus.session.call(APP, path, iface, method, parameters, null,
            Gio.DBusCallFlags.NO_AUTO_START, -1, this._cancellable, (bus, result) => {
                try {
                    bus.call_finish(result);
                } catch {
                    // The app is gone or not ready yet; it asks again with Refresh.
                }
            });
    }

    // Send everything: monitors first, then the pointer and the focused window.
    _refresh() {
        Gio.DBus.session.call(
            'org.gnome.Mutter.DisplayConfig', '/org/gnome/Mutter/DisplayConfig',
            'org.gnome.Mutter.DisplayConfig', 'GetCurrentState', null, null,
            Gio.DBusCallFlags.NONE, -1, this._cancellable, (bus, result) => {
                let logical;
                try {
                    [, , logical] = bus.call_finish(result).recursiveUnpack();
                } catch (e) {
                    if (!e.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        console.error(`Voidside: cannot list monitors: ${e.message}`);
                    return;
                }
                this._useMonitors(logical);
            });
    }

    _useMonitors(logical) {
        this._monitors.clear();
        const list = [];
        for (const [x, y, , , , outputs] of logical) {
            const index = Main.layoutManager.monitors.findIndex(m => m.x === x && m.y === y);
            if (index < 0)
                continue;
            const connector = outputs[0][0];
            const {width, height} = Main.layoutManager.monitors[index];
            this._monitors.set(connector, index);
            list.push([connector, x, y, width, height]);
        }
        if (!this._appPresent)
            return;
        this._call(GNOME_PATH, GNOME_IFACE, 'Monitors',
            new GLib.Variant('(a(siiii))', [list]));
        this._reportPointer(true);
        this._reportFocus();
        for (const [connector, level] of this._levels) {
            if (!this._overlays.has(connector))
                this._draw(connector, level, 0);
        }
    }

    _connector(index) {
        for (const [connector, i] of this._monitors) {
            if (i === index)
                return connector;
        }
        return '';
    }

    _watchFocus() {
        this._window?.disconnectObject(this);
        this._window = global.display.focus_window;
        const report = () => this._reportFocus();
        this._window?.connectObject(
            'notify::fullscreen', report,
            'notify::wm-class', report,
            'size-changed', report,
            'position-changed', report,
            'unmanaged', () => {
                this._window.disconnectObject(this);
                this._window = null;
                report();
            }, this);
        report();
    }

    // True, or borderless: not maximized, yet covering its whole monitor.
    _isFullscreen(window) {
        if (Main.overview.visible ||
            [Meta.WindowType.DESKTOP, Meta.WindowType.DOCK].includes(window.get_window_type()))
            return false;
        if (window.is_fullscreen())
            return true;
        const maximized = window.is_maximized?.() ?? window.get_maximized() !== 0;
        return !maximized && this._covers(window, window.get_monitor());
    }

    _covers(window, index) {
        if (index < 0)
            return false;
        const m = global.display.get_monitor_geometry(index);
        const f = window.get_frame_rect();
        return f.x <= m.x + 1 && f.y <= m.y + 1 &&
            f.x + f.width >= m.x + m.width - 1 && f.y + f.height >= m.y + m.height - 1;
    }

    _reportFocus() {
        const window = this._window;
        const monitor = window ? this._connector(window.get_monitor()) : '';
        this._fullscreen = !!monitor && this._isFullscreen(window);
        if (!this._appPresent)
            return;
        // The pointer may have moved while nobody was sampling it.
        this._reportPointer(false);
        this._call(APP_PATH, APP, 'Focus', new GLib.Variant('(ssb)',
            [monitor ? window.get_wm_class() ?? '' : '', monitor, this._fullscreen]));
        this._updateTick();
    }

    _reportPointer(force) {
        const [x, y] = global.get_pointer();
        const index = Main.layoutManager.monitors.findIndex(
            m => x >= m.x && x < m.x + m.width && y >= m.y && y < m.y + m.height);
        const monitor = this._connector(index);
        if (!force && monitor === this._pointer)
            return;
        this._pointer = monitor;
        this._call(APP_PATH, APP, 'Pointer', new GLib.Variant('(s)', [monitor]));
    }

    _updateTick() {
        const needed = this._appPresent && (this._fullscreen || this._overlays.size > 0);
        if (needed && !this._tickId) {
            this._tickId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, TICK_MS, () => {
                this._reportPointer(false);
                this._updateUnredirect();
                return GLib.SOURCE_CONTINUE;
            });
        } else if (!needed && this._tickId) {
            GLib.source_remove(this._tickId);
            this._tickId = 0;
        }
        this._updateUnredirect();
    }

    // Mutter may scan a monitor-sized window straight to the screen, skipping our overlay.
    // Stop that only while such a window is on a dimmed monitor, so the game keeps scanout.
    _updateUnredirect() {
        const dimmed = [...this._overlays.keys()].map(c => this._monitors.get(c));
        const inhibit = dimmed.length > 0 && global.get_window_actors().some(actor => {
            const window = actor.meta_window;
            const index = window.get_monitor();
            return actor.visible && dimmed.includes(index) && this._covers(window, index);
        });
        if (inhibit === this._unredirectInhibited)
            return;
        this._unredirectInhibited = inhibit;
        // global.compositor gained these in GNOME 48.
        if (global.compositor.disable_unredirect) {
            if (inhibit)
                global.compositor.disable_unredirect();
            else
                global.compositor.enable_unredirect();
        } else if (inhibit) {
            Meta.disable_unredirect_for_display(global.display);
        } else {
            Meta.enable_unredirect_for_display(global.display);
        }
    }

    _dim(connector, level, ms) {
        // The app repeats its levels after every report; that must not cut a fade short.
        if (this._levels.get(connector) === level && this._overlays.has(connector))
            return;
        if (level > 0)
            this._levels.set(connector, level);
        else
            this._levels.delete(connector);
        this._draw(connector, level, ms);
    }

    _draw(connector, level, ms) {
        let overlay = this._overlays.get(connector);
        const monitor = Main.layoutManager.monitors[this._monitors.get(connector)];
        if (!overlay) {
            if (level <= 0 || !monitor)
                return;
            // Not reactive, so clicks and scrolls pass through.
            overlay = new St.Widget({
                name: `voidside-${connector}`,
                style: 'background-color: black;',
                reactive: false,
                opacity: 0,
                x: monitor.x,
                y: monitor.y,
                width: monitor.width,
                height: monitor.height,
            });
            Main.layoutManager.addTopChrome(overlay);
            this._overlays.set(connector, overlay);
            this._updateTick();
        }
        overlay.remove_all_transitions();
        overlay.ease({
            opacity: Math.round(Math.min(level, 1) * 255),
            duration: ms,
            mode: Clutter.AnimationMode.EASE_IN_OUT_QUAD,
            onComplete: () => {
                if (level <= 0) {
                    this._overlays.delete(connector);
                    overlay.destroy();
                    this._updateTick();
                }
            },
        });
    }

    // The monitor's number, for "which screen is which". 0 removes it.
    _label(connector, number) {
        const overlay = this._overlays.get(connector);
        if (!overlay)
            return;
        overlay.destroy_all_children();
        if (!number)
            return;
        const box = new St.Bin({width: overlay.width, height: overlay.height});
        box.set_child(new St.Label({
            text: `${number}`,
            style: `color: white; font-weight: bold; font-size: ${Math.round(overlay.height / 3)}px;`,
            x_align: Clutter.ActorAlign.CENTER,
            y_align: Clutter.ActorAlign.CENTER,
        }));
        overlay.add_child(box);
    }

    _destroyOverlays() {
        this._overlays.forEach(overlay => overlay.destroy());
        this._overlays.clear();
        this._updateUnredirect();
    }
}
