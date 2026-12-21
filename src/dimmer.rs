//! The state machine: desktop events in, dim levels out. No OS calls, no clock of its own.

use std::{collections::BTreeMap, time::Duration};

use crate::config::Settings;

pub enum Event {
    Focus {
        app: String,
        monitor: String,
        fullscreen: bool,
    },
    /// `None` when the pointer is on no known monitor.
    Pointer {
        monitor: Option<String>,
    },
    Monitors(Vec<String>),
    /// Every visible window as `(app, monitor)`.
    Windows(Vec<(String, String)>),
    Pause(bool),
    /// Dim every non-excluded monitor for a moment, so the user can see the level.
    Preview(Duration),
    /// Put its number on one monitor, so the user can tell which screen it is.
    Identify(String),
}

const IDENTIFY: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq)]
pub struct SetDim {
    pub monitor: String,
    pub level: f32,
    pub fade: Duration,
    /// A number to show on the overlay.
    pub label: Option<u32>,
}

#[derive(Default)]
pub struct Dimmer {
    pub settings: Settings,
    monitors: Vec<String>,
    game: Option<String>,
    release_at: Option<Duration>,
    pointer: Option<String>,
    pointer_since: Duration,
    /// Monitors cleared by hover. `None` while the pointer is there, else when to dim again.
    cleared: BTreeMap<String, Option<Duration>>,
    windows: Vec<(String, String)>,
    paused: bool,
    preview_until: Option<Duration>,
    identify: Option<(String, Duration)>,
    applied: BTreeMap<String, (f32, Option<u32>)>,
}

impl Dimmer {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            ..Default::default()
        }
    }

    /// Record an event. Call `update` afterwards.
    pub fn event(&mut self, event: Event, now: Duration) {
        match event {
            Event::Focus {
                app,
                monitor,
                fullscreen,
            } => {
                let never = self
                    .settings
                    .never_dim
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&app));
                if fullscreen && !never {
                    self.game = Some(monitor);
                    self.release_at = None;
                } else if self.game.is_some() && self.release_at.is_none() {
                    self.release_at = Some(now + ms(self.settings.release_delay_ms));
                }
            }
            Event::Pointer { monitor } => {
                if monitor == self.pointer {
                    return;
                }
                let redim_at = now + ms(self.settings.redim_delay_ms);
                if let Some(until) = self.pointer.as_ref().and_then(|m| self.cleared.get_mut(m)) {
                    *until = Some(redim_at);
                }
                if let Some(until) = monitor.as_ref().and_then(|m| self.cleared.get_mut(m)) {
                    *until = None;
                }
                self.pointer = monitor;
                self.pointer_since = now;
            }
            Event::Monitors(monitors) => {
                self.applied.retain(|m, _| monitors.contains(m));
                self.cleared.retain(|m, _| monitors.contains(m));
                self.monitors = monitors;
            }
            Event::Windows(windows) => self.windows = windows,
            Event::Pause(paused) => self.paused = paused,
            Event::Preview(length) => self.preview_until = Some(now + length),
            Event::Identify(monitor) => {
                self.identify = Some((monitor, now + IDENTIFY));
            }
        }
    }

    /// Levels that changed since the last call.
    pub fn update(&mut self, now: Duration) -> Vec<SetDim> {
        if self.preview_until.is_some_and(|t| t <= now) {
            self.preview_until = None;
        }
        if self.identify.as_ref().is_some_and(|(_, t)| *t <= now) {
            self.identify = None;
        }
        if self.release_at.is_some_and(|t| t <= now) {
            self.game = None;
            self.release_at = None;
            self.cleared.clear();
        }
        self.cleared
            .retain(|_, until| until.is_none_or(|t| t > now));
        if let Some((monitor, at)) = self.dwell()
            && at <= now
        {
            self.cleared.insert(monitor, None);
        }

        let mut changes = Vec::new();
        for (index, monitor) in self.monitors.iter().enumerate() {
            let label = self.identifying(monitor).then(|| index as u32 + 1);
            let level = match label {
                Some(_) => 0.85,
                None => self.level(monitor),
            };
            let (old, old_label) = self.applied.get(monitor).copied().unwrap_or_default();
            if level != old || label != old_label {
                let fade = if level > old {
                    self.settings.fade_in_ms
                } else {
                    self.settings.fade_out_ms
                };
                // A number must show at once, however slow the user's fades are.
                let fade = if label.is_some() { 100 } else { fade };
                self.applied.insert(monitor.clone(), (level, label));
                changes.push(SetDim {
                    monitor: monitor.clone(),
                    level,
                    fade: ms(fade),
                    label,
                });
            }
        }
        changes
    }

    /// Forget what was applied, so the next `update` sends every non-zero level again.
    pub fn resend(&mut self) {
        self.applied.clear();
    }

    /// When `update` must run again even if no event arrives.
    pub fn next_wake(&self) -> Option<Duration> {
        let redim = self.cleared.values().flatten().copied();
        let dwell = self.dwell().map(|(_, at)| at);
        redim
            .chain(dwell)
            .chain(self.release_at)
            .chain(self.preview_until)
            .chain(self.identify.as_ref().map(|(_, until)| *until))
            .min()
    }

    pub fn identifying(&self, monitor: &str) -> bool {
        self.identify.as_ref().is_some_and(|(m, _)| m == monitor)
    }

    /// The monitor waiting to be cleared by a resting pointer, and when.
    fn dwell(&self) -> Option<(String, Duration)> {
        let game = self.game.as_ref()?;
        let monitor = self.pointer.as_ref()?;
        (monitor != game && !self.cleared.contains_key(monitor)).then(|| {
            (
                monitor.clone(),
                self.pointer_since + ms(self.settings.hover_dwell_ms),
            )
        })
    }

    fn keeps_bright(&self, monitor: &str) -> bool {
        self.windows.iter().any(|(app, on)| {
            on == monitor
                && self
                    .settings
                    .keep_bright
                    .iter()
                    .any(|entry| app_matches(entry, app))
        })
    }

    fn level(&self, monitor: &String) -> f32 {
        let own = self.settings.monitors.get(monitor);
        let playing = !self.paused
            && self.game.as_ref().is_some_and(|game| game != monitor)
            && !self.cleared.contains_key(monitor)
            && !self.keeps_bright(monitor);
        let dim = (playing || self.preview_until.is_some()) && !own.is_some_and(|m| m.excluded);
        if !dim {
            return 0.0;
        }
        own.and_then(|m| m.level)
            .unwrap_or(self.settings.level)
            .clamp(0.0, 1.0)
    }
}

/// `moonlight` matches `Moonlight` and the flatpak id `com.moonlight_stream.Moonlight`.
pub fn app_matches(entry: &str, class: &str) -> bool {
    let (entry, class) = (entry.to_lowercase(), class.to_lowercase());
    class == entry || class.ends_with(&format!(".{entry}"))
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(monitor: &str, level: f32, fade: u64) -> SetDim {
        SetDim {
            monitor: monitor.into(),
            level,
            fade: ms(fade),
            label: None,
        }
    }

    fn focus(app: &str, monitor: &str, fullscreen: bool) -> Event {
        Event::Focus {
            app: app.into(),
            monitor: monitor.into(),
            fullscreen,
        }
    }

    fn pointer(monitor: &str) -> Event {
        Event::Pointer {
            monitor: Some(monitor.into()),
        }
    }

    fn step(d: &mut Dimmer, event: Event, now: u64) -> Vec<SetDim> {
        d.event(event, ms(now));
        d.update(ms(now))
    }

    /// Three monitors, game fullscreen on A at t=0, pointer on A.
    fn gaming() -> Dimmer {
        let mut d = Dimmer::new(Settings::default());
        step(
            &mut d,
            Event::Monitors(vec!["A".into(), "B".into(), "C".into()]),
            0,
        );
        step(&mut d, pointer("A"), 0);
        step(&mut d, focus("game", "A", true), 0);
        d
    }

    #[test]
    fn fullscreen_dims_the_others() {
        let mut d = Dimmer::new(Settings::default());
        step(&mut d, Event::Monitors(vec!["A".into(), "B".into()]), 0);
        assert_eq!(
            step(&mut d, focus("game", "A", true), 0),
            [set("B", 0.7, 400)]
        );
        assert_eq!(d.update(ms(10)), []);
    }

    #[test]
    fn hover_clears_only_that_monitor_then_redims() {
        let mut d = gaming();
        assert_eq!(step(&mut d, pointer("B"), 1000), []);
        assert_eq!(d.next_wake(), Some(ms(1150)));
        assert_eq!(d.update(ms(1150)), [set("B", 0.0, 150)]);
        assert_eq!(step(&mut d, pointer("A"), 2000), []);
        assert_eq!(d.next_wake(), Some(ms(4000)));
        assert_eq!(d.update(ms(4000)), [set("B", 0.7, 400)]);
        assert_eq!(d.next_wake(), None);
    }

    #[test]
    fn passing_over_a_monitor_does_not_clear_it() {
        let mut d = gaming();
        step(&mut d, pointer("B"), 1000);
        assert_eq!(step(&mut d, pointer("C"), 1100), []);
        assert_eq!(d.update(ms(1250)), [set("C", 0.0, 150)]);
    }

    #[test]
    fn returning_before_the_delay_keeps_it_clear() {
        let mut d = gaming();
        step(&mut d, pointer("B"), 1000);
        d.update(ms(1150));
        step(&mut d, pointer("A"), 2000);
        step(&mut d, pointer("B"), 3000);
        assert_eq!(d.update(ms(5000)), []);
    }

    #[test]
    fn leaving_the_game_clears_after_a_delay() {
        let mut d = gaming();
        assert_eq!(step(&mut d, focus("editor", "B", false), 1000), []);
        assert_eq!(d.next_wake(), Some(ms(1300)));
        assert_eq!(d.update(ms(1300)), [set("B", 0.0, 150), set("C", 0.0, 150)]);
    }

    #[test]
    fn quick_focus_blip_is_ignored() {
        let mut d = gaming();
        step(&mut d, focus("popup", "B", false), 1000);
        assert_eq!(step(&mut d, focus("game", "A", true), 1100), []);
        assert_eq!(d.update(ms(2000)), []);
    }

    #[test]
    fn never_dim_app_does_not_trigger() {
        let mut d = Dimmer::new(Settings {
            never_dim: vec!["mpv".into()],
            ..Default::default()
        });
        step(&mut d, Event::Monitors(vec!["A".into(), "B".into()]), 0);
        assert_eq!(step(&mut d, focus("mpv", "A", true), 0), []);
    }

    #[test]
    fn keep_bright_app_shields_its_monitor() {
        let mut d = Dimmer::new(Settings {
            keep_bright: vec!["moonlight".into()],
            ..Default::default()
        });
        step(
            &mut d,
            Event::Monitors(vec!["A".into(), "B".into(), "C".into()]),
            0,
        );
        step(&mut d, focus("game", "A", true), 0);
        let win = |app: &str, m: &str| vec![(app.to_string(), m.to_string())];
        let shown = step(
            &mut d,
            Event::Windows(win("com.moonlight_stream.Moonlight", "B")),
            100,
        );
        assert_eq!(shown, [set("B", 0.0, 150)]);
        assert_eq!(
            step(&mut d, Event::Windows(vec![]), 200),
            [set("B", 0.7, 400)]
        );
    }

    #[test]
    fn pause_clears_and_resume_dims() {
        let mut d = gaming();
        assert_eq!(
            step(&mut d, Event::Pause(true), 1000),
            [set("B", 0.0, 150), set("C", 0.0, 150)]
        );
        assert_eq!(
            step(&mut d, Event::Pause(false), 2000),
            [set("B", 0.7, 400), set("C", 0.7, 400)]
        );
    }

    #[test]
    fn preview_dims_everything_briefly() {
        let mut d = Dimmer::new(Settings::default());
        step(&mut d, Event::Monitors(vec!["A".into()]), 0);
        assert_eq!(
            step(&mut d, Event::Preview(ms(3000)), 0),
            [set("A", 0.7, 400)]
        );
        assert_eq!(d.next_wake(), Some(ms(3000)));
        assert_eq!(d.update(ms(3000)), [set("A", 0.0, 150)]);
    }

    #[test]
    fn per_monitor_level_and_exclusion() {
        let mut settings = Settings::default();
        settings.monitors.insert(
            "B".into(),
            crate::config::Monitor {
                level: Some(0.9),
                ..Default::default()
            },
        );
        settings.monitors.insert(
            "C".into(),
            crate::config::Monitor {
                level: None,
                excluded: true,
                ..Default::default()
            },
        );
        let mut d = Dimmer::new(settings);
        step(
            &mut d,
            Event::Monitors(vec!["A".into(), "B".into(), "C".into()]),
            0,
        );
        assert_eq!(
            step(&mut d, focus("game", "A", true), 0),
            [set("B", 0.9, 400)]
        );
    }

    #[test]
    fn replugged_monitor_is_dimmed_again() {
        let mut d = gaming();
        step(&mut d, Event::Monitors(vec!["A".into(), "C".into()]), 1000);
        let back = Event::Monitors(vec!["A".into(), "B".into(), "C".into()]);
        assert_eq!(step(&mut d, back, 2000), [set("B", 0.7, 400)]);
    }

    #[test]
    fn identify_numbers_only_that_monitor_then_restores() {
        let mut d = gaming();
        let shown = SetDim {
            label: Some(2),
            ..set("B", 0.85, 100)
        };
        // B is already dimmed by the game; the number still has to appear.
        assert_eq!(step(&mut d, Event::Identify("B".into()), 1000), [shown]);
        assert_eq!(d.next_wake(), Some(ms(4000)));
        assert_eq!(d.update(ms(4000)), [set("B", 0.7, 150)]);
    }
}
