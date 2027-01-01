//! The Linux tray icon, straight over D-Bus, so an idle Voidside needs no GUI toolkit.

use std::sync::mpsc::Sender;

use ksni::{
    Icon, MenuItem, ToolTip,
    blocking::{Handle, TrayMethods},
    menu::StandardItem,
};
use voidside::{app::Msg, platform::Request};

// 64x64 ARGB renderings of icon.svg and tray-paused.svg. If a test says they are out of date, run
// UPDATE_ICONS=1 cargo test icons
const ACTIVE: &[u8] = include_bytes!("../assets/tray.argb");
const PAUSED: &[u8] = include_bytes!("../assets/tray-paused.argb");
const _: () = assert!(ACTIVE.len() == 64 * 64 * 4 && PAUSED.len() == ACTIVE.len());

struct Item {
    events: Sender<Msg>,
    paused: bool,
    last_app: Option<String>,
}

impl Item {
    fn entry(label: String, msg: fn() -> Msg) -> MenuItem<Self> {
        StandardItem {
            // A single underscore would mark the next letter as the access key.
            label: label.replace('_', "__"),
            activate: Box::new(move |item: &mut Self| {
                let _ = item.events.send(msg());
            }),
            ..Default::default()
        }
        .into()
    }
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "voidside".into()
    }

    fn title(&self) -> String {
        "Voidside".into()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: if self.paused {
                "Voidside (paused)".into()
            } else {
                "Voidside".into()
            },
            ..Default::default()
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let data = if self.paused { PAUSED } else { ACTIVE };
        vec![Icon {
            width: 64,
            height: 64,
            data: data.to_vec(),
        }]
    }

    fn activate(&mut self, _: i32, _: i32) {
        let _ = self.events.send(Msg::Request(Request::ShowSettings));
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let pause = if self.paused {
            "Resume dimming"
        } else {
            "Pause dimming"
        };
        let mut menu = vec![Self::entry(pause.into(), || {
            Msg::Request(Request::TogglePause)
        })];
        if let Some(app) = &self.last_app {
            menu.push(Self::entry(format!("Never dim for {app}"), || {
                Msg::NeverDimLast
            }));
        }
        menu.push(MenuItem::Separator);
        menu.push(Self::entry("Settings…".into(), || {
            Msg::Request(Request::ShowSettings)
        }));
        menu.push(Self::entry("Quit".into(), || Msg::Request(Request::Quit)));
        menu
    }
}

pub struct Tray(Handle<Item>);

impl Tray {
    pub fn start(events: Sender<Msg>) -> Result<Self, ksni::Error> {
        let item = Item {
            events,
            paused: false,
            last_app: None,
        };
        // At login the desktop's tray may start after us; the icon then appears when it does.
        item.assume_sni_available(true).spawn().map(Self)
    }

    pub fn update(&self, paused: bool, last_app: Option<String>) {
        self.0.update(|item| {
            item.paused = paused;
            item.last_app = last_app;
        });
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.0.shutdown().wait();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn icons_match_their_svgs() {
        for (svg, argb) in [("icon", "tray"), ("tray-paused", "tray-paused")] {
            let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
            let svg = std::fs::read(assets.join(svg).with_extension("svg")).unwrap();
            let image = slint::Image::load_from_svg_data(&svg).unwrap();
            let mut pixels = image.to_rgba8().unwrap().as_bytes().to_vec();
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.rotate_right(1);
            }
            let file = assets.join(argb).with_extension("argb");
            if std::env::var_os("UPDATE_ICONS").is_some() {
                std::fs::write(&file, &pixels).unwrap();
            }
            assert!(
                std::fs::read(&file).unwrap() == pixels,
                "{argb}.argb is out of date"
            );
        }
    }
}
