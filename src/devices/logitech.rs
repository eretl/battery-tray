//! Logitech add-in: HID++ 2.0 devices behind a LIGHTSPEED (or Unifying/Bolt) receiver.

use std::time::{Duration, Instant};

use hidapi::HidDevice;

use super::State;
use super::hid::HidSpec;
use super::Kind;

/// Logitech G305 on its LIGHTSPEED receiver (C53F), HID++ long-report interface.
pub const G305: HidSpec = HidSpec {
    name: "Logitech G305",
    kind: Kind::Mouse,
    vid: 0x046D,
    pid: 0xC53F,
    interface: 2,
    usage_page: 0xFF00,
    usage: 0x02,
    read: |dev| hidpp20_battery(dev, 1),
};

/// HID++ 2.0 battery of the device at `index` on a receiver: feature 0x1000
/// (Battery Level Status). Returns None if the device is off or has no such feature.
pub fn hidpp20_battery(dev: &HidDevice, index: u8) -> Option<State> {
    let request = |feat: u8, func: u8, params: &[u8]| -> Option<[u8; 20]> {
        let mut msg = [0u8; 20];
        msg[..4].copy_from_slice(&[0x11, index, feat, (func << 4) | 0x0A]);
        msg[4..4 + params.len()].copy_from_slice(params);
        dev.write(&msg).ok()?;
        let end = Instant::now() + Duration::from_millis(1500);
        let mut buf = [0u8; 20];
        while Instant::now() < end {
            let n = dev.read_timeout(&mut buf, 300).ok()?;
            if n >= 7 && buf[1] == index && (buf[2] == feat || buf[2] == 0xFF) && buf[3] & 0x0F == 0x0A {
                return if buf[2] == 0xFF { None } else { Some(buf) };
            }
        }
        None
    };
    let idx = request(0x00, 0, &[0x10, 0x00])?[4]; // root.getFeature(0x1000)
    if idx == 0 {
        return None;
    }
    let r = request(idx, 0, &[])?;
    // Byte 6: 0 = discharging, 1..=3 = recharging / almost full / full.
    Some(State { level: r[4].min(100), charging: matches!(r[6], 1..=3) })
}
