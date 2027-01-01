//! The seam between the desktop and the state machine.

use std::sync::mpsc::Sender;

use crate::{app::Msg, brightness::Brightness, dimmer::SetDim};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::{claim_instance, quit_with_display, send_to_running, start};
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

/// Rectangles `(x, y, width, height)` that spell `number` in seven-segment digits, centred on a
/// screen of the given size. Overlays fill them in white, so no backend needs a font.
pub(crate) fn digit_rects(number: u32, width: i32, height: i32) -> Vec<(i32, i32, i32, i32)> {
    // Bits: top, top right, bottom right, bottom, bottom left, top left, middle.
    const DIGITS: [u8; 10] = [0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x07, 0x7f, 0x6f];
    let tall = (height / 3).max(14);
    let (wide, thick) = (tall / 2, (tall / 9).max(2));
    let (half, gap) = (tall / 2, thick * 2);
    let digits: Vec<usize> = number
        .to_string()
        .bytes()
        .map(|b| usize::from(b - b'0'))
        .collect();
    let count = digits.len() as i32;
    let mut x = (width - count * wide - (count - 1) * gap) / 2;
    let y = (height - tall) / 2;
    let mut rects = Vec::new();
    for digit in digits {
        let segments = [
            (0, 0, wide, thick),
            (wide - thick, 0, thick, half),
            (wide - thick, half, thick, tall - half),
            (0, tall - thick, wide, thick),
            (0, half, thick, tall - half),
            (0, 0, thick, half),
            (0, half - thick / 2, wide, thick),
        ];
        for (bit, (dx, dy, w, h)) in segments.into_iter().enumerate() {
            if DIGITS[digit] & (1 << bit) != 0 {
                rects.push((x + dx, y + dy, w, h));
            }
        }
        x += wide + gap;
    }
    rects
}

#[cfg(test)]
mod tests {
    #[test]
    fn digits_are_centred_and_on_screen() {
        assert_eq!(super::digit_rects(1, 1920, 1080).len(), 2);
        let rects = super::digit_rects(10, 1920, 1080);
        assert_eq!(rects.len(), 8);
        let left = rects.iter().map(|r| r.0).min().unwrap();
        let right = rects.iter().map(|r| r.0 + r.2).max().unwrap();
        assert!(left > 0 && (left - (1920 - right)).abs() <= 400);
        assert!(rects.iter().all(|r| r.1 >= 0 && r.1 + r.3 <= 1080));
    }
}
