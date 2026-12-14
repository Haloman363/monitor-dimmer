# Voidside: design

Date: 2026-12-14. Status: approved and built. See the README for what is verified.

## Purpose

While you play a fullscreen game on one monitor, the other monitors are distractingly bright. Voidside dims them automatically and clears them the moment you want them. It is a tray application for Windows and Linux, written in Rust.

## Success criteria

- Works on first run with no configuration.
- Dims within half a second of a game going fullscreen.
- No measurable change to the game's frame pacing.
- Never leaves a monitor dim after quit or crash.
- Uses effectively no CPU while idle.

## Behavior

"Trigger" means: the focused window covers its whole monitor, and its app is not on the never-dim list.

| Event | Result (default values) |
|---|---|
| Trigger starts | All other monitors fade to 70% dark over 400 ms. |
| Pointer rests on a dimmed monitor for 150 ms | That monitor alone clears over 150 ms. |
| Pointer leaves that monitor | It dims again after 2 s. |
| Trigger ends for 300 ms (alt-tab, exit, click elsewhere) | All monitors clear over 150 ms. |
| Pause (tray or hotkey) | All monitors clear; no dimming until resumed. |

All times and levels are adjustable. Each monitor has its own dim level and can be excluded.

Limit: while a game locks the pointer to its monitor, hover cannot fire. Alt-tab first.

## Architecture

One crate, one binary.

| Module | Job | Depends on |
|---|---|---|
| `dimmer` | Pure state machine. Takes events and the current time; returns a target level and fade duration per monitor, plus the next wake-up time. | `config` |
| `config` | Load and save TOML. | `serde`, `toml`, `directories` |
| `platform` | One backend per desktop: report events, apply dim levels. | OS libraries |
| `ui` | Tray icon and settings window. | `slint` 1.19 |

The seam between `dimmer` and `platform`:

- Backend to dimmer: `Focus { app_id, monitor, fullscreen }`, `Pointer { monitor }`, `Monitors(list)`.
- Dimmer to backend: `set_dim(monitor, level, duration)`. The backend animates the fade.

App identity is the window class or app ID on Linux and the executable name on Windows.

## Backends

| Target | Focus and fullscreen | Pointer | Overlay |
|---|---|---|---|
| KDE Wayland | KWin script reporting over D-Bus (`zbus`); the app loads it at start and unloads it at quit | same script (`cursorPos`) | `wlr-layer-shell`, empty input region |
| Windows 10/11 | `SetWinEventHook` plus window rect against monitor rect, with a slow poll as backstop | poll `GetCursorPos` while dimmed | layered, click-through, topmost window |
| Hyprland | IPC event socket | poll `cursorpos` | `wlr-layer-shell` |
| Sway | IPC events | image-copy-capture cursor sessions (Sway 1.11+) | `wlr-layer-shell` |
| X11 | `_NET_ACTIVE_WINDOW`, `_NET_WM_STATE_FULLSCREEN` | XInput2 or `QueryPointer` | override-redirect window, empty input shape |
| GNOME Wayland | shell extension | shell extension | shell extension |

The GNOME extension is JavaScript. It only reports events and draws overlays; all decisions stay in Rust.


## Dimming methods

- **Overlay (default):** a black surface with variable opacity. Smooth fades, works on every monitor. The backlight stays on, and the overlay appears in screenshots.
- **DDC/CI (optional, per monitor):** changes real backlight brightness. One jump per change, no stepped fade. Linux calls `ddcutil`; Windows uses the Dxva2 monitor APIs. The original brightness is written to disk before any change and restored at quit or at the next start after a crash.

## User interface

- **Tray menu:** Pause or Resume, Never dim for *last app*, Settings, Quit.
- **Settings window:**
  - Monitors: layout picture, level, method, exclude, "Preview dim".
  - Timing: fades and delays.
  - Apps: never-dim list.
  - General: start at login, pause hotkey (default Ctrl+Alt+D).
  - About: Slint attribution.
- The window is destroyed when closed. A second launch opens Settings in the running instance.

## System integration

| Need | Linux | Windows |
|---|---|---|
| Hotkey | GlobalShortcuts portal (`ashpd`) on Wayland, `global-hotkey` on X11 | `global-hotkey` |
| Single instance | D-Bus name | named mutex |
| Start at login | `auto-launch` | `auto-launch` |

On Wayland the desktop may bind a different key than requested, so Settings shows the key actually bound.

## Failure handling

- Overlays belong to the process, so a crash removes them.
- DDC brightness is restored from the on-disk record.
- A broken config file is renamed to `.bak`, defaults load, and the user is told.
- If detection cannot start (script load fails, extension missing), the tray says so and nothing dims.
- Monitor hot-plug rebuilds overlays.
- If the tray host is not ready at login, the app retries.

Voidside never injects into games, reads their memory, or installs input hooks.

## Testing

- `dimmer`: unit tests with scripted events and a fake clock. This covers every row of the behavior table.
- `config`: round trip and broken-file cases.
- Backends: manual checklist per desktop.
- CI: build and test on Linux and `windows-latest`.
- Real Windows behavior needs a physical boot into Windows with two monitors. A virtual machine is not enough.

## Build order

All stages ship before 1.0.

| Stage | Content |
|---|---|
| M0 | Throwaway spike on KDE: detect a real Proton game as fullscreen; overlay on the other monitor with VRR enabled; pointer behavior while the game runs |
| M1 | KDE Wayland, complete with tray and settings |
| M2 | Windows |
| M3 | Hyprland and Sway |
| M4 | X11 |
| M5 | GNOME |

Each stage gets its own implementation plan. M0 results can change this spec.

Packaging: RPM and AppImage, portable `.exe`. Flatpak and MSI come later.

## Not in version 1

Scheduled or time-of-day dimming, color temperature, brightness control unrelated to games, macOS.

## Open risks

- KWin reports its own surfaces, such as the lock screen, as covering a monitor. Borderless detection must skip `kwin_wayland` (found in M0).
- Fullscreen state may be unreliable for some games on KWin (M0).
- An overlay may affect VRR or HDR behavior (M0 on Linux, M2 on Windows).
- Sway older than 1.11 has no hover-to-clear.
- Licence: MIT.
