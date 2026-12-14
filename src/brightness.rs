//! Backlight dimming over DDC/CI. The original brightness goes to disk before any change.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
    thread::JoinHandle,
};

/// Raw brightness access, per platform. Calls may block for a long time.
pub trait Brightness: Send {
    /// (current, maximum)
    fn get(&mut self, monitor: &str) -> io::Result<(u32, u32)>;
    fn set(&mut self, monitor: &str, value: u32) -> io::Result<()>;
}

/// A worker thread, because one DDC write takes tens of milliseconds.
pub struct Backlight {
    tx: Option<Sender<(String, f32)>>,
    worker: Option<JoinHandle<()>>,
}

impl Backlight {
    pub fn start(device: Box<dyn Brightness>, journal: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel::<(String, f32)>();
        let worker = std::thread::spawn(move || {
            let mut state = State::new(device, journal);
            state.restore_all();
            while let Ok((monitor, level)) = rx.recv() {
                if let Err(e) = state.apply(&monitor, level) {
                    eprintln!("voidside: brightness of {monitor}: {e}");
                }
            }
            state.restore_all();
        });
        Self {
            tx: Some(tx),
            worker: Some(worker),
        }
    }

    /// `level` 0.0 restores the original brightness.
    pub fn set(&self, monitor: &str, level: f32) {
        if let Some(tx) = &self.tx {
            let _ = tx.send((monitor.to_owned(), level));
        }
    }
}

impl Drop for Backlight {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct State {
    device: Box<dyn Brightness>,
    journal: PathBuf,
    /// Brightness to go back to, for every monitor we have changed.
    originals: BTreeMap<String, u32>,
}

impl State {
    fn new(device: Box<dyn Brightness>, journal: PathBuf) -> Self {
        // Left over from a crash, if present.
        let originals = fs::read_to_string(&journal)
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            device,
            journal,
            originals,
        }
    }

    fn apply(&mut self, monitor: &str, level: f32) -> io::Result<()> {
        if level <= 0.0 {
            if let Some(&original) = self.originals.get(monitor) {
                self.device.set(monitor, original)?;
                self.originals.remove(monitor);
                write(&self.journal, &self.originals)?;
            }
            return Ok(());
        }
        let original = match self.originals.get(monitor) {
            Some(&value) => value,
            None => {
                let (current, _) = self.device.get(monitor)?;
                self.originals.insert(monitor.to_owned(), current);
                write(&self.journal, &self.originals)?;
                current
            }
        };
        let target = (original as f32 * (1.0 - level.min(1.0))).round() as u32;
        self.device.set(monitor, target)
    }

    fn restore_all(&mut self) {
        for monitor in self.originals.keys().cloned().collect::<Vec<_>>() {
            if let Err(e) = self.apply(&monitor, 0.0) {
                eprintln!("voidside: could not restore brightness of {monitor}: {e}");
            }
        }
    }
}

fn write(path: &Path, originals: &BTreeMap<String, u32>) -> io::Result<()> {
    if originals.is_empty() {
        return match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = toml::to_string(originals).map_err(io::Error::other)?;
    fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    struct Fake(Arc<Mutex<u32>>);

    impl Brightness for Fake {
        fn get(&mut self, _: &str) -> io::Result<(u32, u32)> {
            Ok((*self.0.lock().unwrap(), 100))
        }
        fn set(&mut self, _: &str, value: u32) -> io::Result<()> {
            *self.0.lock().unwrap() = value;
            Ok(())
        }
    }

    #[test]
    fn dims_from_the_original_and_restores_it_even_after_a_crash() {
        let journal =
            std::env::temp_dir().join(format!("voidside-ddc-{}.toml", std::process::id()));
        let screen = Arc::new(Mutex::new(80));
        let mut state = State::new(Box::new(Fake(screen.clone())), journal.clone());
        state.apply("A", 0.5).unwrap();
        state.apply("A", 0.75).unwrap();
        assert_eq!(*screen.lock().unwrap(), 20);
        drop(state); // "crash" while dimmed

        let backlight = Backlight::start(Box::new(Fake(screen.clone())), journal.clone());
        drop(backlight);
        assert_eq!(*screen.lock().unwrap(), 80);
        assert!(!journal.exists());
    }
}
