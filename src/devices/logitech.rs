//! Logitech add-in: HID++ 2.0 devices behind a LIGHTSPEED (or Unifying/Bolt) receiver,
//! and LIGHTSPEED headsets that use Logitech's 64-byte vendor protocol instead.

use std::time::{Duration, Instant};

use std::ffi::CString;

use hidapi::{HidApi, HidDevice};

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

/// HID++ 2.0 battery of the device at `index` on a receiver. Uses the first battery
/// feature the device has, in the order Linux probes them: 0x1000 Battery Level Status
/// (G305 and older), 0x1004 Unified Battery (most mice since 2021: PRO X Superlight 2,
/// G502 X, G309…), 0x1001 Battery Voltage (some G-series mice). None: off, or no battery.
pub fn hidpp20_battery(dev: &HidDevice, index: u8) -> Option<State> {
    let h = Hidpp { dev, index };
    // A device that doesn't answer (asleep, off) stops at the first `?`: one timeout.
    let f = h.feature(0x1000)?;
    if f != 0 {
        return Some(battery_1000(&h.call(f, 0, &[])?));
    }
    let f = h.feature(0x1004)?;
    if f != 0 {
        let caps = h.call(f, 0, &[])?; // getCapabilities: [5] flags, bit 1 = percentage
        return Some(battery_1004(&h.call(f, 1, &[])?, caps[5] & 0x02 != 0));
    }
    let f = Some(h.feature(0x1001)?).filter(|&f| f != 0)?;
    battery_1001(&h.call(f, 0, &[])?)
}

/// How long to wait for a HID++ reply. An awake device behind a LIGHTSPEED receiver
/// answers within a few milliseconds; an asleep one never does, and this is what each
/// poll pays for it.
const HIDPP_WAIT: Duration = Duration::from_millis(500);

/// One HID++ 2.0 device behind a receiver, talked to with long (0x11, 20-byte) reports.
struct Hidpp<'a> {
    dev: &'a HidDevice,
    index: u8,
}

impl Hidpp<'_> {
    /// Calls function `func` of the feature at `feat`; returns the reply (params from
    /// byte 4), or None on an error reply or no reply within `HIDPP_WAIT` (asleep, off).
    fn call(&self, feat: u8, func: u8, params: &[u8]) -> Option<[u8; 20]> {
        let mut msg = [0u8; 20];
        msg[..4].copy_from_slice(&[0x11, self.index, feat, (func << 4) | 0x0A]);
        msg[4..4 + params.len()].copy_from_slice(params);
        self.dev.write(&msg).ok()?;
        let end = Instant::now() + HIDPP_WAIT;
        let mut buf = [0u8; 20];
        while let Some(left) = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
            let n = self.dev.read_timeout(&mut buf, left.as_millis().max(1) as i32).ok()?;
            if n >= 7 && buf[1] == self.index && (buf[2] == feat || buf[2] == 0xFF) && buf[3] & 0x0F == 0x0A {
                return if buf[2] == 0xFF { None } else { Some(buf) };
            }
        }
        None
    }

    /// Index of a feature (root.getFeature): 0 if the device lacks it, None if it
    /// doesn't answer.
    fn feature(&self, id: u16) -> Option<u8> {
        let [hi, lo] = id.to_be_bytes();
        Some(self.call(0x00, 0, &[hi, lo])?[4])
    }

    /// The device's own name and type (feature 0x0005), e.g. "PRO X SUPERLIGHT 2".
    fn name(&self) -> Option<(String, Kind)> {
        let f = Some(self.feature(0x0005)?).filter(|&f| f != 0)?;
        let len = (self.call(f, 0, &[])?[4] as usize).min(64);
        let mut name = Vec::new();
        while name.len() < len {
            let r = self.call(f, 1, &[name.len() as u8])?;
            name.extend_from_slice(&r[4..(4 + len - name.len()).min(20)]);
        }
        let kind = self.call(f, 2, &[]).map_or(Kind::Mouse, |r| kind_of_type(r[4]));
        Some((display_name(&name), kind))
    }
}

/// Feature 0x1000 getBatteryLevelStatus: [4] percent, [6] 0 = discharging,
/// 1..=3 = recharging / almost full / full (plugged in).
pub fn battery_1000(r: &[u8]) -> State {
    State { level: r[4].min(100), charging: matches!(r[6], 1..=3) }
}

/// Feature 0x1004 getStatus: [4] percent (if `percent`), [5] level bits (1 critical,
/// 2 low, 4 good, 8 full), [6] 0 = discharging, 1 / 2 = charging, 3 = full.
pub fn battery_1004(r: &[u8], percent: bool) -> State {
    let level = if percent {
        r[4].min(100)
    } else {
        // Level-only devices: the middle of each band.
        match r[5] {
            b if b & 0x08 != 0 => 100,
            b if b & 0x04 != 0 => 60,
            b if b & 0x02 != 0 => 20,
            b if b & 0x01 != 0 => 5,
            _ => 0,
        }
    };
    State { level, charging: matches!(r[6], 1..=3) }
}

/// Feature 0x1001 getBatteryVoltage: [4..6] millivolts (big-endian), [6] flags: bit 7 =
/// external power, then bits 0..=2: 0 charging, 1 full. Percent from the Li-ion curve
/// Linux uses (`hidpp20_map_battery_capacity`). None for an implausible voltage.
pub fn battery_1001(r: &[u8]) -> Option<State> {
    const MV: [u16; 100] = [
        4186, 4156, 4143, 4133, 4122, 4113, 4103, 4094, 4086, 4075, 4067, 4059, 4051, 4043, 4035, 4027, 4019,
        4011, 4003, 3997, 3989, 3983, 3976, 3969, 3961, 3955, 3949, 3942, 3935, 3929, 3922, 3916, 3909, 3902,
        3896, 3890, 3883, 3877, 3870, 3865, 3859, 3853, 3848, 3842, 3837, 3833, 3828, 3824, 3819, 3815, 3811,
        3808, 3804, 3800, 3797, 3793, 3790, 3787, 3784, 3781, 3778, 3775, 3772, 3770, 3767, 3764, 3762, 3759,
        3757, 3754, 3751, 3748, 3744, 3741, 3737, 3734, 3730, 3726, 3724, 3720, 3717, 3714, 3710, 3706, 3702,
        3697, 3693, 3688, 3683, 3677, 3671, 3666, 3662, 3658, 3654, 3646, 3633, 3612, 3579, 3537,
    ];
    let mv = u16::from_be_bytes([r[4], r[5]]);
    if !(3000..5000).contains(&mv) {
        return None;
    }
    let level = MV.iter().position(|&v| mv >= v).map_or(0, |i| (100 - i) as u8);
    let flags = r[6];
    Some(State { level, charging: flags & 0x80 != 0 && flags & 0x07 <= 1 })
}

/// Device type of feature 0x0005 getDeviceType: 0 keyboard, 1 remote, 2 numpad, 3 mouse,
/// 4 trackpad, 5 trackball, 6 presenter, 7 receiver, 8 headset, 9 webcam…
pub fn kind_of_type(t: u8) -> Kind {
    match t {
        0 | 2 => Kind::Keyboard,
        8 => Kind::Headset,
        _ => Kind::Mouse,
    }
}

/// "Logitech " + the name the device reports (unless it already starts with it).
pub fn display_name(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let name = String::from_utf8_lossy(&raw[..end]).trim().to_string();
    if name.is_empty() {
        "Logitech device".into()
    } else if name.to_lowercase().starts_with("logitech") {
        name
    } else {
        format!("Logitech {name}")
    }
}

/// LIGHTSPEED receivers (one device each, at index 1), from Linux `hid-logitech-dj`.
/// The G305's C53F is read by the fixed [`G305`] entry instead, so its name (and the
/// user's settings for it) stays "Logitech G305".
pub const RECEIVERS: &[u16] = &[0xC539, 0xC53A, 0xC541, 0xC543, 0xC545, 0xC547, 0xC54D];

/// Add-in for mice and keyboards on the receivers in [`RECEIVERS`]. Each device is named
/// by what it reports (feature 0x0005) the first time it answers; names are kept
/// ("ReceiverNames": "PID<TAB>kind<TAB>name") so a device that is off stays listed.
pub struct Lightspeed {
    api: Option<HidApi>,
    /// (receiver PID, name, kind) of devices that have answered.
    known: Vec<(u16, String, Kind)>,
    /// Open path of each receiver found.
    paths: Vec<(u16, CString)>,
    searched: Option<Instant>,
}

impl Lightspeed {
    pub fn new() -> Self {
        HidApi::disable_device_discovery();
        let known = crate::load_list("ReceiverNames").iter().filter_map(|l| parse_known(l)).collect();
        Lightspeed { api: HidApi::new().ok(), known, paths: Vec::new(), searched: None }
    }

    /// Looks for receivers (all Logitech HID devices, one enumeration) at most once a
    /// minute, or on a manual refresh.
    fn search(&mut self, live: bool) {
        if self.searched.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) && !live {
            return;
        }
        self.searched = Some(Instant::now());
        let Some(api) = self.api.as_mut() else { return };
        if api.reset_devices().is_err() || api.add_devices(0x046D, 0).is_err() {
            return;
        }
        self.paths = api
            .device_list()
            .filter(|d| RECEIVERS.contains(&d.product_id()) && d.usage_page() == 0xFF00 && d.usage() == 0x02)
            .map(|d| (d.product_id(), d.path().to_owned()))
            .collect();
    }
}

fn parse_known(line: &str) -> Option<(u16, String, Kind)> {
    let mut f = line.splitn(3, '\t');
    let pid = u16::from_str_radix(f.next()?, 16).ok()?;
    let kind = match f.next()? {
        "k" => Kind::Keyboard,
        "h" => Kind::Headset,
        _ => Kind::Mouse,
    };
    Some((pid, f.next()?.to_string(), kind))
}

impl super::Provider for Lightspeed {
    fn poll(&mut self, live: bool) -> Vec<super::Reading> {
        self.search(live);
        let mut states: Vec<(u16, Option<State>)> = Vec::new();
        let mut learned = false;
        for (pid, path) in self.paths.clone() {
            let Some(dev) = self.api.as_ref().and_then(|a| a.open_path(&path).ok()) else {
                self.searched = None; // unplugged or changed: look again next time
                continue;
            };
            let state = hidpp20_battery(&dev, 1);
            if state.is_some() && !self.known.iter().any(|k| k.0 == pid) {
                if let Some((name, kind)) = (Hidpp { dev: &dev, index: 1 }).name() {
                    self.known.push((pid, name, kind));
                    learned = true;
                }
            }
            states.push((pid, state));
        }
        if learned {
            let lines: Vec<String> = self
                .known
                .iter()
                .map(|(pid, name, kind)| {
                    let k = match kind {
                        Kind::Keyboard => "k",
                        Kind::Headset => "h",
                        _ => "m",
                    };
                    format!("{pid:04X}\t{k}\t{}", super::clean_name(name))
                })
                .collect();
            crate::save_list("ReceiverNames", &lines);
        }
        // Every device that has answered, connected or not (a receiver that is unplugged
        // lists its device as not connected).
        self.known
            .iter()
            .map(|(pid, name, kind)| super::Reading {
                kind: *kind,
                name: name.clone(),
                state: states.iter().find(|s| s.0 == *pid).and_then(|s| s.1),
            })
            .collect()
    }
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

    /// A 20-byte HID++ reply with `params` from byte 4.
    fn reply(params: &[u8]) -> [u8; 20] {
        let mut r = [0u8; 20];
        r[..4].copy_from_slice(&[0x11, 1, 5, 0x1A]);
        r[4..4 + params.len()].copy_from_slice(params);
        r
    }

    #[test]
    fn battery_level_status_1000() {
        assert_eq!(battery_1000(&reply(&[64, 50, 0])), State { level: 64, charging: false });
        assert_eq!(battery_1000(&reply(&[90, 0, 1])), State { level: 90, charging: true });
        assert_eq!(battery_1000(&reply(&[100, 0, 3])), State { level: 100, charging: true });
        assert_eq!(battery_1000(&reply(&[255, 0, 0])).level, 100);
    }

    #[test]
    fn unified_battery_1004() {
        // Percentage devices: [4] percent, [6] charging status.
        assert_eq!(battery_1004(&reply(&[73, 0x04, 0, 0]), true), State { level: 73, charging: false });
        assert_eq!(battery_1004(&reply(&[40, 0x04, 1, 1]), true), State { level: 40, charging: true });
        assert_eq!(battery_1004(&reply(&[40, 0x04, 2, 1]), true).charging, true, "slow charging");
        assert_eq!(battery_1004(&reply(&[100, 0x08, 3, 1]), true), State { level: 100, charging: true });
        assert_eq!(battery_1004(&reply(&[50, 0, 4, 1]), true).charging, false, "charging error");
        // Level-only devices: from the level bits.
        assert_eq!(battery_1004(&reply(&[0, 0x08, 0]), false).level, 100);
        assert_eq!(battery_1004(&reply(&[0, 0x04, 0]), false).level, 60);
        assert_eq!(battery_1004(&reply(&[0, 0x02, 0]), false).level, 20);
        assert_eq!(battery_1004(&reply(&[0, 0x01, 0]), false).level, 5);
    }

    #[test]
    fn battery_voltage_1001() {
        let mv = |v: u16, flags: u8| battery_1001(&reply(&[(v >> 8) as u8, v as u8, flags]));
        assert_eq!(mv(4186, 0), Some(State { level: 100, charging: false }));
        assert_eq!(mv(3537, 0).unwrap().level, 1);
        assert_eq!(mv(3500, 0).unwrap().level, 0);
        assert_eq!(mv(3815, 0).unwrap().level, 51);
        assert_eq!(mv(3900, 0x80).unwrap().charging, true, "charging");
        assert_eq!(mv(4186, 0x81).unwrap().charging, true, "full, on power");
        assert_eq!(mv(3900, 0x82).unwrap().charging, false, "not charging");
        assert_eq!(mv(0, 0), None);
        assert_eq!(mv(0xFFFF, 0), None);
    }

    #[test]
    fn device_names_and_types() {
        assert_eq!(display_name(b"PRO X SUPERLIGHT 2\0\0"), "Logitech PRO X SUPERLIGHT 2");
        assert_eq!(display_name(b"Logitech G502 X"), "Logitech G502 X");
        assert_eq!(display_name(b"  G309 "), "Logitech G309");
        assert_eq!(display_name(b""), "Logitech device");
        assert_eq!(kind_of_type(3), Kind::Mouse);
        assert_eq!(kind_of_type(0), Kind::Keyboard);
        assert_eq!(kind_of_type(8), Kind::Headset);
        assert_eq!(parse_known("C547\tm\tLogitech PRO X SUPERLIGHT 2"), Some((0xC547, "Logitech PRO X SUPERLIGHT 2".into(), Kind::Mouse)));
        assert_eq!(parse_known("C54D\tk\tLogitech G515"), Some((0xC54D, "Logitech G515".into(), Kind::Keyboard)));
        assert_eq!(parse_known("zz\tm\tx"), None);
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
