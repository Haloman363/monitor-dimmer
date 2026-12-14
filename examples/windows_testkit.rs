//! Test helper for the Windows backend (tests/e2e/windows.sh).
//!   windows_testkit state                        monitors, foreground window, overlays
//!   windows_testkit window <monitor> <fullscreen|normal> <seconds>
//!   windows_testkit pointer <x> <y>

#[cfg(windows)]
mod windows {
    use std::{
        ptr::{null, null_mut},
        time::{Duration, Instant},
    };

    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::Gdi::{
            EnumDisplayMonitors, GetStockObject, HDC, HMONITOR, UpdateWindow, WHITE_BRUSH,
        },
        UI::{HiDpi::*, WindowsAndMessaging::*},
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    unsafe extern "system" fn monitor(_: HMONITOR, _: HDC, r: *mut RECT, out: LPARAM) -> i32 {
        unsafe { (*(out as *mut Vec<RECT>)).push(*r) };
        1
    }

    fn monitors() -> Vec<RECT> {
        let mut out: Vec<RECT> = Vec::new();
        unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(monitor),
                &mut out as *mut _ as LPARAM,
            )
        };
        out.sort_by_key(|r| (r.left, r.top));
        out
    }

    unsafe extern "system" fn overlay(window: HWND, count: LPARAM) -> i32 {
        unsafe {
            let mut class = [0u16; 64];
            let n = GetClassNameW(window, class.as_mut_ptr(), 64) as usize;
            if String::from_utf16_lossy(&class[..n]) == "VoidsideOverlay" {
                *(count as *mut u32) += 1;
                let mut r = RECT::default();
                GetWindowRect(window, &mut r);
                let (mut alpha, mut key, mut flags) = (0u8, 0, 0);
                GetLayeredWindowAttributes(window, &mut key, &mut alpha, &mut flags);
                let ex = GetWindowLongW(window, GWL_EXSTYLE) as u32;
                let wanted = WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW;
                println!(
                    "overlay {},{} {}x{} alpha={alpha} visible={} styles={}",
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    IsWindowVisible(window),
                    if ex & wanted == wanted { "ok" } else { "WRONG" },
                );
            }
        }
        1
    }

    fn state() {
        for r in monitors() {
            println!(
                "monitor {},{} {}x{}",
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top
            );
        }
        let mut count = 0u32;
        unsafe { EnumWindows(Some(overlay), &mut count as *mut _ as LPARAM) };
        println!("overlays {count}");
    }

    fn window(index: usize, fullscreen: bool, seconds: u64) {
        let m = monitors()[index];
        let class = wide("STATIC");
        let (x, y, w, h, style) = if fullscreen {
            (m.left, m.top, m.right - m.left, m.bottom - m.top, WS_POPUP)
        } else {
            (m.left + 50, m.top + 50, 400, 300, WS_OVERLAPPEDWINDOW)
        };
        unsafe {
            let window = CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                style | WS_VISIBLE,
                x,
                y,
                w,
                h,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            SetClassLongPtrW(
                window,
                GCLP_HBRBACKGROUND,
                GetStockObject(WHITE_BRUSH) as isize,
            );
            SetForegroundWindow(window);
            UpdateWindow(window);
            let end = Instant::now() + Duration::from_secs(seconds);
            let mut msg: MSG = std::mem::zeroed();
            while Instant::now() < end {
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            DestroyWindow(window);
        }
    }

    pub fn main() {
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let args: Vec<String> = std::env::args().skip(1).collect();
        let number = |i: usize| args[i].parse::<i32>().expect("a number");
        match args.first().map(String::as_str) {
            Some("state") => state(),
            Some("window") => window(
                number(1) as usize,
                args[2] == "fullscreen",
                number(3) as u64,
            ),
            Some("pointer") => unsafe {
                SetCursorPos(number(1), number(2));
            },
            _ => eprintln!("usage: state | window <monitor> <mode> <seconds> | pointer <x> <y>"),
        }
    }
}

fn main() {
    #[cfg(windows)]
    windows::main();
}
