//! Click-through black layer-shell surfaces, shared by the Wayland compositors.
//!
//! Each overlay is one 1x1 buffer stretched by the viewporter, so a fade step costs four bytes.

use std::{
    collections::HashMap,
    thread::JoinHandle,
    time::{Duration, Instant},
};

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            self, EventLoop, LoopHandle,
            channel::{Channel, Sender},
            timer::{TimeoutAction, Timer},
        },
        calloop_wayland_source::WaylandSource,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{Capability, SeatHandler, SeatState},
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use wayland_client::{
    Connection, Proxy, QueueHandle,
    globals::registry_queue_init,
    protocol::{
        wl_output::WlOutput, wl_pointer::WlPointer, wl_seat::WlSeat, wl_shm, wl_surface::WlSurface,
    },
};
use wayland_protocols::{
    ext::{
        image_capture_source::v1::client::{
            ext_image_capture_source_v1::ExtImageCaptureSourceV1,
            ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        },
        image_copy_capture::v1::client::{
            ext_image_copy_capture_cursor_session_v1::{
                self as cursor_session, ExtImageCopyCaptureCursorSessionV1,
            },
            ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
        },
    },
    wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

use crate::{
    app::Msg,
    dimmer::SetDim,
    platform::{Events, MonitorInfo, digit_rects},
};

const FRAME: Duration = Duration::from_millis(16);

enum Command {
    Dim(SetDim),
    WatchPointer(std::sync::mpsc::Sender<bool>),
    Quit,
}

/// Handle to the overlay thread. Dropping it removes every overlay.
pub struct Overlay {
    tx: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Overlay {
    pub fn set(&self, change: &SetDim) {
        let _ = self.tx.send(Command::Dim(change.clone()));
    }

    /// Report which monitor holds the pointer (`Msg::Pointer`), for compositors that cannot be
    /// asked. It takes no input: it watches the cursor through ext-image-copy-capture.
    pub fn watch_pointer(&self) -> Result<(), String> {
        let (reply, answer) = std::sync::mpsc::channel();
        let _ = self.tx.send(Command::WatchPointer(reply));
        match answer.recv() {
            Ok(true) => Ok(()),
            _ => Err("this compositor cannot report the cursor (Sway needs 1.11)".into()),
        }
    }

    /// Also reports monitors (`Msg::Monitors`) as they come and go.
    pub fn start(events: Events) -> Result<Self, String> {
        let (tx, rx) = calloop::channel::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            if let Err(e) = run(events.clone(), rx, &ready_tx)
                && ready_tx.send(Err(e.clone())).is_err()
            {
                let _ = events.send(Msg::Problem(format!("Overlays stopped: {e}")));
            }
        });
        ready_rx
            .recv()
            .map_err(|_| "overlay thread stopped".to_string())??;
        Ok(Self {
            tx,
            thread: Some(thread),
        })
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    events: Events,
    commands: Channel<Command>,
    ready: &std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland display: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| text(&e))?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<State> = EventLoop::try_new().map_err(|e| text(&e))?;

    let shm = Shm::bind(&globals, &qh).map_err(|e| text(&e))?;
    let mut state = State {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh).map_err(|e| text(&e))?,
        layer_shell: LayerShell::bind(&globals, &qh)
            .map_err(|_| "this compositor has no layer-shell support".to_string())?,
        viewporter: globals
            .bind(&qh, 1..=1, Ignore)
            .map_err(|_| "this compositor has no viewporter support".to_string())?,
        pool: SlotPool::new(64, &shm).map_err(|e| text(&e))?,
        shm,
        surfaces: HashMap::new(),
        events,
        reported: Vec::new(),
        handle: event_loop.handle(),
        ticking: false,
        quit: false,
        seats: SeatState::new(&globals, &qh),
        cursor: globals
            .bind(&qh, 1..=1, Ignore)
            .ok()
            .zip(globals.bind(&qh, 1..=1, Ignore).ok())
            .map(|(sources, capture)| Cursor {
                sources,
                capture,
                pointer: None,
                watching: false,
                outputs: HashMap::new(),
                on: None,
            }),
    };
    queue.roundtrip(&mut state).map_err(|e| text(&e))?;
    queue.roundtrip(&mut state).map_err(|e| text(&e))?;
    state.report_monitors();

    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| text(&e))?;
    event_loop
        .handle()
        .insert_source(commands, move |event, _, state: &mut State| match event {
            calloop::channel::Event::Msg(Command::Dim(change)) => state.dim(&qh, change),
            calloop::channel::Event::Msg(Command::WatchPointer(reply)) => {
                if let Some(cursor) = &mut state.cursor {
                    cursor.watching = true;
                }
                state.watch_cursor(&qh);
                let _ = reply.send(state.cursor.is_some());
            }
            _ => state.quit = true,
        })
        .map_err(|e| text(&e))?;
    let _ = ready.send(Ok(()));

    while !state.quit {
        event_loop
            .dispatch(None, &mut state)
            .map_err(|e| text(&e))?;
    }
    state.surfaces.clear();
    let _ = conn.roundtrip();
    Ok(())
}

struct Surface {
    layer: LayerSurface,
    viewport: WpViewport,
    /// Set once the compositor has told us the size.
    size: Option<(i32, i32)>,
    from: f32,
    to: f32,
    started: Instant,
    fade: Duration,
    label: Option<u32>,
    drawn: Option<(u8, Option<u32>)>,
}

impl Surface {
    fn level(&self) -> f32 {
        if self.fade.is_zero() {
            return self.to;
        }
        let t = (self.started.elapsed().as_secs_f32() / self.fade.as_secs_f32()).min(1.0);
        self.from + (self.to - self.from) * t
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.viewport.destroy();
    }
}

struct State {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    viewporter: WpViewporter,
    pool: SlotPool,
    shm: Shm,
    surfaces: HashMap<String, Surface>,
    events: Events,
    reported: Vec<MonitorInfo>,
    handle: LoopHandle<'static, State>,
    ticking: bool,
    quit: bool,
    seats: SeatState,
    /// `None` when the compositor lacks the protocols.
    cursor: Option<Cursor>,
}

struct Cursor {
    sources: ExtOutputImageCaptureSourceManagerV1,
    capture: ExtImageCopyCaptureManagerV1,
    pointer: Option<WlPointer>,
    watching: bool,
    /// One cursor session per output.
    outputs: HashMap<String, CursorSession>,
    /// The monitor last reported.
    on: Option<String>,
}

struct CursorSession {
    session: ExtImageCopyCaptureCursorSessionV1,
    source: ExtImageCaptureSourceV1,
    /// The cursor image overlaps the output.
    entered: bool,
    /// The hotspot is on it too. wlroots skips `position` when it has not changed since last
    /// time, so this outlives `leave`.
    hotspot: bool,
}

impl Cursor {
    fn forget(&mut self, name: &str) {
        if let Some(s) = self.outputs.remove(name) {
            s.session.destroy();
            s.source.destroy();
        }
    }

    /// The monitor under the pointer, if it differs from the last one reported.
    fn moved(&mut self) -> Option<Option<String>> {
        let now = self
            .outputs
            .iter()
            .find(|(_, s)| s.entered && s.hotspot)
            .map(|(name, _)| name.clone());
        (now != self.on).then(|| {
            self.on = now.clone();
            now
        })
    }
}

impl State {
    /// Give every output a cursor session, once there is a pointer to follow.
    fn watch_cursor(&mut self, qh: &QueueHandle<Self>) {
        let Some(cursor) = &mut self.cursor else {
            return;
        };
        if !cursor.watching {
            return;
        }
        if cursor.pointer.is_none() {
            // Asking a seat without a pointer is a protocol error, so check first.
            cursor.pointer = self.seats.seats().find_map(|seat| {
                let has = self.seats.info(&seat)?.has_pointer;
                has.then(|| seat.get_pointer(qh, Ignore))
            });
        }
        let Some(pointer) = &cursor.pointer else {
            return;
        };
        for output in self.outputs.outputs() {
            let Some(name) = self.outputs.info(&output).and_then(|i| i.name) else {
                continue;
            };
            if cursor.outputs.contains_key(&name) {
                continue;
            }
            let source = cursor.sources.create_source(&output, qh, Ignore);
            let session = cursor.capture.create_pointer_cursor_session(
                &source,
                pointer,
                qh,
                CursorOn(name.clone()),
            );
            let (entered, hotspot) = (false, true);
            cursor.outputs.insert(
                name,
                CursorSession {
                    session,
                    source,
                    entered,
                    hotspot,
                },
            );
        }
    }

    fn update_cursor(&mut self, name: &str, update: impl FnOnce(&mut CursorSession)) {
        let Some(cursor) = &mut self.cursor else {
            return;
        };
        if let Some(session) = cursor.outputs.get_mut(name) {
            update(session);
        }
        if let Some(monitor) = cursor.moved() {
            let _ = self.events.send(Msg::Pointer(monitor));
        }
    }

    /// Size of an output's buffer in pixels, after rotation.
    fn pixels(&self, name: &str) -> Option<(i32, i32)> {
        use wayland_client::protocol::wl_output::Transform;
        let info = self.outputs.info(&self.output_named(name)?)?;
        let (w, h) = info.modes.iter().find(|m| m.current)?.dimensions;
        Some(match info.transform {
            Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270 => {
                (h, w)
            }
            _ => (w, h),
        })
    }

    fn output_named(&self, name: &str) -> Option<WlOutput> {
        self.outputs
            .outputs()
            .find(|o| self.outputs.info(o).and_then(|i| i.name).as_deref() == Some(name))
    }

    fn report_monitors(&mut self) {
        let mut monitors: Vec<MonitorInfo> = self
            .outputs
            .outputs()
            .filter_map(|o| {
                let info = self.outputs.info(&o)?;
                let (x, y) = info.logical_position.unwrap_or(info.location);
                let (width, height) = info.logical_size.unwrap_or_default();
                Some(MonitorInfo {
                    name: info.name?,
                    x,
                    y,
                    width,
                    height,
                })
            })
            .collect();
        monitors.sort_by_key(|m| (m.x, m.y));
        if monitors != self.reported {
            self.reported = monitors.clone();
            let _ = self.events.send(Msg::Monitors(monitors));
        }
    }

    fn dim(&mut self, qh: &QueueHandle<Self>, change: SetDim) {
        if !self.surfaces.contains_key(&change.monitor) {
            if change.level <= 0.0 {
                return;
            }
            let Some(output) = self.output_named(&change.monitor) else {
                return;
            };
            let Ok(region) = Region::new(&self.compositor) else {
                return;
            };
            let surface = self.compositor.create_surface(qh);
            surface.set_input_region(Some(region.wl_region())); // empty: clicks pass through
            let viewport = self.viewporter.get_viewport(&surface, qh, Ignore);
            let layer = self.layer_shell.create_layer_surface(
                qh,
                surface,
                Layer::Overlay,
                Some("voidside"),
                Some(&output),
            );
            layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
            layer.set_exclusive_zone(-1);
            layer.commit();
            self.surfaces.insert(
                change.monitor.clone(),
                Surface {
                    layer,
                    viewport,
                    size: None,
                    from: 0.0,
                    to: 0.0,
                    started: Instant::now(),
                    fade: Duration::ZERO,
                    label: None,
                    drawn: None,
                },
            );
        }
        if let Some(surface) = self.surfaces.get_mut(&change.monitor) {
            surface.from = surface.level();
            surface.to = change.level.clamp(0.0, 1.0);
            surface.started = Instant::now();
            surface.fade = change.fade;
            surface.label = change.label;
        }
        self.animate();
        if !self.ticking {
            let timer = Timer::from_duration(FRAME);
            self.ticking = self
                .handle
                .insert_source(timer, |_, _, state: &mut State| {
                    if state.animate() {
                        TimeoutAction::ToDuration(FRAME)
                    } else {
                        state.ticking = false;
                        TimeoutAction::Drop
                    }
                })
                .is_ok();
        }
    }

    /// Draw every surface at its current level. Returns whether a fade is still running.
    fn animate(&mut self) -> bool {
        let mut fading = false;
        let mut gone = Vec::new();
        for (name, surface) in &mut self.surfaces {
            let level = surface.level();
            if level != surface.to {
                fading = true;
            } else if surface.to == 0.0 {
                gone.push(name.clone());
                continue;
            }
            draw(&mut self.pool, surface, level);
        }
        for name in gone {
            // Destroyed, not hidden: an idle overlay must cost the compositor nothing.
            self.surfaces.remove(&name);
        }
        fading
    }
}

fn draw(pool: &mut SlotPool, surface: &mut Surface, level: f32) {
    let Some((width, height)) = surface.size else {
        return;
    };
    let alpha = (level * 255.0).round() as u8;
    let key = (alpha, surface.label);
    if surface.drawn == Some(key) {
        return;
    }
    // One stretched pixel is enough for plain black; a number needs a buffer of the full size.
    let (w, h) = match surface.label {
        Some(_) => (width, height),
        None => (1, 1),
    };
    let Ok((buffer, canvas)) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else {
        return;
    };
    canvas.as_chunks_mut::<4>().0.fill([0, 0, 0, alpha]); // premultiplied black
    for (x, y, rw, rh) in surface.label.iter().flat_map(|n| digit_rects(*n, w, h)) {
        for row in y.max(0)..(y + rh).min(h) {
            let at = |x: i32| ((row * w + x.clamp(0, w)) * 4) as usize;
            canvas[at(x)..at(x + rw)].fill(alpha); // premultiplied white
        }
    }
    let wl = surface.layer.wl_surface();
    if buffer.attach_to(wl).is_ok() {
        surface.viewport.set_destination(width, height);
        wl.damage_buffer(0, 0, w, h);
        surface.layer.commit();
        surface.drawn = Some(key);
    }
}

/// User data for objects whose events we do not need.
struct Ignore;

impl<I: Proxy> Dispatch2<I, State> for Ignore {
    fn event(&self, _: &mut State, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<State>) {}
}

impl LayerShellHandler for State {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.surfaces
            .retain(|_, s| s.layer.wl_surface() != layer.wl_surface());
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let (width, height) = configure.new_size;
        let found = self
            .surfaces
            .values_mut()
            .find(|s| s.layer.wl_surface() == layer.wl_surface());
        if let Some(surface) = found {
            surface.size = Some((width.max(1) as i32, height.max(1) as i32));
            surface.drawn = None;
            let level = surface.level();
            draw(&mut self.pool, surface, level);
        }
    }
}

impl CompositorHandler for State {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: wayland_client::protocol::wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: WlOutput) {
        self.report_monitors();
        self.watch_cursor(qh);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        self.report_monitors();
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        let name = self.outputs.info(&output).and_then(|i| i.name);
        if let Some(name) = &name {
            self.surfaces.remove(name);
            if let Some(cursor) = &mut self.cursor {
                cursor.forget(name);
            }
            self.update_cursor(name, |_| {});
        }
        // The dying output may still be listed, so filter it out here.
        let monitors: Vec<_> = self
            .reported
            .iter()
            .filter(|m| Some(&m.name) != name.as_ref())
            .cloned()
            .collect();
        self.reported = monitors.clone();
        let _ = self.events.send(Msg::Monitors(monitors));
    }
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: WlSeat, _: Capability) {
        self.watch_cursor(qh);
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Some(cursor) = &mut self.cursor
        {
            let names: Vec<_> = cursor.outputs.keys().cloned().collect();
            for name in names {
                cursor.forget(&name);
            }
            cursor.pointer = None;
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

/// Events of the cursor session for the named output.
struct CursorOn(String);

impl Dispatch2<ExtImageCopyCaptureCursorSessionV1, State> for CursorOn {
    fn event(
        &self,
        state: &mut State,
        _: &ExtImageCopyCaptureCursorSessionV1,
        event: cursor_session::Event,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        match event {
            cursor_session::Event::Enter => {
                state.update_cursor(&self.0, |s| s.entered = true);
            }
            cursor_session::Event::Leave => {
                state.update_cursor(&self.0, |s| s.entered = false);
            }
            cursor_session::Event::Position { x, y } => {
                let inside = state
                    .pixels(&self.0)
                    .is_none_or(|(w, h)| x >= 0 && y >= 0 && x < w && y < h);
                state.update_cursor(&self.0, |s| s.hotspot = inside);
            }
            _ => {}
        }
    }
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(State);
smithay_client_toolkit::delegate_dispatch2!(State);
