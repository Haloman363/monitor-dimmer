<p align="center">
  <img src="docs/images/hero.svg" width="100%" alt="Voidside dims the second monitor while a game runs, and clears it when the pointer visits">
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-e8a33d?style=for-the-badge" alt="MIT licence"></a>
  <img src="https://img.shields.io/badge/Rust-2024-3f3f46?style=for-the-badge&logo=rust&logoColor=white" alt="Rust 2024">
  <img src="https://img.shields.io/badge/Linux-Wayland%20%26%20X11-3f3f46?style=for-the-badge&logo=linux&logoColor=white" alt="Linux, Wayland and X11">
  <img src="https://img.shields.io/badge/Windows-experimental-3f3f46?style=for-the-badge" alt="Windows, experimental">
</p>

<p align="center">
  <b>Automatic dimming for your other monitors while you play.</b><br>
  <a href="https://voidside.haloman.meme"><b>Website</b></a> ·
  <a href="https://github.com/Haloman363/monitor-dimmer/releases/latest"><b>Download</b></a><br>
  <a href="#-features">Features</a> ·
  <a href="#-install">Install</a> ·
  <a href="#-use">Use</a> ·
  <a href="#-supported-desktops">Desktops</a> ·
  <a href="#-how-it-works">How it works</a> ·
  <a href="#-build-and-test">Build</a>
</p>

---

## ✨ Features

| | |
|---|---|
| 🎮 **No setup** | Any fullscreen or borderless app dims the other screens. |
| 👆 **Hover to peek** | Move the pointer across and only that screen clears. It dims again when you leave. |
| ⇥ **Alt-tab friendly** | Leave the game and everything comes back. |
| 🌫️ **Smooth fades** | Click-through overlays. Your clicks are never blocked. |
| 💡 **Real backlight** | Optional DDC/CI mode per monitor, restored even after a crash. |
| 🎚️ **Yours to tune** | Level per monitor, fade and delay timing, a never-dim list, a pause hotkey. |
| 🔦 **Which screen?** | Click a monitor in Settings and its number appears on the real screen. |
| 🪶 **Quiet** | A tray icon. The settings window is freed when you close it. |

## 🖼️ Screenshots

<p align="center">
  <img src="docs/images/monitors.png" width="49%" alt="Monitors tab: layout, dim level and method per monitor">
  <img src="docs/images/timing.png" width="49%" alt="Timing tab: fade and delay sliders">
</p>
<p align="center">
  <img src="docs/images/general.png" width="49%" alt="General tab: start at login, pause shortcut, about">
</p>

## 📦 Install

Get the [latest release](https://github.com/Haloman363/monitor-dimmer/releases/latest), or [build it yourself](#-build-and-test).

| System | File | How |
|---|---|---|
| Bazzite, Kinoite, most distros | `Voidside-x86_64.AppImage` | `chmod +x`, then run. Gear Lever can update it |
| Fedora family | `voidside-x86_64.rpm` | `sudo dnf install ./voidside-x86_64.rpm` |
| Windows 10/11 | `voidside.exe` | run it |

Start it once: the settings window opens and a tray icon appears.

> [!NOTE]
> **GNOME** needs the bundled shell extension. Log out and in once, then run
> `gnome-extensions enable voidside@voidside.dev`.

## 🕹️ Use

| Command | Does |
|---|---|
| `voidside` | Start, or open settings if already running |
| `voidside --background` | Start without a window |
| `voidside --toggle` | Pause or resume |
| `voidside --quit` | Stop |

- **Pause shortcut:** <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>D</kbd> by default. Your desktop may ask you to confirm it.
- **Locked pointer:** many games hold the pointer on their screen. Alt-tab first, then move across.
- **Which screen is which:** click one in **Settings → Monitors** and its number appears on it.
- **Video players:** fullscreen video dims too. Add the app under **Apps** to stop that.

## 🖥️ Supported desktops

| Desktop | Automated tests | Notes |
|---|:---:|---|
| KDE Plasma (Wayland) | ✅ headless KWin | |
| Hyprland | ✅ nested | |
| Sway | ✅ headless | hover-to-clear needs Sway 1.11+ |
| GNOME (Wayland) | ✅ headless GNOME 50, 51 | bundled extension |
| X11 | ✅ Xvfb | needs a compositing manager |
| Windows 10/11 | 🧪 Wine only | **not yet run on real Windows** |

> [!IMPORTANT]
> Voidside is new. No desktop has been tested with a real game, VRR or HDR yet.
> Bug reports are welcome.

Voidside does not inject into games, read their memory or install input hooks.

## ⚙️ How it works

```mermaid
flowchart LR
    D["Desktop<br/>focus · fullscreen · pointer"] -->|events| S["State machine<br/>pure Rust, unit tested"]
    S -->|target level + fade| O["Click-through overlay<br/>or DDC/CI backlight"]
    U["Tray and settings<br/>Slint"] <--> S
```

One Rust binary. Each desktop has a small backend that reports events and draws overlays. All
decisions live in [`src/dimmer.rs`](src/dimmer.rs). The full
[design document](docs/superpowers/specs/2026-12-14-voidside-design.md) has the details.

## 🔨 Build and test

```bash
cargo build --release          # binary for this machine
cargo generate-rpm             # RPM (cargo install cargo-generate-rpm)
packaging/appimage.sh          # AppImage, needs podman
tests/e2e/windows.sh           # Windows cross-build and Wine tests, needs podman
```

```bash
cargo test                     # unit tests
tests/e2e/kde.sh               # also: sway.sh hyprland.sh x11.sh gnome.sh
```

The end-to-end scripts run private compositors. They do not touch your desktop.

## 📄 License

[MIT](LICENSE). The interface is built with [Slint](https://slint.dev) under its royalty-free licence.
