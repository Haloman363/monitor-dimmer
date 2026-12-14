//! Sway: the i3 IPC socket reports focus, layer-shell draws the overlays, and the pointer comes
//! from ext-image-copy-capture cursor sessions (Sway has no cursor position query).

use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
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

const MAGIC: &[u8; 6] = b"i3-ipc";
const SUBSCRIBE: u32 = 2;
const GET_TREE: u32 = 4;

/// Resizing a floating window emits no event, so look again this often while one has focus.
const FLOATING_POLL: Duration = Duration::from_secs(1);

struct Sway {
    overlay: Overlay,
    subscription: UnixStream,
}

pub fn start(events: Events) -> Result<Box<dyn Backend>, String> {
    let path = std::env::var_os("SWAYSOCK").ok_or("SWAYSOCK is not set")?;
    let connect = || UnixStream::connect(&path).map_err(|e| format!("cannot reach Sway: {e}"));
    let mut subscription = connect()?;
    let requests = connect()?;

    let reply = send(
        &mut subscription,
        SUBSCRIBE,
        br#"["window","workspace","output"]"#,
    )
    .and_then(|()| receive(&mut subscription))
    .map_err(|e| format!("cannot subscribe to Sway: {e}"))?;
    if reply.1["success"] != true {
        return Err("Sway refused the event subscription".into());
    }

    let overlay = Overlay::start(events.clone())?;
    if let Err(e) = overlay.watch_pointer() {
        let _ = events.send(Msg::Problem(format!("Hover to clear is unavailable: {e}")));
    }

    let mut reader = subscription.try_clone().map_err(|e| e.to_string())?;
    let (changed, changes) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok((_, event)) = receive(&mut reader) {
            // Terminals retitle constantly, and a title changes nothing here.
            if event["change"] != "title" && changed.send(()).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || track(requests, &changes, &events));

    Ok(Box::new(Sway {
        overlay,
        subscription,
    }))
}

impl Backend for Sway {
    fn set_dim(&self, change: &SetDim) {
        self.overlay.set(change);
    }

    fn brightness(&self) -> Option<Box<dyn Brightness>> {
        Ddcutil::detect().map(|d| Box::new(d) as _)
    }
}

impl Drop for Sway {
    fn drop(&mut self) {
        // Ends both threads.
        let _ = self.subscription.shutdown(Shutdown::Both);
    }
}

fn send(stream: &mut UnixStream, kind: u32, payload: &[u8]) -> io::Result<()> {
    let mut message = MAGIC.to_vec();
    message.extend((payload.len() as u32).to_ne_bytes());
    message.extend(kind.to_ne_bytes());
    message.extend(payload);
    stream.write_all(&message)
}

fn receive(stream: &mut impl Read) -> io::Result<(u32, Value)> {
    let mut header = [0; 14];
    stream.read_exact(&mut header)?;
    if &header[..6] != MAGIC {
        return Err(io::Error::other("not an i3 IPC message"));
    }
    let length = u32::from_ne_bytes(header[6..10].try_into().expect("four bytes"));
    let kind = u32::from_ne_bytes(header[10..].try_into().expect("four bytes"));
    let mut payload = vec![0; length as usize];
    stream.read_exact(&mut payload)?;
    Ok((kind, serde_json::from_slice(&payload)?))
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Focus {
    app: String,
    monitor: String,
    fullscreen: bool,
    floating: bool,
}

/// Report the focused window after every Sway event, until the subscription ends.
fn track(mut requests: UnixStream, changes: &Receiver<()>, events: &Events) {
    let mut last: Option<Focus> = None;
    loop {
        let tree = send(&mut requests, GET_TREE, b"").and_then(|()| receive(&mut requests));
        let Ok((_, tree)) = tree else { break };
        let focus = focused(&tree, "", None).unwrap_or_default();
        if last.as_ref() != Some(&focus) {
            if events.send(message(&focus)).is_err() {
                return;
            }
            last = Some(focus);
        }
        let next = if last.as_ref().is_some_and(|f| f.floating) {
            changes.recv_timeout(FLOATING_POLL)
        } else {
            changes.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        if next == Err(RecvTimeoutError::Disconnected) {
            break;
        }
        while changes.try_recv().is_ok() {} // one tree covers a burst of events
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

/// Find the focused node below `node`. `fullscreen` is the fullscreen mode inherited from a
/// container above it.
fn focused(node: &Value, output: &str, fullscreen: Option<(u64, &Value)>) -> Option<Focus> {
    let kind = node["type"].as_str().unwrap_or_default();
    let (output, output_rect) = match kind {
        "output" => (
            node["name"].as_str().unwrap_or_default(),
            Some(&node["rect"]),
        ),
        _ => (output, fullscreen.map(|f| f.1)),
    };
    // Workspaces always claim fullscreen_mode 1, so only containers count.
    let own = match kind {
        "con" | "floating_con" => node["fullscreen_mode"].as_u64().unwrap_or(0),
        _ => 0,
    };
    let mode = own.max(fullscreen.map_or(0, |f| f.0));

    if node["focused"] == true {
        let floating = kind == "floating_con";
        let borderless = floating
            && (matches!(node["border"].as_str(), Some("none" | "csd"))
                || node["current_border_width"] == 0)
            && output_rect.is_some_and(|o| covers(&node["rect"], o));
        let app = node["app_id"]
            .as_str()
            .or_else(|| node["window_properties"]["class"].as_str())
            .unwrap_or_default();
        return Some(Focus {
            app: app.to_owned(),
            monitor: output.to_owned(),
            // Mode 2 spans every output: dimming would cover the game itself.
            fullscreen: mode == 1 || (mode == 0 && borderless),
            floating,
        });
    }

    let null = Value::Null;
    let inherited = (mode, output_rect.unwrap_or(&null));
    ["nodes", "floating_nodes"]
        .iter()
        .filter_map(|key| node[*key].as_array())
        .flatten()
        .find_map(|child| focused(child, output, Some(inherited)))
}

fn covers(window: &Value, output: &Value) -> bool {
    let edges = |r: &Value| {
        let n = |key: &str| r[key].as_i64();
        Some((
            n("x")?,
            n("y")?,
            n("x")? + n("width")?,
            n("y")? + n("height")?,
        ))
    };
    match (edges(window), edges(output)) {
        (Some(w), Some(o)) => w.0 <= o.0 && w.1 <= o.1 && w.2 >= o.2 && w.3 >= o.3,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn tree(window: Value) -> Value {
        let key = if window["type"] == "floating_con" {
            "floating_nodes"
        } else {
            "nodes"
        };
        json!({"type": "root", "nodes": [{
            "type": "output", "name": "DP-1",
            "rect": {"x": 1920, "y": 0, "width": 1920, "height": 1080},
            "nodes": [{"type": "workspace", "fullscreen_mode": 1, key: [window]}],
        }]})
    }

    fn find(window: Value) -> Focus {
        focused(&tree(window), "", None).expect("a focused window")
    }

    fn window(kind: &str, mode: u64, border: &str, height: u64) -> Value {
        json!({
            "type": kind, "focused": true, "app_id": "game", "fullscreen_mode": mode,
            "border": border, "current_border_width": 2,
            "rect": {"x": 1920, "y": 0, "width": 1920, "height": height},
        })
    }

    #[test]
    fn fullscreen_window_reports_its_output() {
        let focus = find(window("con", 1, "normal", 1080));
        assert_eq!(
            (focus.app.as_str(), focus.monitor.as_str()),
            ("game", "DP-1")
        );
        assert!(focus.fullscreen);
    }

    #[test]
    fn only_floating_borderless_windows_count_as_borderless_fullscreen() {
        assert!(find(window("floating_con", 0, "none", 1080)).fullscreen);
        assert!(!find(window("floating_con", 0, "normal", 1080)).fullscreen);
        assert!(!find(window("floating_con", 0, "none", 1050)).fullscreen);
        assert!(!find(window("con", 0, "none", 1080)).fullscreen);
    }

    #[test]
    fn global_fullscreen_dims_nothing() {
        assert!(!find(window("con", 2, "none", 1080)).fullscreen);
    }

    #[test]
    fn xwayland_class_and_fullscreen_parent() {
        let focus = find(json!({"type": "con", "fullscreen_mode": 1, "nodes": [
            {"type": "con", "focused": true, "app_id": null,
             "window_properties": {"class": "steam_app_1"}, "fullscreen_mode": 0},
        ]}));
        assert_eq!(focus.app, "steam_app_1");
        assert!(focus.fullscreen);
    }

    #[test]
    fn empty_workspace_is_not_fullscreen() {
        let tree = json!({"type": "root", "nodes": [{"type": "output", "name": "DP-1", "nodes": [
            {"type": "workspace", "focused": true, "fullscreen_mode": 1},
        ]}]});
        assert!(!focused(&tree, "", None).expect("workspace").fullscreen);
    }

    #[test]
    fn reads_a_framed_reply() {
        let mut bytes = MAGIC.to_vec();
        bytes.extend(16u32.to_ne_bytes());
        bytes.extend(SUBSCRIBE.to_ne_bytes());
        bytes.extend(br#"{"success":true}"#);
        let (kind, value) = receive(&mut bytes.as_slice()).expect("reply");
        assert_eq!(kind, SUBSCRIBE);
        assert_eq!(value["success"], true);
    }
}
