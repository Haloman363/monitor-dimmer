//! The global pause shortcut. Failure is not fatal: `voidside --toggle` always works.

use std::sync::mpsc::Sender;

use voidside::{app::Msg, platform::Request};

/// Keep the returned value alive for as long as the shortcut should work.
pub fn register(preferred: &str, events: Sender<Msg>) -> Option<Box<dyn std::any::Any>> {
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        let preferred = preferred.to_owned();
        std::thread::spawn(move || {
            if let Err(e) = futures_lite::future::block_on(portal(&preferred, &events)) {
                eprintln!("voidside: no global shortcut: {e}");
            }
        });
        return None;
    }
    native(preferred, events)
        .map_err(|e| eprintln!("voidside: no global shortcut: {e}"))
        .ok()
}

fn native(preferred: &str, events: Sender<Msg>) -> Result<Box<dyn std::any::Any>, String> {
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};

    let key: HotKey = preferred
        .parse()
        .map_err(|e| format!("cannot read {preferred:?}: {e}"))?;
    let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
    manager.register(key).map_err(|e| e.to_string())?;
    let _ = events.send(Msg::HotkeyBound(preferred.to_owned()));
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state == HotKeyState::Pressed {
            let _ = events.send(Msg::Request(Request::TogglePause));
        }
    }));
    Ok(Box::new(manager))
}

/// `Ctrl+Alt+D` in the XDG shortcut syntax, `CTRL+ALT+d`.
#[cfg(target_os = "linux")]
fn xdg_trigger(preferred: &str) -> String {
    preferred
        .split('+')
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => "CTRL".into(),
            "alt" => "ALT".into(),
            "shift" => "SHIFT".into(),
            "super" | "meta" | "win" => "LOGO".into(),
            other => other.to_owned(),
        })
        .collect::<Vec<String>>()
        .join("+")
}

#[cfg(target_os = "linux")]
async fn portal(preferred: &str, events: &Sender<Msg>) -> ashpd::Result<()> {
    use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
    use futures_lite::StreamExt;

    // Host apps must say who they are before using this portal. Older portals lack the call.
    if let Ok(id) = "dev.voidside.App".parse() {
        let _ = ashpd::register_host_app(id).await;
    }
    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session(Default::default()).await?;
    let trigger = xdg_trigger(preferred);
    let wanted = NewShortcut::new("toggle-pause", "Pause or resume dimming")
        .preferred_trigger(Some(trigger.as_str()));
    let mut activated = portal.receive_activated().await?;
    let bound = portal
        .bind_shortcuts(&session, &[wanted], None, Default::default())
        .await?
        .response()?;
    if let Some(shortcut) = bound.shortcuts().first() {
        let _ = events.send(Msg::HotkeyBound(shortcut.trigger_description().to_owned()));
    }
    while activated.next().await.is_some() {
        let _ = events.send(Msg::Request(Request::TogglePause));
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn converts_to_the_xdg_syntax() {
        assert_eq!(super::xdg_trigger("Ctrl+Alt+D"), "CTRL+ALT+d");
        assert_eq!(super::xdg_trigger("Super+Shift+F9"), "LOGO+SHIFT+f9");
    }
}
