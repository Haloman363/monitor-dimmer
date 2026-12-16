//! Click-through, topmost, never-focused black windows. One per dimmed monitor.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        BLACK_BRUSH, BeginPaint, EndPaint, FillRect, GetStockObject, InvalidateRect, PAINTSTRUCT,
        WHITE_BRUSH,
    },
    UI::WindowsAndMessaging::{
        DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect, GetWindowLongPtrW,
        HTTRANSPARENT, HWND_TOPMOST, LWA_ALPHA, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow,
        WM_NCHITTEST, WM_PAINT, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_EX_TRANSPARENT,
    },
};

use super::{create_window, detect::Monitor};
use crate::{
    dimmer::SetDim,
    platform::{MonitorInfo, digit_rects},
};

const CLASS: &str = "VoidsideOverlay";

unsafe extern "system" fn procedure(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCHITTEST {
        return HTTRANSPARENT as LRESULT;
    }
    if msg == WM_PAINT {
        unsafe { paint(hwnd) };
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// The class brush has already painted the window black; add the number, if it has one.
unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut paint: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut paint);
        let number = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32;
        let mut area: RECT = std::mem::zeroed();
        if number > 0 && GetClientRect(hwnd, &mut area) != 0 {
            let white = GetStockObject(WHITE_BRUSH);
            for (x, y, w, h) in digit_rects(number, area.right, area.bottom) {
                let segment = RECT {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                };
                FillRect(dc, &segment, white);
            }
        }
        EndPaint(hwnd, &paint);
    }
}

struct Surface {
    window: HWND,
    from: f32,
    to: f32,
    started: Instant,
    fade: Duration,
}

impl Surface {
    fn level(&self) -> f32 {
        fade_level(self.from, self.to, self.started.elapsed(), self.fade)
    }

    fn cover(&self, m: &MonitorInfo) {
        unsafe {
            SetWindowPos(
                self.window,
                HWND_TOPMOST,
                m.x,
                m.y,
                m.width,
                m.height,
                SWP_NOACTIVATE,
            );
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.window) };
    }
}

fn fade_level(from: f32, to: f32, elapsed: Duration, fade: Duration) -> f32 {
    if elapsed >= fade {
        return to;
    }
    from + (to - from) * (elapsed.as_secs_f32() / fade.as_secs_f32())
}

/// Must stay on one thread: windows belong to the thread that made them.
#[derive(Default)]
pub struct Overlays {
    surfaces: HashMap<String, Surface>,
    fading: bool,
}

impl Overlays {
    pub fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }

    pub fn fading(&self) -> bool {
        self.fading
    }

    /// Start a fade. Call `animate` afterwards.
    pub fn dim(&mut self, monitors: &[Monitor], change: SetDim) {
        if !self.surfaces.contains_key(&change.monitor) {
            if change.level <= 0.0 {
                return;
            }
            let Some(monitor) = monitors.iter().find(|m| m.info.name == change.monitor) else {
                return;
            };
            let window = create_window(
                CLASS,
                Some(procedure),
                unsafe { GetStockObject(BLACK_BRUSH) },
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW,
            );
            if window.is_null() {
                eprintln!(
                    "voidside: cannot create an overlay: {}",
                    std::io::Error::last_os_error()
                );
                return;
            }
            let surface = Surface {
                window,
                from: 0.0,
                to: 0.0,
                started: Instant::now(),
                fade: Duration::ZERO,
            };
            // Transparent before it is shown, so there is no black flash.
            unsafe { SetLayeredWindowAttributes(window, 0, 0, LWA_ALPHA) };
            surface.cover(&monitor.info);
            unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
            self.surfaces.insert(change.monitor.clone(), surface);
        }
        if let Some(surface) = self.surfaces.get_mut(&change.monitor) {
            surface.from = surface.level();
            surface.to = change.level.clamp(0.0, 1.0);
            surface.started = Instant::now();
            surface.fade = change.fade;
            unsafe {
                let number = change.label.unwrap_or(0) as isize;
                SetWindowLongPtrW(surface.window, GWLP_USERDATA, number);
                InvalidateRect(surface.window, std::ptr::null(), 1);
            }
        }
    }

    /// Show every surface at its current level.
    pub fn animate(&mut self) {
        let mut fading = false;
        // Destroyed, not hidden: an idle overlay must cost the compositor nothing.
        self.surfaces.retain(|_, surface| {
            let level = surface.level();
            if level != surface.to {
                fading = true;
            } else if level == 0.0 {
                return false;
            }
            let alpha = (level * 255.0).round() as u8;
            unsafe { SetLayeredWindowAttributes(surface.window, 0, alpha, LWA_ALPHA) };
            true
        });
        self.fading = fading;
    }

    /// Drop overlays of unplugged monitors and fit the rest to their new places.
    pub fn sync(&mut self, monitors: &[Monitor]) {
        self.surfaces.retain(|name, surface| {
            let monitor = monitors.iter().find(|m| m.info.name == *name);
            if let Some(monitor) = monitor {
                surface.cover(&monitor.info);
            }
            monitor.is_some()
        });
    }

    /// Other topmost windows, such as the taskbar, can climb above ours.
    pub fn raise(&self) {
        for surface in self.surfaces.values() {
            unsafe {
                SetWindowPos(
                    surface.window,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_linearly_and_stops_at_the_target() {
        let ms = Duration::from_millis;
        assert_eq!(fade_level(0.0, 0.8, ms(100), ms(400)), 0.2);
        assert_eq!(fade_level(0.8, 0.0, ms(500), ms(150)), 0.0);
        assert_eq!(fade_level(0.0, 0.7, ms(0), ms(0)), 0.7);
    }
}
