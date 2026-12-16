//! X11: EWMH properties report the focused window, the pointer is polled while it matters,
//! and click-through override-redirect windows dim. Fading needs a compositing manager.

use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use x11rb::{
    COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, NONE,
    connection::{Connection, RequestConnection},
    protocol::{
        Event,
        randr::{self, ConnectionExt as _},
        shape::{self, ConnectionExt as _},
        xproto::{
            AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ClipOrdering,
            ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, EventMask, MapState, PropMode,
            StackMode, Window, WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use super::ddcutil::Ddcutil;
use crate::{
    app::Msg,
    brightness::Brightness,
    dimmer::SetDim,
    platform::{Backend, Events, MonitorInfo, digit_rects},
};

const FRAME: Duration = Duration::from_millis(16);
const POINTER_POLL: Duration = Duration::from_millis(50);
const NO_COMPOSITOR: &str = "No compositing manager is running, so X11 cannot draw see-through \
     overlays. Start one (picom, or your desktop's compositor), or use backlight mode.";

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_SUPPORTED,
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST_STACKING,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DESKTOP,
        _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WM_WINDOW_TYPE_NOTIFICATION,
        _NET_WM_WINDOW_OPACITY,
        _NET_WM_BYPASS_COMPOSITOR,
        EDID,
    }
}

enum Input {
    Dim(SetDim),
    X(Event),
    Lost(String),
    Quit,
}

/// Monitor name (RandR) to DRM connector name, which is what `ddcutil` knows.
type Names = Arc<Mutex<HashMap<String, String>>>;

struct X11 {
    tx: Sender<Input>,
    thread: Option<JoinHandle<()>>,
    names: Names,
}

pub fn start(events: Events) -> Result<Box<dyn Backend>, String> {
    let names = Names::default();
    let mut state = State::new(events, names.clone())?;
    let (tx, rx) = mpsc::channel();
    // Before returning: a brightness restore left by a crash needs `names`.
    state
        .refresh_monitors()
        .and_then(|()| state.check_window_manager())
        .and_then(|()| state.follow_focus())
        .map_err(|e| format!("cannot watch the X server: {e}"))?;

    let conn = state.conn.clone();
    let wake = state.wake;
    let from_x = tx.clone();
    let reader = std::thread::spawn(move || {
        loop {
            let input = match conn.wait_for_event() {
                Ok(Event::ClientMessage(m)) if m.window == wake => break,
                Ok(event) => Input::X(event),
                Err(e) => Input::Lost(e.to_string()),
            };
            let lost = matches!(input, Input::Lost(_));
            if from_x.send(input).is_err() || lost {
                break;
            }
        }
    });
    let thread = std::thread::spawn(move || {
        state.run(rx);
        state.stop_reader();
        let _ = reader.join();
    });
    Ok(Box::new(X11 {
        tx,
        thread: Some(thread),
        names,
    }))
}

impl Backend for X11 {
    fn set_dim(&self, change: &SetDim) {
        let _ = self.tx.send(Input::Dim(change.clone()));
    }

    fn brightness(&self) -> Option<Box<dyn Brightness>> {
        Ddcutil::detect().map(|inner| {
            Box::new(Renamed {
                inner,
                names: self.names.clone(),
            }) as _
        })
    }
}

impl Drop for X11 {
    fn drop(&mut self) {
        let _ = self.tx.send(Input::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// `ddcutil` under the X server's monitor names.
struct Renamed {
    inner: Ddcutil,
    names: Names,
}

impl Renamed {
    fn drm(&self, monitor: &str) -> String {
        let names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        names
            .get(monitor)
            .map_or(monitor, String::as_str)
            .to_owned()
    }
}

impl Brightness for Renamed {
    fn get(&mut self, monitor: &str) -> io::Result<(u32, u32)> {
        self.inner.get(&self.drm(monitor))
    }

    fn set(&mut self, monitor: &str, value: u32) -> io::Result<()> {
        self.inner.set(&self.drm(monitor), value)
    }
}

/// X drivers name outputs their own way (`HDMI-1`, `DisplayPort-0`), so match on the EDID.
/// `connectors` is (DRM connector name, EDID).
fn drm_name(name: &str, edid: &[u8], connectors: &[(String, Vec<u8>)]) -> String {
    let same: Vec<&str> = connectors
        .iter()
        .filter(|(_, other)| !edid.is_empty() && other == edid)
        .map(|(connector, _)| connector.as_str())
        .collect();
    // Twin monitors can share an EDID; then only the name can tell them apart.
    let alias = name
        .strip_prefix("HDMI-")
        .filter(|n| n.starts_with(|c: char| c.is_ascii_digit()))
        .map(|n| format!("HDMI-A-{n}"));
    let named = |wanted: &str| same.is_empty() || same.contains(&wanted);
    match same[..] {
        [only] => only.to_owned(),
        _ => match alias {
            Some(alias) if named(&alias) => alias,
            _ => name.to_owned(),
        },
    }
}

fn drm_connectors(root: &Path) -> Vec<(String, Vec<u8>)> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let file = entry.file_name();
            let (_, connector) = file.to_str()?.split_once('-')?;
            let edid = std::fs::read(entry.path().join("edid")).ok()?;
            (!edid.is_empty()).then(|| (connector.to_owned(), edid))
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Rect {
    fn of(m: &MonitorInfo) -> Self {
        Self {
            x: m.x,
            y: m.y,
            width: m.width,
            height: m.height,
        }
    }

    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    /// With a pixel of slack.
    fn covers(&self, other: Rect) -> bool {
        self.x <= other.x + 1
            && self.y <= other.y + 1
            && self.x + self.width >= other.x + other.width - 1
            && self.y + self.height >= other.y + other.height - 1
    }
}

/// One monitor's overlay. The window exists only while it can be drawn see-through.
struct Fade {
    window: Option<Window>,
    from: f32,
    to: f32,
    started: Instant,
    length: Duration,
    drawn: Option<u32>,
    label: Option<u32>,
    /// The number currently on the window.
    labelled: Option<u32>,
}

impl Fade {
    fn level(&self) -> f32 {
        if self.length.is_zero() {
            return self.to;
        }
        let t = (self.started.elapsed().as_secs_f32() / self.length.as_secs_f32()).min(1.0);
        self.from + (self.to - self.from) * t
    }
}

#[derive(Debug, Default, PartialEq)]
struct Focus {
    app: String,
    monitor: String,
    fullscreen: bool,
}

type XResult<T> = std::result::Result<T, x11rb::errors::ReplyOrIdError>;

struct State {
    conn: Arc<RustConnection>,
    atoms: Atoms,
    root: Window,
    black: u32,
    white: u32,
    /// `_NET_WM_CM_Sn`, owned by the compositing manager.
    cm_selection: u32,
    compositor: Option<Window>,
    /// Never mapped; a message to it stops the reader thread.
    wake: Window,
    events: Events,
    names: Names,
    monitors: Vec<MonitorInfo>,
    active: Window,
    focus: Option<Focus>,
    pointer: Option<Option<String>>,
    polled: Instant,
    fades: HashMap<String, Fade>,
    warned: bool,
}

impl State {
    fn new(events: Events, names: Names) -> Result<Self, String> {
        let text = |e: &dyn std::fmt::Display| format!("cannot use the X server: {e}");
        let (conn, screen) = x11rb::connect(None).map_err(|e| text(&e))?;
        for (name, what) in [
            (randr::X11_EXTENSION_NAME, "RandR"),
            (shape::X11_EXTENSION_NAME, "Shape"),
        ] {
            if conn
                .extension_information(name)
                .map_err(|e| text(&e))?
                .is_none()
            {
                return Err(format!("this X server lacks the {what} extension"));
            }
        }
        let version = conn
            .randr_query_version(1, 5)
            .map_err(|e| text(&e))?
            .reply()
            .map_err(|e| text(&e))?;
        if (version.major_version, version.minor_version) < (1, 5) {
            return Err("this X server's RandR is older than 1.5".into());
        }
        conn.shape_query_version()
            .map_err(|e| text(&e))?
            .reply()
            .map_err(|e| text(&e))?;

        let atoms = Atoms::new(&conn)
            .map_err(|e| text(&e))?
            .reply()
            .map_err(|e| text(&e))?;
        let cm_selection = conn
            .intern_atom(false, format!("_NET_WM_CM_S{screen}").as_bytes())
            .map_err(|e| text(&e))?
            .reply()
            .map_err(|e| text(&e))?
            .atom;
        let root = conn.setup().roots[screen].root;
        let black = conn.setup().roots[screen].black_pixel;
        let white = conn.setup().roots[screen].white_pixel;
        let wake = conn.generate_id().map_err(|e| text(&e))?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            wake,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            COPY_FROM_PARENT,
            &CreateWindowAux::new(),
        )
        .map_err(|e| text(&e))?;
        // Root ConfigureNotify covers layout changes that send no RandR event.
        conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new()
                .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
        )
        .map_err(|e| text(&e))?;
        conn.randr_select_input(
            root,
            randr::NotifyMask::SCREEN_CHANGE
                | randr::NotifyMask::CRTC_CHANGE
                | randr::NotifyMask::OUTPUT_CHANGE,
        )
        .map_err(|e| text(&e))?;

        Ok(Self {
            conn: Arc::new(conn),
            atoms,
            root,
            black,
            white,
            cm_selection,
            compositor: None,
            wake,
            events,
            names,
            monitors: Vec::new(),
            active: NONE,
            focus: None,
            pointer: None,
            polled: Instant::now(),
            fades: HashMap::new(),
            warned: false,
        })
    }

    fn run(&mut self, inbox: Receiver<Input>) {
        loop {
            let fading = self.fades.values().any(|f| f.level() != f.to);
            let timeout = if fading {
                Some(FRAME)
            } else if self.watching_pointer() {
                Some(POINTER_POLL)
            } else {
                None // idle: sleep until something happens
            };
            let input = match timeout {
                Some(timeout) => match inbox.recv_timeout(timeout) {
                    Ok(input) => Some(input),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match inbox.recv() {
                    Ok(input) => Some(input),
                    Err(_) => break,
                },
            };
            let done = match input {
                Some(Input::Dim(change)) => {
                    self.dim(change);
                    Ok(())
                }
                Some(Input::X(event)) => self.event(event),
                Some(Input::Lost(e)) => {
                    let _ = self
                        .events
                        .send(Msg::Problem(format!("Lost the X server: {e}")));
                    break;
                }
                Some(Input::Quit) => break,
                None => Ok(()),
            };
            // A failure here is a window that vanished under us, or a dead connection, which
            // the reader reports.
            let _ = done
                .and_then(|()| {
                    if self.watching_pointer() && self.polled.elapsed() >= POINTER_POLL {
                        self.poll_pointer()?;
                    }
                    self.draw()
                })
                .and_then(|()| Ok(self.conn.flush()?));
        }
        for fade in self.fades.values() {
            if let Some(window) = fade.window {
                let _ = self.conn.destroy_window(window);
            }
        }
        let _ = self.conn.flush();
    }

    fn stop_reader(&self) {
        let message = ClientMessageEvent::new(32, self.wake, AtomEnum::STRING, [0u32; 5]);
        // An empty mask sends to the window's creator: us.
        let _ = self
            .conn
            .send_event(false, self.wake, EventMask::NO_EVENT, message);
        let _ = self.conn.flush();
    }

    fn event(&mut self, event: Event) -> XResult<()> {
        match event {
            Event::PropertyNotify(e) if e.window == self.root => {
                if e.atom == self.atoms._NET_ACTIVE_WINDOW {
                    self.follow_focus()?;
                    self.raise()?;
                } else if e.atom == self.atoms._NET_CLIENT_LIST_STACKING {
                    self.raise()?;
                }
            }
            Event::PropertyNotify(e) if e.window == self.active => {
                if e.atom == self.atoms._NET_WM_STATE
                    || e.atom == self.atoms._NET_WM_WINDOW_TYPE
                    || e.atom == u32::from(AtomEnum::WM_CLASS)
                {
                    self.report()?;
                }
            }
            Event::ConfigureNotify(e) if e.window == self.root => self.layout_changed()?,
            Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => self.layout_changed()?,
            Event::ConfigureNotify(e) if e.window == self.active => self.report()?,
            Event::MapNotify(e) if e.window == self.active => self.report()?,
            Event::UnmapNotify(e) if e.window == self.active => self.report()?,
            Event::DestroyNotify(e) if Some(e.window) == self.compositor => {
                self.compositor = None;
            }
            Event::DestroyNotify(e) if e.window == self.active => self.report()?,
            _ => {}
        }
        Ok(())
    }

    fn property32(&self, window: Window, atom: impl Into<u32>) -> XResult<Vec<u32>> {
        let reply = self
            .conn
            .get_property(false, window, atom.into(), AtomEnum::ANY, 0, 1024)?
            .reply()?;
        Ok(reply.value32().map(Iterator::collect).unwrap_or_default())
    }

    fn check_window_manager(&mut self) -> XResult<()> {
        let supported = self.property32(self.root, self.atoms._NET_SUPPORTED)?;
        if !supported.contains(&self.atoms._NET_ACTIVE_WINDOW) {
            let _ = self.events.send(Msg::Problem(
                "The window manager does not report the active window, so fullscreen apps \
                 cannot be detected."
                    .into(),
            ));
        }
        Ok(())
    }

    fn layout_changed(&mut self) -> XResult<()> {
        self.refresh_monitors()?;
        self.report()
    }

    fn refresh_monitors(&mut self) -> XResult<()> {
        let mut found = self
            .conn
            .randr_get_monitors(self.root, true)?
            .reply()?
            .monitors;
        found.sort_by_key(|m| (m.x, m.y, !m.primary));
        let connectors = drm_connectors(Path::new("/sys/class/drm"));
        let mut monitors: Vec<MonitorInfo> = Vec::new();
        let mut names = HashMap::new();
        let mut seen = HashSet::new();
        for m in found {
            // Mirrored outputs are one place on the desk: dimming one would dim the other.
            if !seen.insert((m.x, m.y, m.width, m.height)) {
                continue;
            }
            let name = self.conn.get_atom_name(m.name)?.reply()?.name;
            let name = String::from_utf8_lossy(&name).into_owned();
            let mut edid = Vec::new();
            if let Some(&output) = m.outputs.first() {
                edid = self
                    .conn
                    .randr_get_output_property(
                        output,
                        self.atoms.EDID,
                        AtomEnum::ANY,
                        0,
                        256,
                        false,
                        false,
                    )?
                    .reply()?
                    .data;
            }
            names.insert(name.clone(), drm_name(&name, &edid, &connectors));
            monitors.push(MonitorInfo {
                name,
                x: m.x.into(),
                y: m.y.into(),
                width: m.width.into(),
                height: m.height.into(),
            });
        }
        *self.names.lock().unwrap_or_else(|e| e.into_inner()) = names;
        if monitors == self.monitors {
            return Ok(());
        }
        self.monitors = monitors.clone();
        let conn = &self.conn;
        self.fades.retain(|name, fade| {
            let monitor = monitors.iter().find(|m| &m.name == name);
            if let Some(window) = fade.window {
                let _ = match monitor {
                    Some(m) => conn
                        .configure_window(
                            window,
                            &ConfigureWindowAux::new()
                                .x(m.x)
                                .y(m.y)
                                .width(m.width as u32)
                                .height(m.height as u32),
                        )
                        .map(drop),
                    None => conn.destroy_window(window).map(drop),
                };
            }
            monitor.is_some()
        });
        let _ = self.events.send(Msg::Monitors(monitors));
        self.pointer = None; // the same position may now be on another monitor
        self.poll_pointer()
    }

    /// Watch whichever window is now active.
    fn follow_focus(&mut self) -> XResult<()> {
        let active = self
            .property32(self.root, self.atoms._NET_ACTIVE_WINDOW)?
            .first()
            .copied()
            .unwrap_or(NONE);
        if active != self.active {
            // These fail harmlessly for a window that is already gone.
            if self.active != NONE {
                self.conn.change_window_attributes(
                    self.active,
                    &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
                )?;
            }
            if active != NONE {
                self.conn.change_window_attributes(
                    active,
                    &ChangeWindowAttributesAux::new()
                        .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
                )?;
            }
            self.active = active;
        }
        self.report()
    }

    fn report(&mut self) -> XResult<()> {
        // An error means the window vanished: nothing is focused.
        let focus = self.inspect().unwrap_or_default();
        if self.focus.as_ref() == Some(&focus) {
            return Ok(());
        }
        if focus.fullscreen {
            // The state machine should know where the pointer is before it dims.
            self.poll_pointer()?;
        }
        let _ = self.events.send(Msg::Focus {
            app: focus.app.clone(),
            monitor: focus.monitor.clone(),
            fullscreen: focus.fullscreen,
        });
        self.focus = Some(focus);
        Ok(())
    }

    fn inspect(&self) -> XResult<Focus> {
        let window = self.active;
        if window == NONE || window == self.root {
            return Ok(Focus::default());
        }
        let geometry = self.conn.get_geometry(window)?.reply()?;
        let origin = self
            .conn
            .translate_coordinates(window, self.root, 0, 0)?
            .reply()?;
        let area = Rect {
            x: origin.dst_x.into(),
            y: origin.dst_y.into(),
            width: geometry.width.into(),
            height: geometry.height.into(),
        };
        let centre = (area.x + area.width / 2, area.y + area.height / 2);
        let monitor = self
            .monitors
            .iter()
            .find(|m| Rect::of(m).contains(centre.0, centre.1));
        // WM_CLASS is `instance\0class\0`.
        let class = self
            .conn
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::ANY, 0, 1024)?
            .reply()?
            .value;
        let app = class.split(|&b| b == 0).nth(1).unwrap_or_default();

        let a = &self.atoms;
        let state = self.property32(window, a._NET_WM_STATE)?;
        let kind = self.property32(window, a._NET_WM_WINDOW_TYPE)?;
        let shown = self.conn.get_window_attributes(window)?.reply()?.map_state
            == MapState::VIEWABLE
            && !state.contains(&a._NET_WM_STATE_HIDDEN);
        let shell = kind.contains(&a._NET_WM_WINDOW_TYPE_DESKTOP)
            || kind.contains(&a._NET_WM_WINDOW_TYPE_DOCK);
        let maximized = state.contains(&a._NET_WM_STATE_MAXIMIZED_VERT)
            || state.contains(&a._NET_WM_STATE_MAXIMIZED_HORZ);
        let borderless = !maximized && monitor.is_some_and(|m| area.covers(Rect::of(m)));
        // Spread over several monitors, dimming "the others" would dim the game itself.
        let spans = self
            .monitors
            .iter()
            .filter(|m| area.covers(Rect::of(m)))
            .count()
            > 1;
        Ok(Focus {
            app: String::from_utf8_lossy(app).into_owned(),
            monitor: monitor.map(|m| m.name.clone()).unwrap_or_default(),
            fullscreen: monitor.is_some()
                && shown
                && !shell
                && !spans
                && (state.contains(&a._NET_WM_STATE_FULLSCREEN) || borderless),
        })
    }

    /// Hover only matters while a fullscreen app is up or something is dimmed. The same ticks
    /// notice a compositor that has come back.
    fn watching_pointer(&self) -> bool {
        !self.fades.is_empty() || self.focus.as_ref().is_some_and(|f| f.fullscreen)
    }

    fn poll_pointer(&mut self) -> XResult<()> {
        self.polled = Instant::now();
        let at = self.conn.query_pointer(self.root)?.reply()?;
        let monitor = self
            .monitors
            .iter()
            .find(|m| at.same_screen && Rect::of(m).contains(at.root_x.into(), at.root_y.into()))
            .map(|m| m.name.clone());
        if self.pointer.as_ref() != Some(&monitor) {
            self.pointer = Some(monitor.clone());
            let _ = self.events.send(Msg::Pointer(monitor));
        }
        Ok(())
    }

    fn dim(&mut self, change: SetDim) {
        let level = change.level.clamp(0.0, 1.0);
        if !self.fades.contains_key(&change.monitor)
            && (level <= 0.0 || !self.monitors.iter().any(|m| m.name == change.monitor))
        {
            return;
        }
        let fade = self.fades.entry(change.monitor).or_insert(Fade {
            window: None,
            from: 0.0,
            to: 0.0,
            started: Instant::now(),
            length: Duration::ZERO,
            drawn: None,
            label: None,
            labelled: None,
        });
        fade.label = change.label;
        fade.from = fade.level();
        fade.to = level;
        fade.started = Instant::now();
        fade.length = change.fade;
    }

    /// The compositing manager's window, watched so we notice when it exits.
    fn find_compositor(&mut self) -> XResult<()> {
        if self.compositor.is_some() {
            return Ok(());
        }
        let owner = self
            .conn
            .get_selection_owner(self.cm_selection)?
            .reply()?
            .owner;
        if owner != NONE {
            self.conn.change_window_attributes(
                owner,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
            )?;
            self.compositor = Some(owner);
        }
        Ok(())
    }

    /// Put every overlay at its current level.
    fn draw(&mut self) -> XResult<()> {
        if self.fades.is_empty() {
            return Ok(());
        }
        self.find_compositor()?;
        let see_through = self.compositor.is_some();
        if see_through && self.warned {
            self.warned = false;
            let _ = self.events.send(Msg::Recovered);
        }
        if !see_through && !self.warned && self.fades.values().any(|f| f.to > 0.0) {
            self.warned = true;
            let _ = self.events.send(Msg::Problem(NO_COMPOSITOR.into()));
        }
        let mut gone = Vec::new();
        for (name, fade) in &mut self.fades {
            let level = fade.level();
            let finished = level == fade.to && fade.to <= 0.0;
            // Destroyed, not hidden: an idle overlay must cost nothing. Without a compositor
            // an overlay would be solid black, so it must not exist either.
            if finished || !see_through {
                if let Some(window) = fade.window.take() {
                    self.conn.destroy_window(window)?;
                    fade.drawn = None;
                }
                if finished {
                    gone.push(name.clone());
                }
                continue;
            }
            let opacity = (f64::from(level) * f64::from(u32::MAX)) as u32;
            let window = match fade.window {
                Some(window) => window,
                None => {
                    let Some(monitor) = self.monitors.iter().find(|m| &m.name == name) else {
                        continue;
                    };
                    let window = overlay(&self.conn, &self.atoms, self.root, self.black, monitor)?;
                    fade.window = Some(window);
                    fade.drawn = None;
                    fade.labelled = None;
                    window
                }
            };
            if fade.labelled != fade.label {
                self.conn.destroy_subwindows(window)?;
                if let Some(number) = fade.label
                    && let Some(monitor) = self.monitors.iter().find(|m| &m.name == name)
                {
                    number_windows(&self.conn, window, self.white, number, monitor)?;
                }
                fade.labelled = fade.label;
            }
            if fade.drawn != Some(opacity) {
                self.conn.change_property32(
                    PropMode::REPLACE,
                    window,
                    self.atoms._NET_WM_WINDOW_OPACITY,
                    AtomEnum::CARDINAL,
                    &[opacity],
                )?;
                if fade.drawn.is_none() {
                    // Mapped only once its opacity is set, so it never flashes black.
                    self.conn.map_window(window)?;
                }
                fade.drawn = Some(opacity);
            }
        }
        for name in gone {
            self.fades.remove(&name);
        }
        Ok(())
    }

    /// Window managers may stack their windows over ours.
    fn raise(&self) -> XResult<()> {
        for window in self.fades.values().filter_map(|f| f.window) {
            self.conn.configure_window(
                window,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?;
        }
        Ok(())
    }
}

/// Spell `number` with white child windows of the overlay. They share its opacity.
fn number_windows(
    conn: &RustConnection,
    parent: Window,
    white: u32,
    number: u32,
    monitor: &MonitorInfo,
) -> XResult<()> {
    for (x, y, width, height) in digit_rects(number, monitor.width, monitor.height) {
        let segment = conn.generate_id()?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            segment,
            parent,
            x as i16,
            y as i16,
            width as u16,
            height as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            COPY_FROM_PARENT,
            &CreateWindowAux::new().background_pixel(white),
        )?;
        conn.map_window(segment)?;
    }
    Ok(())
}

/// An unmapped black window over `monitor` that lets all input through.
fn overlay(
    conn: &RustConnection,
    atoms: &Atoms,
    root: Window,
    black: u32,
    monitor: &MonitorInfo,
) -> XResult<Window> {
    let window = conn.generate_id()?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        root,
        monitor.x as i16,
        monitor.y as i16,
        monitor.width as u16,
        monitor.height as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        COPY_FROM_PARENT,
        &CreateWindowAux::new()
            .override_redirect(1)
            .background_pixel(black),
    )?;
    conn.shape_rectangles(
        shape::SO::SET,
        shape::SK::INPUT,
        ClipOrdering::UNSORTED,
        window,
        0,
        0,
        &[], // empty: clicks pass through
    )?;
    conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"voidside-overlay\0voidside\0",
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        atoms._NET_WM_WINDOW_TYPE,
        AtomEnum::ATOM,
        &[atoms._NET_WM_WINDOW_TYPE_NOTIFICATION],
    )?;
    // 2: keep compositing, or the compositor might show a fullscreen window opaque.
    conn.change_property32(
        PropMode::REPLACE,
        window,
        atoms._NET_WM_BYPASS_COMPOSITOR,
        AtomEnum::CARDINAL,
        &[2],
    )?;
    Ok(window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_x_names_to_drm_connectors() {
        let connectors = vec![
            ("DP-1".to_string(), vec![1]),
            ("HDMI-A-1".to_string(), vec![2]),
            ("DP-2".to_string(), vec![3]),
            ("DP-3".to_string(), vec![3]),
        ];
        assert_eq!(drm_name("DisplayPort-0", &[1], &connectors), "DP-1");
        assert_eq!(drm_name("HDMI-1", &[2], &connectors), "HDMI-A-1");
        assert_eq!(drm_name("HDMI-1", &[], &connectors), "HDMI-A-1");
        assert_eq!(drm_name("DP-3", &[3], &connectors), "DP-3"); // twins
        assert_eq!(drm_name("LEFT", &[], &connectors), "LEFT");
    }

    #[test]
    fn covering_allows_one_pixel() {
        let monitor = Rect {
            x: 1280,
            y: 0,
            width: 1280,
            height: 720,
        };
        assert!(monitor.covers(monitor));
        assert!(
            Rect {
                x: 1281,
                width: 1278,
                ..monitor
            }
            .covers(monitor)
        );
        assert!(
            !Rect {
                height: 700,
                ..monitor
            }
            .covers(monitor)
        );
        assert!(!monitor.contains(1279, 0) && monitor.contains(1280, 0));
    }
}
