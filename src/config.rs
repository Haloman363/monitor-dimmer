//! Settings file: load, save, and survive a broken one.

use std::{collections::BTreeMap, fs, io, path::Path};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Dim level for monitors without their own entry, 0.0 to 1.0.
    pub level: f32,
    pub fade_in_ms: u64,
    pub fade_out_ms: u64,
    pub hover_dwell_ms: u64,
    pub redim_delay_ms: u64,
    pub release_delay_ms: u64,
    /// Preferred pause shortcut. The desktop may bind a different one.
    pub hotkey: String,
    pub never_dim: Vec<String>,
    /// Apps whose windows keep their monitor undimmed while a game runs.
    pub keep_bright: Vec<String>,
    // Tables must come after plain values in TOML.
    pub monitors: BTreeMap<String, Monitor>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Monitor {
    pub level: Option<f32>,
    pub excluded: bool,
    pub method: Method,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    #[default]
    Overlay,
    /// DDC/CI: change the real backlight.
    Backlight,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            level: 0.7,
            fade_in_ms: 400,
            fade_out_ms: 150,
            hover_dwell_ms: 150,
            redim_delay_ms: 2000,
            release_delay_ms: 300,
            hotkey: "Ctrl+Alt+D".into(),
            never_dim: Vec::new(),
            keep_bright: Vec::new(),
            monitors: BTreeMap::new(),
        }
    }
}

/// Returns the settings and, if the file was broken, `true` after renaming it to `.bak`.
pub fn load(path: &Path) -> io::Result<(Settings, bool)> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Settings::default(), false)),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => String::from("\0"),
        Err(e) => return Err(e),
    };
    match toml::from_str(&text) {
        Ok(settings) => Ok((settings, false)),
        Err(_) => {
            fs::rename(path, path.with_extension("toml.bak"))?;
            Ok((Settings::default(), true))
        }
    }
}

pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = toml::to_string_pretty(settings).map_err(io::Error::other)?;
    // Write beside, then rename, so a crash cannot leave half a file.
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, text)?;
    fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_missing_and_broken() {
        let dir = std::env::temp_dir().join(format!("voidside-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        assert_eq!(load(&path).unwrap(), (Settings::default(), false));

        let mut settings = Settings {
            level: 0.5,
            never_dim: vec!["mpv".into()],
            ..Default::default()
        };
        settings.monitors.insert(
            "DP-1".into(),
            Monitor {
                level: Some(0.9),
                excluded: true,
                method: Method::Backlight,
            },
        );
        save(&path, &settings).unwrap();
        assert_eq!(load(&path).unwrap(), (settings, false));

        fs::write(&path, "level = [").unwrap();
        assert_eq!(load(&path).unwrap(), (Settings::default(), true));
        assert_eq!(
            fs::read_to_string(dir.join("config.toml.bak")).unwrap(),
            "level = ["
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
