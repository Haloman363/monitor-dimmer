//! Monitors, the foreground window and the cursor. Read-only queries.

use std::ptr::{null, null_mut};

use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT},
    Graphics::Gdi::{
        ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
        MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFOEXW, MonitorFromPoint,
        MonitorFromWindow,
    },
    System::Threading::{
        GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::{
        EnumChildWindows, GWL_STYLE, GetClassNameW, GetClientRect, GetCursorPos,
        GetForegroundWindow, GetShellWindow, GetWindowLongW, GetWindowThreadProcessId, IsIconic,
        IsZoomed, WS_CAPTION,
    },
};

use crate::platform::MonitorInfo;

pub struct Monitor {
    pub handle: HMONITOR,
    pub info: MonitorInfo,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Focus {
    pub app: String,
    pub monitor: String,
    pub fullscreen: bool,
}

fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

unsafe extern "system" fn collect(handle: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> i32 {
    unsafe {
        let out = &mut *(out as *mut Vec<Monitor>);
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(handle, &mut info.monitorInfo) != 0 {
            let r = info.monitorInfo.rcMonitor;
            out.push(Monitor {
                handle,
                info: MonitorInfo {
                    name: text(&info.szDevice),
                    x: r.left,
                    y: r.top,
                    width: r.right - r.left,
                    height: r.bottom - r.top,
                },
            });
        }
    }
    1
}

/// Left to right, then top to bottom.
pub fn monitors() -> Vec<Monitor> {
    let mut out: Vec<Monitor> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(collect),
            &mut out as *mut _ as LPARAM,
        );
    }
    out.sort_by_key(|m| (m.info.x, m.info.y));
    out
}

fn find(monitors: &[Monitor], handle: HMONITOR) -> Option<&Monitor> {
    monitors.iter().find(|m| m.handle == handle)
}

/// The monitor under the cursor. `None` on the secure desktop, for example.
pub fn pointer(monitors: &[Monitor]) -> Option<String> {
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) == 0 {
            return None;
        }
        let handle = MonitorFromPoint(point, MONITOR_DEFAULTTONULL);
        find(monitors, handle).map(|m| m.info.name.clone())
    }
}

/// The focused window. `None` while there is none.
pub fn foreground(monitors: &[Monitor]) -> Option<Focus> {
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return None;
        }
        let monitor = find(
            monitors,
            MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST),
        )?;
        let class = class_name(window);
        let process = process_of(window, &class);
        let app = exe_name(process);
        // Our own windows, the desktop and the shell end a game but are never one.
        if process == GetCurrentProcessId() || window == GetShellWindow() || is_shell(&class, &app)
        {
            return Some(Focus {
                app: String::new(),
                monitor: monitor.info.name.clone(),
                fullscreen: false,
            });
        }

        let mut client = RECT::default();
        let mut origin = POINT { x: 0, y: 0 };
        let fullscreen = IsIconic(window) == 0
            && GetClientRect(window, &mut client) != 0
            && ClientToScreen(window, &mut origin) != 0
            && is_fullscreen(
                RECT {
                    left: origin.x,
                    top: origin.y,
                    right: origin.x + client.right,
                    bottom: origin.y + client.bottom,
                },
                &monitor.info,
                IsZoomed(window) != 0,
                GetWindowLongW(window, GWL_STYLE) as u32,
            );
        Some(Focus {
            app,
            monitor: monitor.info.name.clone(),
            fullscreen,
        })
    }
}

/// The window's content covers its whole monitor, and it is not merely maximized (which
/// covers everything too when the taskbar hides itself).
fn is_fullscreen(client: RECT, monitor: &MonitorInfo, zoomed: bool, style: u32) -> bool {
    let maximized = zoomed && style & WS_CAPTION == WS_CAPTION;
    !maximized
        && client.left <= monitor.x
        && client.top <= monitor.y
        && client.right >= monitor.x + monitor.width
        && client.bottom >= monitor.y + monitor.height
}

/// Desktop, taskbar, task switcher, Start, search and the lock screen.
fn is_shell(class: &str, exe: &str) -> bool {
    const CLASSES: [&str; 6] = [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "MultitaskingViewFrame",
        "XamlExplorerHostIslandWindow",
    ];
    const PROGRAMS: [&str; 5] = [
        "LockApp.exe",
        "SearchApp.exe",
        "SearchHost.exe",
        "ShellExperienceHost.exe",
        "StartMenuExperienceHost.exe",
    ];
    CLASSES.contains(&class) || PROGRAMS.iter().any(|p| p.eq_ignore_ascii_case(exe))
}

fn class_name(window: HWND) -> String {
    let mut buffer = [0u16; 256];
    unsafe { GetClassNameW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    text(&buffer)
}

/// The process that draws the window. Store apps sit inside a frame owned by another process.
fn process_of(window: HWND, class: &str) -> u32 {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(window, &mut process) };
    if class != "ApplicationFrameWindow" {
        return process;
    }
    unsafe extern "system" fn other(child: HWND, found: LPARAM) -> i32 {
        unsafe {
            let found = &mut *(found as *mut (u32, u32)); // (frame, content)
            let mut process = 0;
            GetWindowThreadProcessId(child, &mut process);
            if process != found.0 {
                found.1 = process;
                return 0;
            }
        }
        1
    }
    let mut found = (process, process);
    unsafe { EnumChildWindows(window, Some(other), &mut found as *mut _ as LPARAM) };
    found.1
}

/// `game.exe`, or empty if the process cannot be queried.
fn exe_name(process: u32) -> String {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
        if handle.is_null() {
            return String::new();
        }
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut length,
        );
        CloseHandle(handle);
        if ok == 0 {
            return String::new();
        }
        file_name(&text(&buffer)).to_owned()
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: MonitorInfo = MonitorInfo {
        name: String::new(),
        x: 1920,
        y: -200,
        width: 2560,
        height: 1440,
    };

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn fullscreen_means_the_content_covers_the_monitor() {
        let whole = rect(1920, -200, 4480, 1240);
        assert!(is_fullscreen(whole, &SECOND, false, 0));
        // A borderless game that also maximized itself.
        assert!(is_fullscreen(whole, &SECOND, true, 0));
        // Maximized over a hidden taskbar, with a title bar of its own drawing.
        assert!(!is_fullscreen(whole, &SECOND, true, WS_CAPTION));
        // A title bar or taskbar is still visible.
        assert!(!is_fullscreen(
            rect(1920, -177, 4480, 1240),
            &SECOND,
            false,
            0
        ));
        assert!(!is_fullscreen(
            rect(1920, -200, 4480, 1200),
            &SECOND,
            false,
            0
        ));
        // Fullscreen on a neighbouring monitor.
        assert!(!is_fullscreen(rect(0, 0, 1920, 1080), &SECOND, false, 0));
    }

    #[test]
    fn knows_the_shell() {
        assert!(is_shell("Progman", "explorer.exe"));
        assert!(is_shell("Windows.UI.Core.CoreWindow", "searchhost.exe"));
        assert!(!is_shell("CabinetWClass", "explorer.exe"));
    }

    #[test]
    fn app_id_is_the_file_name() {
        assert_eq!(file_name(r"C:\Games\Big Game\game.exe"), "game.exe");
    }
}
