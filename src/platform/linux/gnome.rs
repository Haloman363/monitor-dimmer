//! GNOME: a Shell extension reports monitors, focus and pointer, and draws the overlays.
//!
//! The extension calls `Focus` and `Pointer` on the app's service and `Monitors` on the object
//! here; the app answers with `Dim` signals.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures_lite::future::block_on;
use zbus::{blocking::Connection, zvariant::OwnedValue};

use super::ddcutil::Ddcutil;
use crate::{
    app::Msg,
    brightness::Brightness,
    dimmer::SetDim,
    platform::{Backend, Events, MonitorInfo},
};

const UUID: &str = "voidside@voidside.dev";
const FILES: [(&str, &str); 2] = [
    (
        "metadata.json",
        include_str!("../../../gnome-extension/voidside@voidside.dev/metadata.json"),
    ),
    (
        "extension.js",
        include_str!("../../../gnome-extension/voidside@voidside.dev/extension.js"),
    ),
];
const PATH: &str = "/dev/voidside/App/Gnome";
const IFACE: &str = "dev.voidside.Gnome";
/// How long a running extension gets to answer.
const HELLO: Duration = Duration::from_secs(5);

/// Levels asked for, kept to repeat to an extension that starts or restarts later.
type Levels = Arc<Mutex<BTreeMap<String, f64>>>;

struct Object {
    events: Events,
    levels: Levels,
    seen: Arc<AtomicBool>,
}

#[zbus::interface(name = "dev.voidside.Gnome")]
impl Object {
    /// Name, x, y, width, height of every monitor.
    fn monitors(
        &self,
        monitors: Vec<(String, i32, i32, i32, i32)>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) {
        if !self.seen.swap(true, Ordering::Relaxed) {
            // Clears the "not active" warning if the extension was only late.
            let _ = self.events.send(Msg::Recovered);
        }
        let monitors = monitors
            .into_iter()
            .map(|(name, x, y, width, height)| MonitorInfo {
                name,
                x,
                y,
                width,
                height,
            })
            .collect();
        let _ = self.events.send(Msg::Monitors(monitors));
        // Held while sending, so a newer level cannot be overtaken by an older one.
        let levels = self.levels.lock().unwrap_or_else(|e| e.into_inner());
        for (monitor, level) in levels.iter() {
            let body = (monitor, level, 0u32);
            let _ = block_on(connection.emit_signal(None::<&str>, PATH, IFACE, "Dim", &body));
        }
    }
}

struct Gnome {
    connection: Connection,
    levels: Levels,
}

pub fn start(events: Events, connection: &Connection) -> Result<Box<dyn Backend>, String> {
    let levels = Levels::default();
    let seen = Arc::new(AtomicBool::new(false));
    let object = Object {
        events: events.clone(),
        levels: levels.clone(),
        seen: seen.clone(),
    };
    connection
        .object_server()
        .at(PATH, object)
        .map_err(|e| e.to_string())?;

    let data = directories::BaseDirs::new().ok_or("no home directory")?;
    let dir = data.data_dir().join("gnome-shell/extensions").join(UUID);
    install(&dir).map_err(|e| format!("Could not install the GNOME extension: {e}"))?;

    // An extension that was already running has seen the app's name, perhaps before the
    // object above existed. Ask it to report again.
    connection
        .emit_signal(None::<&str>, PATH, IFACE, "Refresh", &())
        .map_err(|e| e.to_string())?;

    let bus = connection.clone();
    std::thread::spawn(move || {
        std::thread::sleep(HELLO);
        if !seen.load(Ordering::Relaxed) {
            let _ = events.send(Msg::Problem(why_silent(&bus)));
        }
    });

    Ok(Box::new(Gnome {
        connection: connection.clone(),
        levels,
    }))
}

/// Write the extension where GNOME Shell looks for it, if missing or different.
fn install(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for (name, content) in FILES {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(content) {
            std::fs::write(path, content)?;
        }
    }
    Ok(())
}

fn why_silent(connection: &Connection) -> String {
    let info = connection
        .call_method(
            Some("org.gnome.Shell"),
            "/org/gnome/Shell",
            Some("org.gnome.Shell.Extensions"),
            "GetExtensionInfo",
            &(UUID,),
        )
        .and_then(|reply| {
            reply
                .body()
                .deserialize::<std::collections::HashMap<String, OwnedValue>>()
        })
        .unwrap_or_default();
    let state = info.get("state").and_then(|v| f64::try_from(v).ok());
    let error = info
        .get("error")
        .and_then(|v| <&str>::try_from(v).ok())
        .unwrap_or_default();
    explain(state.map(|s| s as u32), error)
}

/// `state` is GNOME Shell's `ExtensionState`, absent when it does not know the extension.
fn explain(state: Option<u32>, error: &str) -> String {
    let enable = format!("run `gnome-extensions enable {UUID}`");
    match state {
        None => format!(
            "GNOME has not loaded Voidside's extension yet, so nothing dims. \
             Log out and back in, then {enable}."
        ),
        Some(3) => format!("Voidside's GNOME extension failed, so nothing dims: {error}"),
        Some(4) => "Voidside's GNOME extension does not support this GNOME version, \
                    so nothing dims."
            .into(),
        _ => format!(
            "Voidside's GNOME extension is not active, so nothing dims. \
             Turn on extensions and {enable}."
        ),
    }
}

impl Gnome {
    fn emit(&self, monitor: &str, level: f64, ms: u32) {
        let body = (monitor, level, ms);
        if let Err(e) = self
            .connection
            .emit_signal(None::<&str>, PATH, IFACE, "Dim", &body)
        {
            eprintln!("voidside: cannot reach the GNOME extension: {e}");
        }
    }
}

impl Backend for Gnome {
    fn set_dim(&self, change: &SetDim) {
        let level = f64::from(change.level);
        let ms = u32::try_from(change.fade.as_millis()).unwrap_or(u32::MAX);
        let mut levels = self.levels.lock().unwrap_or_else(|e| e.into_inner());
        if level > 0.0 {
            levels.insert(change.monitor.clone(), level);
        } else {
            levels.remove(&change.monitor);
        }
        self.emit(&change.monitor, level, ms);
        let body = (change.monitor.as_str(), change.label.unwrap_or(0));
        if let Err(e) = self
            .connection
            .emit_signal(None::<&str>, PATH, IFACE, "Label", &body)
        {
            eprintln!("voidside: cannot reach the GNOME extension: {e}");
        }
    }

    fn brightness(&self) -> Option<Box<dyn Brightness>> {
        Ddcutil::detect().map(|d| Box::new(d) as _)
    }
}

impl Drop for Gnome {
    fn drop(&mut self) {
        let levels = self.levels.lock().unwrap_or_else(|e| e.into_inner());
        for monitor in levels.keys() {
            self.emit(monitor, 0.0, 0);
        }
        let _ = self.connection.object_server().remove::<Object, _>(PATH);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_and_updates_the_extension() {
        let dir = std::env::temp_dir().join(format!("voidside-ext-{}", std::process::id()));
        install(&dir).unwrap();
        std::fs::write(dir.join("extension.js"), "old").unwrap();
        install(&dir).unwrap();
        for (name, content) in FILES {
            assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), content);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn explains_each_state() {
        assert!(explain(None, "").contains("Log out"));
        assert!(explain(Some(2), "").contains("not active"));
        assert!(explain(Some(3), "boom").contains("boom"));
        assert!(explain(Some(4), "").contains("version"));
    }
}
