#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod hotkey;
mod ui;

use std::sync::mpsc;

use voidside::{
    app::{Engine, Msg, Status},
    config, platform,
    platform::Request,
};

const HELP: &str = "voidside: dims your other monitors while you play fullscreen

  voidside               start, or open settings if already running
  voidside --background  start without opening a window
  voidside --toggle      pause or resume the running instance
  voidside --quit        stop the running instance
  voidside --headless    run without tray or window
";

fn main() {
    if let Err(e) = run() {
        eprintln!("voidside: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut flag = |name: &str| {
        let before = args.len();
        args.retain(|a| a != name);
        args.len() != before
    };
    let headless = flag("--headless");
    let background = flag("--background");
    let toggle = flag("--toggle");
    let quit = flag("--quit");
    if flag("--help") || !args.is_empty() {
        print!("{HELP}");
        return Ok(());
    }

    let (tx, rx) = mpsc::channel();
    let request = match (quit, toggle) {
        (true, _) => Some(Request::Quit),
        (_, true) => Some(Request::TogglePause),
        _ => None,
    };
    if let Some(request) = request {
        return platform::send_to_running(request).map_err(|e| format!("is Voidside running? {e}"));
    }
    let Some(instance) = platform::claim_instance(tx.clone())? else {
        return platform::send_to_running(Request::ShowSettings);
    };

    let dirs =
        directories::ProjectDirs::from("dev", "voidside", "voidside").ok_or("no home directory")?;
    let config_path = dirs.config_dir().join("config.toml");
    let first_run = !config_path.exists();
    let (settings, was_broken) = config::load(&config_path)
        .map_err(|e| format!("cannot read {}: {e}", config_path.display()))?;
    if was_broken {
        let _ = tx.send(Msg::Problem(
            "The settings file was broken. It is now config.toml.bak; defaults are in use.".into(),
        ));
    } else if first_run && let Err(e) = config::save(&config_path, &settings) {
        let _ = tx.send(Msg::Problem(format!("Could not save settings: {e}")));
    }

    let signal = tx.clone();
    ctrlc::set_handler(move || {
        let _ = signal.send(Msg::Request(Request::Quit));
    })
    .map_err(|e| e.to_string())?;

    let backend = platform::start(tx.clone(), &instance);
    let restore = dirs
        .state_dir()
        .unwrap_or_else(|| dirs.data_local_dir())
        .join("brightness-restore.toml");
    let hotkey_preference = settings.hotkey.clone();
    let engine = Engine::new(settings, config_path, backend, restore);

    if headless {
        engine.run(rx, |_| {});
        return Ok(());
    }

    if background {
        // At login the tray may not be up yet, and an icon registered too early is lost.
        platform::wait_for_tray(&instance);
    }
    // Before any window: the desktop matches the app ID to a desktop entry to find our icon.
    #[cfg(target_os = "linux")]
    if let Err(e) = hotkey::ensure_desktop_entry() {
        eprintln!("voidside: cannot write the desktop entry: {e}");
    }
    ui::refresh_autostart();
    ui::init(tx.clone()).map_err(|e| format!("cannot start the interface: {e}"))?;
    // After the tray has started the toolkit, and before the settings window exists.
    if let Err(e) = slint::set_xdg_app_id("dev.voidside.App") {
        eprintln!("voidside: cannot set the app ID: {e}");
    }
    let _hotkey = hotkey::register(&hotkey_preference, tx.clone());
    let worker = std::thread::spawn(move || {
        engine.run(rx, |status: Option<&Status>| {
            let status = status.cloned();
            let _ = slint::invoke_from_event_loop(move || match status {
                Some(status) => ui::update(status),
                None => ui::show(),
            });
        });
        let _ = slint::quit_event_loop();
    });
    if first_run && !background {
        let _ = tx.send(Msg::Request(Request::ShowSettings));
    }
    let result = slint::run_event_loop_until_quit().map_err(|e| e.to_string());
    // If the loop failed on its own, the engine still has to restore the monitors.
    let _ = tx.send(Msg::Request(Request::Quit));
    let _ = worker.join();
    ui::shutdown();
    result
}
