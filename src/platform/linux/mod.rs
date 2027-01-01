//! Linux: the D-Bus service every launch shares, and the choice of desktop backend.

mod ddcutil;
mod gnome;
mod hyprland;
mod kde;
mod overlay;
mod sway;
mod x11;

use zbus::{blocking::Connection, fdo::RequestNameFlags, fdo::RequestNameReply};

use super::{Backend, Events, Request};
use crate::app::Msg;

pub(crate) const SERVICE: &str = "dev.voidside.App";
pub(crate) const PATH: &str = "/dev/voidside/App";

/// Methods called by a second launch, the KWin script and the GNOME extension.
pub(crate) struct Service(Events);

#[zbus::interface(name = "dev.voidside.App")]
impl Service {
    fn show_settings(&self) {
        let _ = self.0.send(Msg::Request(Request::ShowSettings));
    }

    fn toggle_pause(&self) {
        let _ = self.0.send(Msg::Request(Request::TogglePause));
    }

    fn quit(&self) {
        let _ = self.0.send(Msg::Request(Request::Quit));
    }

    fn focus(&self, app: String, monitor: String, fullscreen: bool) {
        let _ = self.0.send(Msg::Focus {
            app,
            monitor,
            fullscreen,
        });
    }

    /// Lines of `app<TAB>monitor`.
    fn windows(&self, list: String) {
        let windows = list
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(app, monitor)| (app.to_string(), monitor.to_string()))
            .collect();
        let _ = self.0.send(Msg::Windows(windows));
    }

    fn pointer(&self, monitor: String) {
        let monitor = Some(monitor).filter(|m| !m.is_empty());
        let _ = self.0.send(Msg::Pointer(monitor));
    }
}

/// Holding this keeps the single-instance name.
pub struct Instance(Connection);

/// `Ok(None)` means another instance already runs.
pub fn claim_instance(events: Events) -> Result<Option<Instance>, String> {
    let connection = Connection::session().map_err(|e| format!("no D-Bus session: {e}"))?;
    connection
        .object_server()
        .at(PATH, Service(events))
        .map_err(|e| e.to_string())?;
    match connection.request_name_with_flags(SERVICE, RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner) => Ok(Some(Instance(connection))),
        Ok(_) | Err(zbus::Error::NameTaken) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub fn send_to_running(request: Request) -> Result<(), String> {
    let method = match request {
        Request::ShowSettings => "ShowSettings",
        Request::TogglePause => "TogglePause",
        Request::Quit => "Quit",
    };
    Connection::session()
        .and_then(|c| c.call_method(Some(SERVICE), PATH, Some(SERVICE), method, &()))
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Ask the app to quit when the display server goes away, as at logout. Left running, it would
/// hold the instance name and block the start at the next login.
pub fn quit_with_display(events: Events) {
    std::thread::spawn(move || {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").filter(|v| !v.is_empty());
        if let Some(name) = wayland {
            let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default();
            // An absolute name replaces the directory, as Wayland specifies.
            let path = std::path::PathBuf::from(runtime).join(name);
            let Ok(mut socket) = std::os::unix::net::UnixStream::connect(path) else {
                return;
            };
            // Nothing is sent to a client that asks for nothing, so this returns at the end.
            let _ = std::io::copy(&mut socket, &mut std::io::sink());
        } else {
            use x11rb::connection::Connection;
            let Ok((display, _)) = x11rb::connect(None) else {
                return;
            };
            while display.wait_for_event().is_ok() {}
        }
        let _ = events.send(Msg::Request(Request::Quit));
    });
}

fn detect() -> &'static str {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if !set("WAYLAND_DISPLAY") {
        "x11"
    } else if desktop.contains("KDE") {
        "kde"
    } else if desktop.contains("GNOME") {
        "gnome"
    } else if set("HYPRLAND_INSTANCE_SIGNATURE") {
        "hyprland"
    } else if set("SWAYSOCK") {
        "sway"
    } else {
        "unknown"
    }
}

pub fn start(events: Events, instance: &Instance) -> Result<Box<dyn Backend>, String> {
    let forced = std::env::var("VOIDSIDE_BACKEND").ok();
    match forced.as_deref().unwrap_or_else(|| detect()) {
        "kde" => kde::start(events, &instance.0),
        "gnome" => gnome::start(events, &instance.0),
        "hyprland" => hyprland::start(events),
        "sway" => sway::start(events),
        "x11" => x11::start(events),
        other => Err(format!("This desktop is not supported yet ({other}).")),
    }
}
