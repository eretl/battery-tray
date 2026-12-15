//! The hidapi calls that touch its process-wide state, one at a time.
//!
//! hidapi's Windows code keeps one error message for the whole process: `hid_init`,
//! `hid_enumerate` and `hid_open_path` free and replace it, and the Rust wrapper reads it
//! when they fail. The add-ins poll on threads of their own (`poll_all`), so two of them
//! creating a context, enumerating or opening a device at once could free it twice or read
//! it after it was freed, corrupting the heap (the crashes in 1.1.4 and 1.2.0, exception
//! c0000374 in `hid_open_path`). Every such call goes through here; reading and writing an
//! open device keeps its error on the device and needs no lock.

use hidapi::{DeviceInfo, HidApi, HidDevice};
use std::ffi::CStr;
use std::sync::{Mutex, PoisonError};

static LOCK: Mutex<()> = Mutex::new(());

fn locked<T>(f: impl FnOnce() -> T) -> T {
    let _held = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    f()
}

/// A hidapi context that doesn't enumerate every HID device up front.
pub fn api() -> Option<HidApi> {
    locked(|| {
        HidApi::disable_device_discovery();
        HidApi::new().ok()
    })
}

/// Opens a device by its path.
pub fn open(api: &HidApi, path: &CStr) -> Option<HidDevice> {
    locked(|| api.open_path(path).ok())
}

/// The HID devices with this vendor ID and product ID (0: any).
pub fn list(api: &mut HidApi, vid: u16, pid: u16) -> Option<Vec<DeviceInfo>> {
    locked(|| {
        api.reset_devices().ok()?;
        api.add_devices(vid, pid).ok()?;
        Some(api.device_list().cloned().collect())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Threads opening a missing device all at once: each failure frees and replaces
    /// hidapi's global error and reads it back. Unlocked, this corrupts the heap.
    #[test]
    fn opening_from_many_threads_at_once() {
        let api = api().expect("hidapi");
        let path = c"\\\\?\\hid#battery-tray-test#0#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..2000 {
                        assert!(open(&api, path).is_none());
                    }
                });
            }
        });
    }

    /// The add-ins reach hidapi's global calls only through this module.
    #[test]
    fn add_ins_use_the_lock() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/devices");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|n| n == "hidcall.rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            for call in ["HidApi::new", ".open_path(", ".add_devices(", ".refresh_devices(", ".open_device(", ".open_serial(", "HidApi::new_without_enumerate"] {
                assert!(!src.contains(call), "{} calls {call}: use devices::hidcall", path.display());
            }
        }
    }
}
