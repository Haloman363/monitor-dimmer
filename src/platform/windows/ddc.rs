//! Backlight over DDC/CI through the Dxva2 monitor APIs.

use std::io;

use windows_sys::Win32::{
    Devices::Display::{
        DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
        GetPhysicalMonitorsFromHMONITOR, PHYSICAL_MONITOR, SetMonitorBrightness,
    },
    Foundation::HANDLE,
};

use super::detect;
use crate::brightness::Brightness;

/// Handles are opened per call: a cached one goes stale after hot-plug or sleep.
pub struct Ddc;

struct Physical(Vec<PHYSICAL_MONITOR>);

impl Physical {
    fn open(name: &str) -> io::Result<Self> {
        let monitor = detect::monitors()
            .into_iter()
            .find(|m| m.info.name == name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such monitor"))?;
        unsafe {
            let mut count = 0;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(monitor.handle, &mut count) == 0
                || count == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut monitors = vec![PHYSICAL_MONITOR::default(); count as usize];
            if GetPhysicalMonitorsFromHMONITOR(monitor.handle, count, monitors.as_mut_ptr()) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(monitors))
        }
    }

    fn handles(&self) -> impl Iterator<Item = HANDLE> {
        self.0.iter().map(|m| m.hPhysicalMonitor)
    }
}

impl Drop for Physical {
    fn drop(&mut self) {
        unsafe { DestroyPhysicalMonitors(self.0.len() as u32, self.0.as_ptr()) };
    }
}

/// (minimum, current, maximum)
fn read(handle: HANDLE) -> io::Result<(u32, u32, u32)> {
    let (mut min, mut current, mut max) = (0, 0, 0);
    if unsafe { GetMonitorBrightness(handle, &mut min, &mut current, &mut max) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((min, current, max))
}

impl Brightness for Ddc {
    fn get(&mut self, monitor: &str) -> io::Result<(u32, u32)> {
        let physical = Physical::open(monitor)?;
        let first = physical.handles().next().ok_or(io::ErrorKind::NotFound)?;
        read(first).map(|(_, current, max)| (current, max))
    }

    fn set(&mut self, monitor: &str, value: u32) -> io::Result<()> {
        let physical = Physical::open(monitor)?;
        // More than one only when the output is mirrored.
        for handle in physical.handles() {
            let (min, _, max) = read(handle)?;
            if unsafe { SetMonitorBrightness(handle, value.clamp(min, max.max(min))) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}
