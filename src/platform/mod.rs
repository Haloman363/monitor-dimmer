//! The seam between the desktop and the state machine.

use std::sync::mpsc::Sender;

use crate::{app::Msg, brightness::Brightness, dimmer::SetDim};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::{claim_instance, send_to_running, start, wait_for_tray};
#[cfg(windows)]
pub use windows::{claim_instance, send_to_running, start, wait_for_tray};

/// A running desktop backend. It reports by sending `Msg`s; dropping it removes every overlay.
pub trait Backend: Send {
    /// Fade the monitor's overlay to `level` (0.0 removes it).
    fn set_dim(&self, change: &SetDim);

    /// Real backlight control, if this desktop can do it.
    fn brightness(&self) -> Option<Box<dyn Brightness>>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    /// Connector name on Linux (`DP-1`), device name on Windows (`\\.\DISPLAY1`).
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// What a second launch can ask the running one to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Request {
    ShowSettings,
    TogglePause,
    Quit,
}

pub(crate) type Events = Sender<Msg>;
