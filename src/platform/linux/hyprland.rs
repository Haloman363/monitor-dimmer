//! Hyprland: the event socket says when to look, the request socket answers (including where the
//! pointer is), and layer-shell draws the overlays.

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::Duration,
};

use serde_json::Value;

use super::{ddcutil::Ddcutil, overlay::Overlay};
use crate::{
    app::Msg,
    brightness::Brightness,
    dimmer::SetDim,
    platform::{Backend, Events},
};

/// The pointer is only asked for while something is fullscreen.
const POINTER_POLL: Duration = Duration::from_millis(100);
/// Resizing a floating window emits no event, so look again this often while one has focus.
const FLOATING_POLL: Duration = Duration::from_secs(1);

struct Hyprland {
    overlay: Overlay,
    subscription: UnixStream,
}

pub fn start(events: Events) -> Result<Box<dyn Backend>, String> {
    let variable = |name: &str| std::env::var_os(name).ok_or(format!("{name} is not set"));
    let directory = PathBuf::from(variable("XDG_RUNTIME_DIR")?)
        .join("hypr")
        .join(variable("HYPRLAND_INSTANCE_SIGNATURE")?);
    let subscription = UnixStream::connect(directory.join(".socket2.sock"))
        .map_err(|e| format!("cannot reach Hyprland: {e}"))?;
    let requests = directory.join(".socket.sock");
    query(&requests, "activewindow").map_err(|e| format!("cannot query Hyprland: {e}"))?;

    let overlay = Overlay::start(events.clone())?;
    let reader = BufReader::new(subscription.try_clone().map_err(|e| e.to_string())?);
    let (changed, changes) = mpsc::channel();
    std::thread::spawn(move || {
        for line in reader.split(b'\n') {
            let Ok(line) = line else { break };
            // Terminals retitle constantly, and a title changes nothing here.
            if !line.starts_with(b"windowtitle") && changed.send(()).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || track(&requests, &changes, &events));

    Ok(Box::new(Hyprland {
        overlay,
        subscription,
    }))
}

impl Backend for Hyprland {
    fn set_dim(&self, change: &SetDim) {
        self.overlay.set(change);
    }

    fn brightness(&self) -> Option<Box<dyn Brightness>> {
        Ddcutil::detect().map(|d| Box::new(d) as _)
    }
}

impl Drop for Hyprland {
    fn drop(&mut self) {
        // Ends both threads.
        let _ = self.subscription.shutdown(Shutdown::Both);
    }
}

/// One request per connection: Hyprland closes it after the reply.
fn query(socket: &Path, what: &str) -> io::Result<Value> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(format!("j/{what}").as_bytes())?;
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply)?;
    Ok(serde_json::from_slice(&reply)?)
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Focus {
    app: String,
    monitor: String,
    fullscreen: bool,
    floating: bool,
}

fn track(requests: &Path, changes: &Receiver<()>, events: &Events) {
    let mut focus = Focus::default();
    let mut sent: Option<Focus> = None;
    let mut pointer: Option<Option<String>> = None;
    let mut monitors = Value::Null;
    let mut stale = true;
    loop {
        if stale {
            let (Ok(window), Ok(screens)) =
                (query(requests, "activewindow"), query(requests, "monitors"))
            else {
                break;
            };
            focus = focused(&window, &screens);
            monitors = screens;
        }
        // The pointer goes first, so a new game is not judged against where it was last time.
        if focus.fullscreen {
            let Ok(position) = query(requests, "cursorpos") else {
                break;
            };
            let on = monitor_at(&position, &monitors);
            if pointer.as_ref() != Some(&on) {
                if events.send(Msg::Pointer(on.clone())).is_err() {
                    return;
                }
                pointer = Some(on);
            }
        }
        if sent.as_ref() != Some(&focus) {
            if events.send(message(&focus)).is_err() {
                return;
            }
            sent = Some(focus.clone());
        }

        let next = if focus.fullscreen {
            changes.recv_timeout(POINTER_POLL)
        } else if focus.floating {
            changes.recv_timeout(FLOATING_POLL)
        } else {
            changes.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        stale = match next {
            Ok(()) => {
                while changes.try_recv().is_ok() {} // one query covers a burst of events
                true
            }
            Err(RecvTimeoutError::Timeout) => focus.floating,
            Err(RecvTimeoutError::Disconnected) => break,
        };
    }
    let _ = events.send(message(&Focus::default()));
}

fn message(focus: &Focus) -> Msg {
    Msg::Focus {
        app: focus.app.clone(),
        monitor: focus.monitor.clone(),
        fullscreen: focus.fullscreen,
    }
}

/// A monitor's name, ID and rectangle in layout coordinates, the ones windows and the pointer use.
fn rectangles(monitors: &Value) -> impl Iterator<Item = (&str, i64, [f64; 4])> {
    monitors.as_array().into_iter().flatten().filter_map(|m| {
        let number = |key: &str| m[key].as_f64();
        let scale = number("scale").filter(|s| *s > 0.0).unwrap_or(1.0);
        let (mut width, mut height) = (number("width")? / scale, number("height")? / scale);
        // Odd transforms are the quarter turns.
        if m["transform"].as_i64().unwrap_or(0) % 2 == 1 {
            std::mem::swap(&mut width, &mut height);
        }
        let rect = [number("x")?, number("y")?, width.round(), height.round()];
        Some((m["name"].as_str()?, m["id"].as_i64()?, rect))
    })
}

fn monitor_at(position: &Value, monitors: &Value) -> Option<String> {
    let (px, py) = (position["x"].as_f64()?, position["y"].as_f64()?);
    rectangles(monitors)
        .find(|(_, _, [x, y, w, h])| px >= *x && px < x + w && py >= *y && py < y + h)
        .map(|(name, ..)| name.to_owned())
}

/// `window` is the reply to `activewindow`: `{}` when nothing has focus.
fn focused(window: &Value, monitors: &Value) -> Focus {
    let id = window["monitor"].as_i64();
    let Some((name, _, [x, y, w, h])) = rectangles(monitors).find(|m| Some(m.1) == id) else {
        return Focus::default();
    };
    // Since 0.42 `fullscreen` is a bit set (1 maximized, 2 fullscreen). Before, it was a flag
    // with `fullscreenMode` 1 meaning maximized.
    let fullscreen = match window["fullscreen"].as_i64() {
        Some(state) => state & 2 != 0,
        None => window["fullscreen"] == true && window["fullscreenMode"] != 1,
    };
    // Borderless games: floating over the whole monitor. A tiled window that fills it is the
    // same as maximized, and the IPC does not say whether a window is decorated.
    let floating = window["floating"] == true;
    let pair = |key: &str| Some((window[key][0].as_f64()?, window[key][1].as_f64()?));
    let covering = floating
        && matches!(
            (pair("at"), pair("size")),
            (Some((left, top)), Some((width, height)))
                if left <= x && top <= y && left + width >= x + w && top + height >= y + h
        );
    Focus {
        app: window["class"].as_str().unwrap_or_default().to_owned(),
        monitor: name.to_owned(),
        fullscreen: fullscreen || covering,
        floating,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Shaped like `hyprctl -j monitors`: a scaled 4K screen beside a rotated 1080p one.
    fn monitors() -> Value {
        json!([
            {"id": 0, "name": "DP-1", "width": 3840, "height": 2160, "x": 0, "y": 0,
             "scale": 1.5, "transform": 0},
            {"id": 1, "name": "HDMI-A-1", "width": 1920, "height": 1080, "x": 2560, "y": 0,
             "scale": 1.0, "transform": 1},
        ])
    }

    fn window(fullscreen: Value, floating: bool, at: [i32; 2], size: [i32; 2]) -> Value {
        json!({"address": "0x1", "class": "steam_app_1", "title": "Game", "monitor": 0,
               "fullscreen": fullscreen, "floating": floating, "at": at, "size": size})
    }

    fn is_fullscreen(window: Value) -> bool {
        focused(&window, &monitors()).fullscreen
    }

    #[test]
    fn fullscreen_state_in_old_and_new_form() {
        let tiled = |state| window(state, false, [0, 0], [100, 100]);
        assert!(is_fullscreen(tiled(json!(2))));
        assert!(is_fullscreen(tiled(json!(3))));
        assert!(!is_fullscreen(tiled(json!(1))));
        assert!(!is_fullscreen(tiled(json!(0))));
        assert!(is_fullscreen(tiled(json!(true))));
        let mut maximized = tiled(json!(true));
        maximized["fullscreenMode"] = json!(1);
        assert!(!is_fullscreen(maximized));
    }

    #[test]
    fn floating_window_over_the_whole_monitor_counts() {
        assert!(is_fullscreen(window(json!(0), true, [0, 0], [2560, 1440])));
        assert!(!is_fullscreen(window(
            json!(0),
            true,
            [0, 30],
            [2560, 1410]
        )));
        assert!(!is_fullscreen(window(
            json!(0),
            false,
            [0, 0],
            [2560, 1440]
        )));
    }

    #[test]
    fn names_the_app_and_monitor() {
        let focus = focused(&window(json!(2), false, [0, 0], [2560, 1440]), &monitors());
        assert_eq!(
            (focus.app.as_str(), focus.monitor.as_str()),
            ("steam_app_1", "DP-1")
        );
    }

    #[test]
    fn nothing_focused() {
        assert_eq!(focused(&json!({}), &monitors()), Focus::default());
    }

    #[test]
    fn pointer_on_scaled_and_rotated_monitors() {
        let at = |x, y| monitor_at(&json!({"x": x, "y": y}), &monitors());
        assert_eq!(at(2559, 1439).as_deref(), Some("DP-1"));
        assert_eq!(at(2560, 1900).as_deref(), Some("HDMI-A-1"));
        assert_eq!(at(3640, 0), None);
    }
}
