//! Logitech add-in: HID++ 2.0 devices behind a LIGHTSPEED (or Unifying/Bolt) receiver,
//! and LIGHTSPEED headsets that use Logitech's 64-byte vendor protocol instead.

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

/// Logitech PRO X 2 LIGHTSPEED headset on its receiver (046D:0AF7). The receiver doesn't
/// speak HID++; the battery answers on vendor interface 3 (usage page FFA0, usage 1).
/// Protocol from HeadsetControl (`logitech_gpro_x2_lightspeed.hpp`) and the Linux
/// `hid-logitech-headset` patch (Sep 2026), whose author tested it on the headset. Not yet
/// tested here with hardware.
pub const PRO_X_2: HidSpec = HidSpec {
    name: "Logitech PRO X 2 LIGHTSPEED",
    kind: Kind::Headset,
    vid: 0x046D,
    pid: 0x0AF7,
    interface: 3,
    usage_page: 0xFFA0,
    usage: 0x01,
    read: pro_x_2_battery,
};

/// The battery request: report 0x51, 64 bytes, no handshake needed.
pub const PRO_X_2_REQUEST: [u8; 10] = [0x51, 0x08, 0x00, 0x03, 0x1A, 0x00, 0x03, 0x00, 0x04, 0x0A];

/// What a 0x51 frame from the headset's receiver says.
#[derive(Debug, PartialEq)]
pub enum HeadsetFrame {
    Battery(State),
    /// The headset was switched off (or is out of range).
    Off,
    /// Anything else (acknowledgements, other replies): keep reading.
    Other,
}

/// Every frame names its kind in byte 1: 0x0B battery (tag 0x04 at byte 8, percent at
/// byte 10, state at byte 12: 2 = charging), 0x05 power (byte 6 = 0: off), 0x03 ack.
pub fn pro_x_2_frame(f: &[u8]) -> HeadsetFrame {
    if f.len() < 13 || f[0] != 0x51 {
        return HeadsetFrame::Other;
    }
    match f[1] {
        0x0B if f[8] == 0x04 && f[10] <= 100 => HeadsetFrame::Battery(State { level: f[10], charging: f[12] == 0x02 }),
        0x05 if f[6] == 0x00 => HeadsetFrame::Off,
        _ => HeadsetFrame::Other,
    }
}

fn pro_x_2_battery(dev: &HidDevice) -> Option<State> {
    let mut msg = [0u8; 64];
    msg[..PRO_X_2_REQUEST.len()].copy_from_slice(&PRO_X_2_REQUEST);
    dev.write(&msg).ok()?;
    // The answer can come after an acknowledgement and power frames; give it a second.
    let end = Instant::now() + Duration::from_millis(1000);
    let mut buf = [0u8; 64];
    while Instant::now() < end {
        let n = dev.read_timeout(&mut buf, 250).ok()?;
        match pro_x_2_frame(&buf[..n]) {
            HeadsetFrame::Battery(st) => return Some(st),
            HeadsetFrame::Off => return None,
            HeadsetFrame::Other => {}
        }
    }
    None // receiver plugged in, headset off or not answering
}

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

#[cfg(test)]
mod tests {
    use super::*;

    /// A 64-byte frame starting with `head`.
    fn frame(head: &[u8]) -> Vec<u8> {
        let mut f = head.to_vec();
        f.resize(64, 0);
        f
    }

    #[test]
    fn pro_x_2_battery_frames() {
        // The frame the Linux patch's author read from a headset at 50 %, discharging.
        let f = frame(&[0x51, 0x0B, 0x00, 0x03, 0x10, 0x00, 0x06, 0x00, 0x04, 0x0A, 0x32, 0x32, 0x00]);
        assert_eq!(pro_x_2_frame(&f), HeadsetFrame::Battery(State { level: 50, charging: false }));
        let mut c = f.clone();
        c[12] = 0x02;
        assert_eq!(pro_x_2_frame(&c), HeadsetFrame::Battery(State { level: 50, charging: true }));
    }

    #[test]
    fn pro_x_2_other_frames() {
        // Switched off.
        assert_eq!(pro_x_2_frame(&frame(&[0x51, 0x05, 0, 0, 0, 0, 0x00])), HeadsetFrame::Off);
        // Power frame for an on headset, acknowledgement, wrong tag, impossible level,
        // another report, too short: keep reading.
        assert_eq!(pro_x_2_frame(&frame(&[0x51, 0x05, 0, 0, 0, 0, 0x01])), HeadsetFrame::Other);
        assert_eq!(pro_x_2_frame(&frame(&[0x51, 0x03])), HeadsetFrame::Other);
        assert_eq!(pro_x_2_frame(&frame(&[0x51, 0x0B, 0, 0, 0, 0, 0, 0, 0x05, 0, 50])), HeadsetFrame::Other);
        assert_eq!(pro_x_2_frame(&frame(&[0x51, 0x0B, 0, 0, 0, 0, 0, 0, 0x04, 0, 200])), HeadsetFrame::Other);
        assert_eq!(pro_x_2_frame(&frame(&[0x11, 0x0B, 0, 0, 0, 0, 0, 0, 0x04, 0, 50])), HeadsetFrame::Other);
        assert_eq!(pro_x_2_frame(&[0x51, 0x0B, 0, 3, 0x10, 0, 6, 0, 4, 10, 50, 50]), HeadsetFrame::Other);
    }
}
