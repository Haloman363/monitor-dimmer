// Loaded into KWin by Voidside. Reports the active window and the pointer's screen.
function call(method, ...args) {
    callDBus("dev.voidside.App", "/dev/voidside/App", "dev.voidside.App", method, ...args);
}

// KWin's own surfaces (lock screen) and the shell cover screens without being games.
const SHELL = ["kwin_wayland", "plasmashell", "org.kde.plasmashell", "ksmserver-greeter"];

let current = null;
let pointerScreen = null;

// A borderless game: no decoration, not merely maximized, and covering its whole screen.
function isFullscreen(w) {
    if (w.desktopWindow || w.dock || w.specialWindow || SHELL.includes(String(w.resourceClass))) {
        return false;
    }
    if (w.fullScreen) {
        return true;
    }
    const f = w.frameGeometry, o = w.output.geometry;
    return w.noBorder && !w.maximizeMode &&
        f.x <= o.x + 1 && f.y <= o.y + 1 &&
        f.x + f.width >= o.x + o.width - 1 && f.y + f.height >= o.y + o.height - 1;
}

function report() {
    const w = current;
    if (!w || !w.output) {
        call("Focus", "", "", false);
        return;
    }
    call("Focus", String(w.resourceClass), w.output.name, isFullscreen(w));
}

// Tell Voidside where every visible window is, so some apps can keep their screen bright.
let lastWindows = null;
function windows() {
    const list = workspace.windowList()
        .filter(w => w.normalWindow && !w.minimized && w.output)
        .map(w => w.resourceClass + "\t" + w.output.name).join("\n");
    if (list !== lastWindows) {
        lastWindows = list;
        call("Windows", list);
    }
}
const WINDOW_SIGNALS = ["outputChanged", "minimizedChanged"];
function track(w) {
    WINDOW_SIGNALS.forEach(s => w[s].connect(windows));
    windows();
}

const SIGNALS = ["fullScreenChanged", "frameGeometryChanged", "outputChanged"];

function watch(w) {
    if (current) {
        SIGNALS.forEach(s => current[s].disconnect(report));
    }
    current = w;
    if (w) {
        SIGNALS.forEach(s => w[s].connect(report));
    }
    report();
}

function pointer() {
    const screen = workspace.screenAt(workspace.cursorPos);
    const name = screen ? screen.name : "";
    if (name !== pointerScreen) {
        pointerScreen = name;
        call("Pointer", name);
    }
}

workspace.windowActivated.connect(watch);
workspace.windowAdded.connect(track);
workspace.windowList().forEach(track);
workspace.windowRemoved.connect(w => {
    windows();
    if (w === current) {
        current = null;
        report();
    }
});
workspace.cursorPosChanged.connect(pointer);
watch(workspace.activeWindow);
pointer();
