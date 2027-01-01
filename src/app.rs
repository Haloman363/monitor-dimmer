//! The engine: one thread that owns the state machine and drives the backend.

use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use crate::{
    brightness::Backlight,
    config::{self, Method, Settings},
    dimmer::{Dimmer, Event, SetDim},
    platform::{Backend, MonitorInfo, Request},
};

const PREVIEW: Duration = Duration::from_secs(3);

pub enum Msg {
    Focus {
        app: String,
        monitor: String,
        fullscreen: bool,
    },
    Pointer(Option<String>),
    /// Every visible window as `(app, monitor)`.
    Windows(Vec<(String, String)>),
    Monitors(Vec<MonitorInfo>),
    Request(Request),
    /// Settings changed in the UI.
    Apply(Box<Settings>),
    Preview,
    Identify(String),
    NeverDimLast,
    /// Something the user must know, such as detection failing to start.
    Problem(String),
    /// The last problem went away.
    Recovered,
    /// The shortcut the desktop actually bound.
    HotkeyBound(String),
}

/// What the UI shows. Sent after every change.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub settings: Settings,
    pub monitors: Vec<MonitorInfo>,
    pub paused: bool,
    /// The app "Never dim" would add: the last fullscreen one.
    pub last_app: Option<String>,
    /// Apps with a window open, for the "keep bright" suggestions.
    pub open_apps: Vec<String>,
    pub problem: Option<String>,
    pub hotkey: Option<String>,
}

pub struct Engine {
    dimmer: Dimmer,
    backend: Option<Box<dyn Backend>>,
    backlight: Option<Backlight>,
    /// Where to record original brightness. Taken once the monitors have been probed.
    restore_path: Option<PathBuf>,
    status: Status,
    config_path: PathBuf,
    log: bool,
}

impl Engine {
    pub fn new(
        settings: Settings,
        config_path: PathBuf,
        backend: Result<Box<dyn Backend>, String>,
        restore_path: PathBuf,
    ) -> Self {
        let mut status = Status {
            settings: settings.clone(),
            ..Default::default()
        };
        let backend = backend.map_err(|e| status.problem = Some(e)).ok();
        let crashed = restore_path.exists();
        let mut engine = Self {
            dimmer: Dimmer::new(settings),
            backend,
            backlight: None,
            restore_path: Some(restore_path),
            status,
            config_path,
            log: std::env::var_os("VOIDSIDE_LOG").is_some(),
        };
        engine.probe_backlight(crashed);
        engine
    }

    /// Probing takes seconds on real monitors, so do it once, and only if a monitor uses
    /// backlight mode or a crash left one dimmed.
    fn probe_backlight(&mut self, crashed: bool) {
        let wanted = |m: &config::Monitor| m.method == Method::Backlight;
        if (crashed || self.dimmer.settings.monitors.values().any(wanted))
            && let Some(path) = self.restore_path.take()
        {
            self.backlight = self
                .backend
                .as_ref()
                .and_then(|b| b.brightness())
                .map(|b| Backlight::start(b, path));
        }
    }

    /// Runs until `Request::Quit`. `publish` receives each new status and every `ShowSettings`.
    pub fn run(mut self, inbox: Receiver<Msg>, mut publish: impl FnMut(Option<&Status>)) {
        let start = Instant::now();
        let mut shown = self.status.clone();
        publish(Some(&shown));
        loop {
            let msg = match self.dimmer.next_wake() {
                Some(at) => match inbox.recv_timeout(at.saturating_sub(start.elapsed())) {
                    Ok(msg) => Some(msg),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match inbox.recv() {
                    Ok(msg) => Some(msg),
                    Err(_) => break,
                },
            };
            let now = start.elapsed();
            match msg {
                Some(Msg::Request(Request::Quit)) => break,
                Some(Msg::Request(Request::ShowSettings)) => publish(None),
                Some(msg) => self.handle(msg, now),
                None => {}
            }
            for change in self.dimmer.update(now) {
                self.apply(&change);
            }
            if self.status != shown {
                shown = self.status.clone();
                publish(Some(&shown));
            }
        }
        // Leave every monitor as we found it. Dropping the backlight waits for the restore.
        for monitor in self.status.monitors.clone() {
            self.apply(&SetDim {
                monitor: monitor.name,
                level: 0.0,
                fade: Duration::ZERO,
                label: None,
            });
        }
    }

    fn handle(&mut self, msg: Msg, now: Duration) {
        let event = match msg {
            Msg::Focus {
                app,
                monitor,
                fullscreen,
            } => {
                if self.log {
                    eprintln!("focus app={app:?} monitor={monitor} fullscreen={fullscreen}");
                }
                if fullscreen && !app.is_empty() {
                    self.status.last_app = Some(app.clone());
                }
                Event::Focus {
                    app,
                    monitor,
                    fullscreen,
                }
            }
            Msg::Pointer(monitor) => {
                if self.log {
                    eprintln!("pointer monitor={monitor:?}");
                }
                Event::Pointer { monitor }
            }
            Msg::Windows(windows) => {
                let mut apps: Vec<String> = windows.iter().map(|w| w.0.clone()).collect();
                apps.sort_by_key(|a| a.to_lowercase());
                apps.dedup();
                self.status.open_apps = apps;
                Event::Windows(windows)
            }
            Msg::Monitors(mut monitors) => {
                // Numbered left to right on every desktop.
                monitors.sort_by_key(|m| (m.x, m.y));
                if self.log {
                    eprintln!("monitors {monitors:?}");
                }
                let names = monitors.iter().map(|m| m.name.clone()).collect();
                self.status.monitors = monitors;
                Event::Monitors(names)
            }
            Msg::Request(Request::TogglePause) => {
                self.status.paused = !self.status.paused;
                Event::Pause(self.status.paused)
            }
            Msg::Request(_) => return,
            Msg::Preview => Event::Preview(PREVIEW),
            Msg::Identify(monitor) => Event::Identify(monitor),
            Msg::NeverDimLast => {
                let Some(app) = self.status.last_app.clone() else {
                    return;
                };
                let mut settings = self.status.settings.clone();
                if !settings.never_dim.contains(&app) {
                    settings.never_dim.push(app.clone());
                }
                self.use_settings(settings);
                // Release the app now rather than at its next focus change.
                Event::Focus {
                    app,
                    monitor: String::new(),
                    fullscreen: false,
                }
            }
            Msg::Apply(settings) => {
                self.use_settings(*settings);
                return;
            }
            Msg::Recovered => {
                self.status.problem = None;
                return;
            }
            Msg::HotkeyBound(keys) => {
                self.status.hotkey = Some(keys);
                return;
            }
            Msg::Problem(problem) => {
                eprintln!("voidside: {problem}");
                self.status.problem = Some(problem);
                return;
            }
        };
        self.dimmer.event(event, now);
    }

    fn use_settings(&mut self, settings: Settings) {
        if let Err(e) = config::save(&self.config_path, &settings) {
            self.status.problem = Some(format!("Could not save settings: {e}"));
        }
        // A monitor may have switched method: clear both, then let `update` send levels again.
        for monitor in self.status.monitors.clone() {
            self.apply(&SetDim {
                monitor: monitor.name,
                level: 0.0,
                fade: Duration::ZERO,
                label: None,
            });
        }
        self.dimmer.resend();
        self.dimmer.settings = settings.clone();
        self.status.settings = settings;
        self.probe_backlight(false);
    }

    fn apply(&mut self, change: &SetDim) {
        if self.log && !change.fade.is_zero() {
            eprintln!("dim monitor={} level={}", change.monitor, change.level);
        }
        // Identify always uses an overlay: a backlight cannot show a number.
        let method = self
            .dimmer
            .settings
            .monitors
            .get(&change.monitor)
            .filter(|_| !self.dimmer.identifying(&change.monitor))
            .map(|m| m.method)
            .unwrap_or_default();
        match (method, &self.backlight, &self.backend) {
            (Method::Backlight, Some(backlight), _) => backlight.set(&change.monitor, change.level),
            (_, _, Some(backend)) => {
                // A monitor just switched away from backlight mode still needs its restore.
                if change.level == 0.0
                    && let Some(backlight) = &self.backlight
                {
                    backlight.set(&change.monitor, 0.0);
                }
                backend.set_dim(change);
            }
            _ => {}
        }
    }
}
