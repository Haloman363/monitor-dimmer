//! KDE Plasma: a KWin script reports focus and pointer; layer-shell draws the overlays.

use zbus::blocking::Connection;

use super::{ddcutil::Ddcutil, overlay::Overlay};
use crate::{
    brightness::Brightness,
    dimmer::SetDim,
    platform::{Backend, Events},
};

const SCRIPT: &str = include_str!("kwin.js");
const NAME: &str = "voidside";

struct Kde {
    overlay: Overlay,
    connection: Connection,
    script: std::path::PathBuf,
}

pub fn start(events: Events, connection: &Connection) -> Result<Box<dyn Backend>, String> {
    let overlay = Overlay::start(events)?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let script = std::path::PathBuf::from(runtime).join("voidside-kwin.js");
    std::fs::write(&script, SCRIPT).map_err(|e| e.to_string())?;
    let kde = Kde {
        overlay,
        connection: connection.clone(),
        script,
    };
    // ponytail: a KWin restart drops the script; watch org.kde.KWin's name owner if that bites.
    kde.load()
        .map_err(|e| format!("Could not load the KWin script: {e}"))?;
    Ok(Box::new(kde))
}

impl Kde {
    fn call<B>(&self, method: &str, body: &B) -> zbus::Result<()>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        self.connection
            .call_method(
                Some("org.kde.KWin"),
                "/Scripting",
                Some("org.kde.kwin.Scripting"),
                method,
                body,
            )
            .map(drop)
    }

    fn load(&self) -> zbus::Result<()> {
        self.call("unloadScript", &(NAME,))?; // left over from a crash
        let path = self.script.to_string_lossy();
        self.call("loadScript", &(path.as_ref(), NAME))?;
        self.call("start", &())
    }
}

impl Backend for Kde {
    fn set_dim(&self, change: &SetDim) {
        self.overlay.set(change);
    }

    fn brightness(&self) -> Option<Box<dyn Brightness>> {
        Ddcutil::detect().map(|d| Box::new(d) as _)
    }
}

impl Drop for Kde {
    fn drop(&mut self) {
        let _ = self.call("unloadScript", &(NAME,));
        let _ = std::fs::remove_file(&self.script);
    }
}
