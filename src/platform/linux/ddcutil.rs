//! Backlight control through the `ddcutil` command.

use std::{collections::HashMap, io, process::Command};

use crate::brightness::Brightness;

pub struct Ddcutil {
    program: String,
    /// Connector name to I2C bus number.
    buses: HashMap<String, u32>,
}

impl Ddcutil {
    /// `None` when `ddcutil` is missing or finds no monitor.
    pub fn detect() -> Option<Self> {
        // The override lets tests run without real monitors.
        let program = std::env::var("VOIDSIDE_DDCUTIL").unwrap_or_else(|_| "ddcutil".into());
        let out = Command::new(&program)
            .args(["detect", "--terse"])
            .output()
            .ok()?;
        let buses = parse_detect(&String::from_utf8_lossy(&out.stdout));
        (!buses.is_empty()).then_some(Self { program, buses })
    }

    fn run(&self, monitor: &str, args: &[&str]) -> io::Result<String> {
        let bus = self
            .buses
            .get(monitor)
            .ok_or_else(|| io::Error::other("monitor does not answer DDC/CI"))?;
        let out = Command::new(&self.program)
            .arg(format!("--bus={bus}"))
            .args(args)
            .output()?;
        if !out.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&out.stdout).trim().to_owned(),
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl Brightness for Ddcutil {
    fn get(&mut self, monitor: &str) -> io::Result<(u32, u32)> {
        let out = self.run(monitor, &["getvcp", "10", "--terse"])?;
        parse_vcp(&out).ok_or_else(|| io::Error::other(format!("unexpected reply: {out}")))
    }

    fn set(&mut self, monitor: &str, value: u32) -> io::Result<()> {
        self.run(monitor, &["setvcp", "10", &value.to_string()])
            .map(drop)
    }
}

/// Blocks of `I2C bus:  /dev/i2c-4` followed by `DRM connector:  card1-DP-1`.
/// Blocks headed "Invalid display" are skipped.
fn parse_detect(text: &str) -> HashMap<String, u32> {
    let mut buses = HashMap::new();
    let (mut valid, mut bus) = (false, None);
    for line in text.lines() {
        if !line.starts_with(' ') {
            valid = line.starts_with("Display ");
            bus = None;
        } else if let Some(path) = line.trim().strip_prefix("I2C bus:") {
            bus = path
                .trim()
                .strip_prefix("/dev/i2c-")
                .and_then(|n| n.parse().ok());
        } else if let Some(connector) = line.trim().strip_prefix("DRM connector:")
            && valid
            && let (Some(bus), Some((_, name))) = (bus, connector.trim().split_once('-'))
        {
            buses.insert(name.to_owned(), bus);
        }
    }
    buses
}

/// `VCP 10 C 50 100` (code, type, current, maximum).
fn parse_vcp(text: &str) -> Option<(u32, u32)> {
    let mut words = text.split_whitespace().skip_while(|w| *w != "C").skip(1);
    Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ddcutil_output() {
        let detect = "Display 1\n   I2C bus:  /dev/i2c-4\n   DRM connector:  card1-DP-1\n\
                      Invalid display\n   I2C bus:  /dev/i2c-5\n   DRM connector:  card1-DP-2\n";
        assert_eq!(parse_detect(detect), HashMap::from([("DP-1".into(), 4)]));
        assert_eq!(parse_vcp("VCP 10 C 50 100\n"), Some((50, 100)));
        assert_eq!(parse_vcp("VCP 10 ERR\n"), None);
    }
}
