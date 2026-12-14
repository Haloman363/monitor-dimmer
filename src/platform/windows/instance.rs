//! Single instance (named mutex), and requests from a second launch (a hidden window).

use std::{
    cell::OnceCell,
    ptr::{null, null_mut},
    sync::mpsc,
    thread::JoinHandle,
    time::Duration,
};

use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
    },
    System::Threading::{CreateMutexW, GetCurrentThreadId, OpenMutexW},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        WindowsAndMessaging::{
            AllowSetForegroundWindow, DefWindowProcW, DestroyWindow, FindWindowW,
            GetWindowThreadProcessId, PostMessageW, PostThreadMessageW, WM_APP, WM_CLOSE,
            WM_ENDSESSION, WM_QUIT, WS_EX_TOOLWINDOW,
        },
    },
};

use super::{create_window, message_loop, wide};
use crate::{
    app::Msg,
    platform::{Events, Request},
};

const MUTEX: &str = "Local\\dev.voidside.App";
const WINDOW_CLASS: &str = "VoidsideControl";
const SYNCHRONIZE: u32 = 0x0010_0000;

fn code(request: Request) -> u32 {
    WM_APP
        + match request {
            Request::ShowSettings => 0,
            Request::TogglePause => 1,
            Request::Quit => 2,
        }
}

fn request(code_: u32) -> Option<Request> {
    [Request::ShowSettings, Request::TogglePause, Request::Quit]
        .into_iter()
        .find(|&r| code(r) == code_)
}

thread_local! {
    static EVENTS: OnceCell<Events> = const { OnceCell::new() };
}

fn send(request: Request) {
    EVENTS.with(|events| {
        if let Some(events) = events.get() {
            let _ = events.send(Msg::Request(request));
        }
    });
}

unsafe extern "system" fn control(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(request) = request(msg) {
        send(request);
        return 0;
    }
    match msg {
        // `taskkill` without /F: quit properly.
        WM_CLOSE => {
            send(Request::Quit);
            0
        }
        // Logging off: the process dies when this returns, so give the restore a moment.
        WM_ENDSESSION if wparam != 0 => {
            send(Request::Quit);
            std::thread::sleep(Duration::from_secs(3));
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Holding this keeps the single-instance mutex and the request window.
pub struct Instance {
    mutex: HANDLE,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            CloseHandle(self.mutex);
        }
    }
}

/// `Ok(None)` means another instance already runs.
pub fn claim_instance(events: Events) -> Result<Option<Instance>, String> {
    // Before any window or monitor query. Fails only if already set.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    let name = wide(MUTEX);
    let (mutex, exists) = unsafe {
        let mutex = CreateMutexW(null(), 0, name.as_ptr());
        (mutex, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    if mutex.is_null() {
        return Err(format!(
            "cannot create the instance mutex: {}",
            std::io::Error::last_os_error()
        ));
    }
    if exists {
        unsafe { CloseHandle(mutex) };
        return Ok(None);
    }

    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        EVENTS.with(|cell| drop(cell.set(events)));
        let window = create_window(WINDOW_CLASS, Some(control), null_mut(), WS_EX_TOOLWINDOW);
        let _ = ready_tx.send((!window.is_null()).then(|| unsafe { GetCurrentThreadId() }));
        if !window.is_null() {
            message_loop(|_| true);
            unsafe { DestroyWindow(window) };
        }
    });
    let thread_id = ready_rx
        .recv()
        .ok()
        .flatten()
        .ok_or("cannot create the request window")?;
    Ok(Some(Instance {
        mutex,
        thread_id,
        thread: Some(thread),
    }))
}

fn find_window(class: &str) -> HWND {
    let class = wide(class);
    unsafe { FindWindowW(class.as_ptr(), null()) }
}

fn mutex_exists() -> bool {
    let name = wide(MUTEX);
    unsafe {
        let mutex = OpenMutexW(SYNCHRONIZE, 0, name.as_ptr());
        if !mutex.is_null() {
            CloseHandle(mutex);
        }
        !mutex.is_null()
    }
}

pub fn send_to_running(request: Request) -> Result<(), String> {
    let mut window = find_window(WINDOW_CLASS);
    // The other instance may have the mutex but not yet its window.
    for _ in 0..40 {
        if !window.is_null() || !mutex_exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        window = find_window(WINDOW_CLASS);
    }
    if window.is_null() {
        return Err("no running instance found".into());
    }
    unsafe {
        // Let the settings window it opens come to the front.
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        AllowSetForegroundWindow(process);
        if PostMessageW(window, code(request), 0, 0) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}

/// Give the taskbar up to 30 seconds to appear.
pub fn wait_for_tray(_instance: &Instance) {
    for _ in 0..60 {
        if !find_window("Shell_TrayWnd").is_null() {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_survive_the_trip_through_a_window_message() {
        for r in [Request::ShowSettings, Request::TogglePause, Request::Quit] {
            assert_eq!(request(code(r)), Some(r));
        }
        assert_eq!(request(WM_CLOSE), None);
    }
}
