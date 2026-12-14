//! Windows 10/11: WinEvent hooks and polling report focus and pointer; layered windows dim.
//!
//! No input hooks and no injection: everything here only reads window and cursor state.

mod ddc;
mod detect;
mod instance;
mod overlay;

use std::{
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, Sender},
    thread::JoinHandle,
};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
            EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, GetMessageW, KillTimer, MSG,
            PostThreadMessageW, RegisterClassW, SetTimer, WINEVENT_OUTOFCONTEXT, WM_APP,
            WM_DISPLAYCHANGE, WM_TIMER, WNDCLASSW, WNDPROC, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    },
};

pub use instance::{Instance, claim_instance, send_to_running, wait_for_tray};

use super::{Backend, Events, MonitorInfo};
use crate::{app::Msg, brightness::Brightness, dimmer::SetDim};

/// Thread messages of the backend thread.
const COMMAND: u32 = WM_APP;
const FOCUS: u32 = WM_APP + 1;
const MONITORS: u32 = WM_APP + 2;

/// Timer ids. The slow poll catches what no event reports, such as a game toggling fullscreen.
const POLL: usize = 1;
const CURSOR: usize = 2;
const FADE: usize = 3;
const POLL_MS: u32 = 250;
const CURSOR_MS: u32 = 50;
const FADE_MS: u32 = 15;

enum Command {
    Dim(SetDim),
    Quit,
}

struct Windows {
    tx: Sender<Command>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Windows {
    fn send(&self, command: Command) {
        if self.tx.send(command).is_ok() {
            unsafe { PostThreadMessageW(self.thread_id, COMMAND, 0, 0) };
        }
    }
}

impl Backend for Windows {
    fn set_dim(&self, change: &SetDim) {
        self.send(Command::Dim(SetDim {
            monitor: change.monitor.clone(),
            level: change.level,
            fade: change.fade,
        }));
    }

    fn brightness(&self) -> Option<Box<dyn Brightness>> {
        Some(Box::new(ddc::Ddc))
    }
}

impl Drop for Windows {
    fn drop(&mut self) {
        self.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn start(events: Events, _instance: &Instance) -> Result<Box<dyn Backend>, String> {
    let (tx, rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = std::thread::spawn(move || run(events, rx, ready_tx));
    let thread_id = ready_rx
        .recv()
        .map_err(|_| "the window thread stopped".to_string())??;
    Ok(Box::new(Windows {
        tx,
        thread_id,
        thread: Some(thread),
    }))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// A top-level popup of its own class, not yet shown. Null on failure.
fn create_window(
    class: &str,
    procedure: WNDPROC,
    brush: windows_sys::Win32::Graphics::Gdi::HBRUSH,
    ex_style: u32,
) -> HWND {
    let class = wide(class);
    unsafe {
        let module = GetModuleHandleW(null());
        let definition = WNDCLASSW {
            lpfnWndProc: procedure,
            hInstance: module,
            hbrBackground: brush,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&definition); // fails harmlessly the second time
        CreateWindowExW(
            ex_style,
            class.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            module,
            null(),
        )
    }
}

/// Runs `GetMessageW` until `WM_QUIT`, an error, or `handle` returns false.
fn message_loop(mut handle: impl FnMut(&MSG) -> bool) {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if !handle(&msg) {
                break;
            }
            DispatchMessageW(&msg);
        }
    }
}

/// Display changes are sent to top-level windows, not posted: forward them to the loop.
unsafe extern "system" fn listener(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == WM_DISPLAYCHANGE {
            PostThreadMessageW(GetCurrentThreadId(), MONITORS, 0, 0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// Out-of-context hook: runs on our own thread, from inside `GetMessageW`.
unsafe extern "system" fn on_window_event(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    unsafe { PostThreadMessageW(GetCurrentThreadId(), FOCUS, 0, 0) };
}

/// What has been reported, so only changes are sent.
struct Watch {
    events: Events,
    monitors: Vec<detect::Monitor>,
    focus: Option<detect::Focus>,
    pointer: Option<Option<String>>,
}

impl Watch {
    fn infos(&self) -> Vec<MonitorInfo> {
        self.monitors.iter().map(|m| m.info.clone()).collect()
    }

    fn monitors(&mut self) {
        let old = self.infos();
        self.monitors = detect::monitors(); // handles can change even if nothing else does
        if self.infos() != old {
            self.focus = None;
            self.pointer = None;
            let _ = self.events.send(Msg::Monitors(self.infos()));
        }
    }

    fn focus(&mut self) {
        let Some(focus) = detect::foreground(&self.monitors) else {
            return; // nothing has the focus for a moment while it moves
        };
        if self.focus.as_ref() == Some(&focus) {
            return;
        }
        if focus.fullscreen {
            self.pointer(); // the pointer was not watched until now
        }
        self.focus = Some(focus.clone());
        let _ = self.events.send(Msg::Focus {
            app: focus.app,
            monitor: focus.monitor,
            fullscreen: focus.fullscreen,
        });
    }

    fn pointer(&mut self) {
        let monitor = detect::pointer(&self.monitors);
        if self.pointer.as_ref() != Some(&monitor) {
            self.pointer = Some(monitor.clone());
            let _ = self.events.send(Msg::Pointer(monitor));
        }
    }

    fn fullscreen(&self) -> bool {
        self.focus.as_ref().is_some_and(|f| f.fullscreen)
    }
}

fn run(events: Events, commands: Receiver<Command>, ready: Sender<Result<u32, String>>) {
    let window = create_window(
        "VoidsideListener",
        Some(listener),
        null_mut(),
        WS_EX_TOOLWINDOW,
    );
    if window.is_null() {
        let error = std::io::Error::last_os_error();
        let _ = ready.send(Err(format!("cannot create a window: {error}")));
        return;
    }
    let hook = |first, last| unsafe {
        SetWinEventHook(
            first,
            last,
            null_mut(),
            Some(on_window_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    // Foreground through minimize-end; moves and resizes are left to the slow poll, because
    // the location-change event also fires for every cursor movement.
    let hooks = [
        hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        hook(EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZEEND),
    ];
    unsafe { SetTimer(window, POLL, POLL_MS, None) };
    // The window exists, so this thread has a message queue: posting to it works from here on.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));

    let mut watch = Watch {
        events,
        monitors: Vec::new(),
        focus: None,
        pointer: None,
    };
    let mut overlays = overlay::Overlays::default();
    let (mut tracking, mut fading) = (false, false);
    watch.monitors();
    watch.focus();

    message_loop(|msg| {
        match msg.message {
            COMMAND => {
                for command in commands.try_iter() {
                    match command {
                        Command::Dim(change) => overlays.dim(&watch.monitors, change),
                        Command::Quit => return false,
                    }
                }
                overlays.animate();
            }
            FOCUS => watch.focus(),
            MONITORS => {
                watch.monitors();
                overlays.sync(&watch.monitors);
                watch.focus();
            }
            WM_TIMER => match msg.wParam {
                POLL => {
                    watch.focus();
                    overlays.raise();
                }
                CURSOR => watch.pointer(),
                FADE => overlays.animate(),
                _ => {}
            },
            _ => {}
        }
        // Fast timers run only while there is something for them to do.
        let timer = |id, period, on: bool, running: &mut bool| {
            if on != *running {
                *running = on;
                unsafe {
                    if on {
                        SetTimer(window, id, period, None);
                    } else {
                        KillTimer(window, id);
                    }
                }
            }
        };
        let needs_pointer = watch.fullscreen() || !overlays.is_empty();
        timer(CURSOR, CURSOR_MS, needs_pointer, &mut tracking);
        timer(FADE, FADE_MS, overlays.fading(), &mut fading);
        true
    });

    drop(overlays);
    for hook in hooks {
        unsafe { UnhookWinEvent(hook) };
    }
    unsafe { DestroyWindow(window) };
}
