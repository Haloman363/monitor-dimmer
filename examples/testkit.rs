//! End-to-end test helper for nested compositors.
//!   testkit window <app-id> <output> <fullscreen|maximized|normal> <seconds>
//!   testkit pointer <x> <y> [click]    (KWin only: fake input)
//!   testkit virtual-pointer <width> <height>   (wlroots: moves and clicks read from stdin)

#[cfg(target_os = "linux")]
mod linux {
    use std::time::{Duration, Instant};

    use smithay_client_toolkit::{
        compositor::{CompositorHandler, CompositorState},
        delegate_registry,
        dispatch2::Dispatch2,
        output::{OutputHandler, OutputState},
        registry::{ProvidesRegistryState, RegistryState},
        registry_handlers,
        shell::{
            WaylandSurface,
            xdg::{
                XdgShell,
                window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            },
        },
        shm::{Shm, ShmHandler, slot::SlotPool},
    };
    use wayland_client::{
        Connection, Proxy, QueueHandle,
        globals::registry_queue_init,
        protocol::{wl_output, wl_pointer::ButtonState, wl_shm, wl_surface},
    };
    use wayland_protocols::wp::viewporter::client::{
        wp_viewport::WpViewport, wp_viewporter::WpViewporter,
    };
    use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
        zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };

    struct State {
        registry: RegistryState,
        outputs: OutputState,
        shm: Shm,
        pool: SlotPool,
        viewport: Option<WpViewport>,
        closed: bool,
    }

    struct Ignore;
    impl<I: Proxy> Dispatch2<I, State> for Ignore {
        fn event(&self, _: &mut State, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<State>) {
        }
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let conn = Connection::connect_to_env().expect("Wayland display");
        let (globals, mut queue) = registry_queue_init::<State>(&conn).expect("registry");
        let qh = queue.handle();
        let shm = Shm::bind(&globals, &qh).expect("wl_shm");
        let mut state = State {
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, &qh),
            pool: SlotPool::new(64, &shm).expect("pool"),
            shm,
            viewport: None,
            closed: false,
        };
        queue.roundtrip(&mut state).expect("roundtrip");
        queue.roundtrip(&mut state).expect("roundtrip");

        match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["pointer", x, y, ref click @ ..] => {
                let input: OrgKdeKwinFakeInput =
                    globals.bind(&qh, 4..=4, Ignore).expect("fake input");
                input.authenticate("voidside-testkit".into(), "test".into());
                input.pointer_motion_absolute(x.parse().expect("x"), y.parse().expect("y"));
                if click == ["click"] {
                    const LEFT_BUTTON: u32 = 0x110;
                    queue.roundtrip(&mut state).expect("roundtrip");
                    // Toolkits want to see the pointer arrive, then press, then release.
                    for state_of_button in [1, 0] {
                        std::thread::sleep(Duration::from_millis(150));
                        input.button(LEFT_BUTTON, state_of_button);
                        queue.roundtrip(&mut state).expect("roundtrip");
                    }
                }
                queue.roundtrip(&mut state).expect("roundtrip");
            }
            // Real input for wlroots compositors: stdin lines "<x> <y>" or "click". The layout's
            // size is needed to scale positions. Runs until stdin closes.
            ["virtual-pointer", width, height] => {
                let manager: ZwlrVirtualPointerManagerV1 =
                    globals.bind(&qh, 1..=1, Ignore).expect("virtual pointer");
                let pointer: ZwlrVirtualPointerV1 =
                    manager.create_virtual_pointer(None, &qh, Ignore);
                let (width, height) = (
                    width.parse().expect("width"),
                    height.parse().expect("height"),
                );
                queue.roundtrip(&mut state).expect("roundtrip");
                let start = Instant::now();
                let time = || start.elapsed().as_millis() as u32;
                for line in std::io::stdin().lines() {
                    let line = line.expect("stdin");
                    if line == "click" {
                        const LEFT_BUTTON: u32 = 0x110;
                        pointer.button(time(), LEFT_BUTTON, ButtonState::Pressed);
                        pointer.frame();
                        pointer.button(time(), LEFT_BUTTON, ButtonState::Released);
                    } else {
                        let (x, y) = line.split_once(' ').expect("x y");
                        let (x, y) = (x.parse().expect("x"), y.parse().expect("y"));
                        pointer.motion_absolute(time(), x, y, width, height);
                    }
                    pointer.frame();
                    queue.roundtrip(&mut state).expect("roundtrip");
                }
            }
            ["window", app_id, output, mode, seconds] => {
                let compositor = CompositorState::bind(&globals, &qh).expect("compositor");
                let shell = XdgShell::bind(&globals, &qh).expect("xdg shell");
                let viewporter: WpViewporter =
                    globals.bind(&qh, 1..=1, Ignore).expect("viewporter");
                let target = state
                    .outputs
                    .outputs()
                    .find(|o| state.outputs.info(o).and_then(|i| i.name).as_deref() == Some(output))
                    .expect("no such output");
                let surface = compositor.create_surface(&qh);
                state.viewport = Some(viewporter.get_viewport(&surface, &qh, Ignore));
                let window = shell.create_window(surface, WindowDecorations::RequestServer, &qh);
                window.set_app_id(app_id);
                window.set_title(app_id);
                match mode {
                    "fullscreen" => window.set_fullscreen(Some(&target)),
                    "maximized" => window.set_maximized(),
                    _ => {}
                }
                window.commit();
                let end = Instant::now() + Duration::from_secs(seconds.parse().expect("seconds"));
                while !state.closed && Instant::now() < end {
                    queue.roundtrip(&mut state).expect("roundtrip");
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            _ => panic!("usage: testkit window|pointer|virtual-pointer ..."),
        }
    }

    impl WindowHandler for State {
        fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
            self.closed = true;
        }
        fn configure(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            window: &Window,
            configure: WindowConfigure,
            _: u32,
        ) {
            let width = configure.new_size.0.map_or(640, |v| v.get()) as i32;
            let height = configure.new_size.1.map_or(480, |v| v.get()) as i32;
            let (buffer, canvas) = self
                .pool
                .create_buffer(1, 1, 4, wl_shm::Format::Argb8888)
                .expect("buffer");
            canvas[..4].fill(255); // opaque white, so dimming is measurable
            let surface = window.wl_surface();
            buffer.attach_to(surface).expect("attach");
            if let Some(viewport) = &self.viewport {
                viewport.set_destination(width, height);
            }
            surface.damage_buffer(0, 0, 1, 1);
            window.commit();
        }
    }

    impl CompositorHandler for State {
        fn scale_factor_changed(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: i32,
        ) {
        }
        fn transform_changed(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: wl_output::Transform,
        ) {
        }
        fn frame(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: u32,
        ) {
        }
        fn surface_enter(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: &wl_output::WlOutput,
        ) {
        }
        fn surface_leave(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: &wl_output::WlOutput,
        ) {
        }
    }
    impl OutputHandler for State {
        fn output_state(&mut self) -> &mut OutputState {
            &mut self.outputs
        }
        fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
        fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        }
        fn output_destroyed(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: wl_output::WlOutput,
        ) {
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
        registry_handlers![OutputState];
    }
    delegate_registry!(State);
    smithay_client_toolkit::delegate_dispatch2!(State);
}

fn main() {
    #[cfg(target_os = "linux")]
    linux::main();
}
