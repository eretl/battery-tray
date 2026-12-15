//! HID add-in: reads every device in a list of [`HidSpec`]s.

use std::ffi::CString;

use hidapi::{HidApi, HidDevice};

use super::{Kind, Provider, Reading, State};

/// A battery-powered HID device: where to find it and how to ask it for its battery.
pub struct HidSpec {
    /// Shown in the flyout; also the key for pinning and settings, so keep it stable.
    pub name: &'static str,
    pub kind: Kind,
    pub vid: u16,
    pub pid: u16,
    /// USB interface number, top-level usage page and usage of the HID collection to open.
    pub interface: i32,
    pub usage_page: u16,
    pub usage: u16,
    /// Talks to the opened collection; None means "not connected / off".
    pub read: fn(&HidDevice) -> Option<State>,
}

/// Reads all `specs`; a device that isn't found is listed as not connected.
pub struct Hid {
    specs: &'static [HidSpec],
    api: Option<HidApi>,
    /// Device path of each spec from earlier enumerations: opening a known path is far
    /// cheaper than enumerating.
    paths: Vec<Option<CString>>,
    /// Not found by the last search: not searched for again until a live poll (a device
    /// change or manual refresh), so an absent device costs nothing on regular polls.
    missing: Vec<bool>,
}

impl Hid {
    pub fn new(specs: &'static [HidSpec]) -> Self {
        // Devices are opened by cached path or a VID/PID-filtered enumeration (see `open`),
        // so skip hidapi's enumeration of every HID device.
        HidApi::disable_device_discovery();
        Hid { specs, api: HidApi::new().ok(), paths: vec![None; specs.len()], missing: vec![false; specs.len()] }
    }

    fn open(&mut self, i: usize, live: bool) -> Option<HidDevice> {
        let spec = &self.specs[i];
        let api = self.api.as_mut()?;
        if let Some(dev) = self.paths[i].as_ref().and_then(|p| api.open_path(p).ok()) {
            return Some(dev);
        }
        if self.missing[i] && !live {
            return None;
        }
        // Not known or gone: enumerate just this VID/PID.
        api.reset_devices().ok()?;
        api.add_devices(spec.vid, spec.pid).ok()?;
        let info = api
            .device_list()
            .find(|d| {
                d.vendor_id() == spec.vid
                    && d.product_id() == spec.pid
                    && d.interface_number() == spec.interface
                    && d.usage_page() == spec.usage_page
                    && d.usage() == spec.usage
            })?;
        let path = info.path().to_owned();
        let dev = info.open_device(api).ok();
        self.paths[i] = dev.is_some().then_some(path);
        self.missing[i] = dev.is_none();
        dev
    }
}

impl Provider for Hid {
    fn poll(&mut self, live: bool) -> Vec<Reading> {
        // Open sequentially (cheap), then ask every device at once.
        let devs: Vec<Option<HidDevice>> = (0..self.specs.len()).map(|i| self.open(i, live)).collect();
        let states: Vec<Option<State>> = std::thread::scope(|s| {
            let running: Vec<_> = devs
                .into_iter()
                .zip(self.specs)
                .map(|(dev, spec)| dev.map(|dev| s.spawn(move || (spec.read)(&dev))))
                .collect();
            running.into_iter().map(|h| h.and_then(|h| h.join().ok().flatten())).collect()
        });
        self.specs
            .iter()
            .zip(states)
            .map(|(spec, state)| Reading { kind: spec.kind, name: spec.name.into(), state })
            .collect()
    }
}
