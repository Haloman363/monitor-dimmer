//! Tray icon and settings window. The window exists only while it is open, and on Linux the
//! toolkit is not even started until it is first opened.

use std::{
    cell::RefCell,
    sync::mpsc::{Receiver, Sender, TryRecvError},
};

use slint::{CloseRequestResponse, ComponentHandle, ModelRc, SharedString, VecModel};
use voidside::{
    app::{Msg, Status},
    config::{Method, Settings},
    platform::Request,
};

slint::include_modules!();
#[cfg(target_os = "linux")]
use crate::tray::Tray;

/// From the engine: a new status, or `None` to show the settings window.
type Inbox = Receiver<Option<Status>>;

struct Ui {
    events: Sender<Msg>,
    inbox: Inbox,
    status: Status,
    tray: Option<Tray>,
    window: Option<SettingsWindow>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

/// Release the borrow before calling into Slint, which may call back into us.
fn with<T>(f: impl FnOnce(&mut Ui) -> T) -> Option<T> {
    UI.with(|ui| ui.borrow_mut().as_mut().map(f))
}

fn send(msg: Msg) {
    with(|ui| ui.events.send(msg));
}

#[cfg(windows)]
fn tray(_: &Sender<Msg>) -> Result<Option<Tray>, slint::PlatformError> {
    let tray = Tray::new()?;
    tray.on_toggle_pause(|| send(Msg::Request(Request::TogglePause)));
    tray.on_never_dim(|| send(Msg::NeverDimLast));
    tray.on_settings(show);
    tray.on_quit(|| send(Msg::Request(Request::Quit)));
    tray.show()?;
    Ok(Some(tray))
}

#[cfg(target_os = "linux")]
fn tray(events: &Sender<Msg>) -> Result<Option<Tray>, slint::PlatformError> {
    // Dimming works without a tray icon, so go on.
    Ok(Tray::start(events.clone())
        .map_err(|e| eprintln!("voidside: no tray icon: {e}"))
        .ok())
}

/// Create the tray icon. Call on the main thread, then call `run`.
pub fn init(events: Sender<Msg>, inbox: Inbox) -> Result<(), slint::PlatformError> {
    let tray = tray(&events)?;
    UI.set(Some(Ui {
        events,
        inbox,
        status: Status::default(),
        tray,
        window: None,
    }));
    Ok(())
}

/// Runs until the engine ends.
pub fn run() -> Result<(), slint::PlatformError> {
    // No toolkit yet: wait here until someone wants the window.
    #[cfg(target_os = "linux")]
    loop {
        match UI.with(|ui| ui.borrow().as_ref().map(|ui| ui.inbox.recv())) {
            Some(Ok(Some(status))) => update(status),
            Some(Ok(None)) => match start_toolkit() {
                Ok(()) => {
                    show();
                    break;
                }
                Err(e) => eprintln!("voidside: cannot open settings: {e}"),
            },
            _ => return Ok(()),
        }
    }
    let _ = slint::invoke_from_event_loop(drain); // whatever came in before the loop could be woken
    slint::run_event_loop_until_quit()
}

#[cfg(target_os = "linux")]
fn start_toolkit() -> Result<(), slint::PlatformError> {
    slint::BackendSelector::new().select()?;
    // Before any window exists: the desktop finds our icon by it.
    slint::set_xdg_app_id("dev.voidside.App")
}

/// Handle everything the engine has sent. Runs in the event loop.
pub fn drain() {
    while let Some(next) = with(|ui| ui.inbox.try_recv()) {
        match next {
            Ok(Some(status)) => update(status),
            Ok(None) => show(),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                let _ = slint::quit_event_loop();
                return;
            }
        }
    }
}

/// Remove the tray icon and window before the process ends.
pub fn shutdown() {
    drop(UI.take());
}

fn update(status: Status) {
    let window = with(|ui| {
        #[cfg(target_os = "linux")]
        if let Some(tray) = &ui.tray {
            tray.update(status.paused, status.last_app.clone());
        }
        ui.status = status.clone();
        ui.window.as_ref().map(SettingsWindow::clone_strong)
    });
    #[cfg(windows)]
    if let Some(Some(tray)) = with(|ui| ui.tray.as_ref().map(Tray::clone_strong)) {
        tray.set_paused(status.paused);
        tray.set_last_app(status.last_app.clone().unwrap_or_default().into());
    }
    if let Some(Some(window)) = window {
        fill(&window, &status);
    }
}

fn show() {
    let Some((existing, status)) = with(|ui| {
        (
            ui.window.as_ref().map(SettingsWindow::clone_strong),
            ui.status.clone(),
        )
    }) else {
        return;
    };
    let window = match existing {
        Some(window) => window,
        None => match create(&status) {
            Ok(window) => {
                with(|ui| ui.window = Some(window.clone_strong()));
                window
            }
            Err(e) => return eprintln!("voidside: cannot open settings: {e}"),
        },
    };
    if let Err(e) = window.show() {
        eprintln!("voidside: cannot show settings: {e}");
    }
}

fn create(status: &Status) -> Result<SettingsWindow, slint::PlatformError> {
    let window = SettingsWindow::new()?;
    window.set_autostart(autostart().and_then(|a| a.is_enabled().ok()) == Some(true));
    fill(&window, status);

    let weak = window.as_weak();
    window.on_changed(move || {
        let Some(window) = weak.upgrade() else { return };
        edit(|s| {
            s.level = window.get_level() / 100.0;
            s.fade_in_ms = window.get_fade_in().round() as u64;
            s.fade_out_ms = window.get_fade_out().round() as u64;
            s.hover_dwell_ms = window.get_hover_dwell().round() as u64;
            s.redim_delay_ms = window.get_redim_delay().round() as u64;
            s.release_delay_ms = window.get_release_delay().round() as u64;
            s.hotkey = window.get_hotkey().trim().to_string();
        });
    });
    window.on_monitor_edited(|index, level, excluded, backlight| {
        let name = with(|ui| {
            ui.status
                .monitors
                .get(index as usize)
                .map(|m| m.name.clone())
        });
        let Some(Some(name)) = name else { return };
        edit(|s| {
            let monitor = s.monitors.entry(name).or_default();
            monitor.level = Some(level / 100.0);
            monitor.excluded = excluded;
            monitor.method = if backlight {
                Method::Backlight
            } else {
                Method::Overlay
            };
        });
    });
    window.on_add_app(|app| {
        let app = app.trim().to_string();
        edit(|s| {
            if !app.is_empty() && !s.never_dim.contains(&app) {
                s.never_dim.push(app);
            }
        });
    });
    window.on_remove_app(|index| {
        edit(|s| {
            if (index as usize) < s.never_dim.len() {
                s.never_dim.remove(index as usize);
            }
        });
    });
    window.on_add_bright(|app| {
        let app = app.trim().to_string();
        edit(|s| {
            if !app.is_empty() && !s.keep_bright.contains(&app) {
                s.keep_bright.push(app);
            }
        });
    });
    window.on_remove_bright(|index| {
        edit(|s| {
            if (index as usize) < s.keep_bright.len() {
                s.keep_bright.remove(index as usize);
            }
        });
    });
    window.on_toggle_pause(|| send(Msg::Request(Request::TogglePause)));
    window.on_preview(|| send(Msg::Preview));
    window.on_identify(|name| send(Msg::Identify(name.into())));

    let weak = window.as_weak();
    window.on_autostart_toggled(move |on| {
        let result = autostart()
            .ok_or_else(|| "cannot find the program path".to_string())
            .and_then(|a| if on { a.enable() } else { a.disable() }.map_err(|e| e.to_string()));
        if let Err(e) = result {
            send(Msg::Problem(format!("Could not change autostart: {e}")));
            if let Some(window) = weak.upgrade() {
                window.set_autostart(!on);
            }
        }
    });

    window.window().on_close_requested(|| {
        // Drop the window after this callback returns, to free its memory.
        let _ = slint::invoke_from_event_loop(|| {
            drop(with(|ui| ui.window.take()));
        });
        CloseRequestResponse::HideWindow
    });
    Ok(window)
}

/// Change a copy of the settings and hand it to the engine.
fn edit(change: impl FnOnce(&mut Settings)) {
    let settings = with(|ui| {
        let mut settings = ui.status.settings.clone();
        change(&mut settings);
        (settings != ui.status.settings).then(|| {
            // Remember it now, so a second edit cannot undo the first before the engine replies.
            ui.status.settings = settings.clone();
            settings
        })
    });
    if let Some(Some(settings)) = settings {
        send(Msg::Apply(Box::new(settings)));
    }
}

fn fill(window: &SettingsWindow, status: &Status) {
    let s = &status.settings;
    window.set_paused(status.paused);
    window.set_problem(status.problem.clone().unwrap_or_default().into());
    window.set_last_app(status.last_app.clone().unwrap_or_default().into());
    window.set_bound_hotkey(status.hotkey.clone().unwrap_or_default().into());
    window.set_level(s.level * 100.0);
    window.set_fade_in(s.fade_in_ms as f32);
    window.set_fade_out(s.fade_out_ms as f32);
    window.set_hover_dwell(s.hover_dwell_ms as f32);
    window.set_redim_delay(s.redim_delay_ms as f32);
    window.set_release_delay(s.release_delay_ms as f32);
    window.set_hotkey(s.hotkey.as_str().into());

    let rows: Vec<MonitorRow> = status
        .monitors
        .iter()
        .map(|m| {
            let own = s.monitors.get(&m.name);
            MonitorRow {
                name: m.name.as_str().into(),
                level: own.and_then(|o| o.level).unwrap_or(s.level) * 100.0,
                excluded: own.is_some_and(|o| o.excluded),
                backlight: own.is_some_and(|o| o.method == Method::Backlight),
                x: m.x as f32,
                y: m.y as f32,
                w: m.width as f32,
                h: m.height as f32,
            }
        })
        .collect();
    let left = rows.iter().map(|r| r.x).fold(f32::MAX, f32::min);
    let top = rows.iter().map(|r| r.y).fold(f32::MAX, f32::min);
    let right = rows.iter().map(|r| r.x + r.w).fold(f32::MIN, f32::max);
    let bottom = rows.iter().map(|r| r.y + r.h).fold(f32::MIN, f32::max);
    if !rows.is_empty() {
        window.set_desk_x(left);
        window.set_desk_y(top);
        window.set_desk_w((right - left).max(1.0));
        window.set_desk_h((bottom - top).max(1.0));
    }
    window.set_monitors(ModelRc::new(VecModel::from(rows)));
    let apps: Vec<SharedString> = s.never_dim.iter().map(Into::into).collect();
    window.set_never_dim(ModelRc::new(VecModel::from(apps)));
    let bright: Vec<SharedString> = s.keep_bright.iter().map(Into::into).collect();
    window.set_keep_bright(ModelRc::new(VecModel::from(bright)));
    let open: Vec<SharedString> = status
        .open_apps
        .iter()
        .filter(|a| {
            !s.keep_bright
                .iter()
                .any(|k| voidside::dimmer::app_matches(k, a))
        })
        .map(|a| a.as_str().into())
        .collect();
    window.set_open_apps(ModelRc::new(VecModel::from(open)));
}

/// Re-register the login entry if it is on, so it follows the AppImage when it moves.
pub fn refresh_autostart() {
    if std::env::var_os("APPIMAGE").is_none() {
        return; // a dev build must not claim the login entry
    }
    if let Some(a) = autostart().filter(|a| a.is_enabled().unwrap_or(false)) {
        let _ = a.enable();
    }
}

fn autostart() -> Option<auto_launch::AutoLaunch> {
    // An AppImage runs from a temporary mount; register the file itself.
    let program = std::env::var_os("APPIMAGE")
        .map(Into::into)
        .or_else(|| std::env::current_exe().ok())?;
    auto_launch::AutoLaunchBuilder::new()
        .set_app_name("Voidside")
        .set_app_path(&program.to_string_lossy())
        .set_args(&["--background"])
        .build()
        .ok()
}
