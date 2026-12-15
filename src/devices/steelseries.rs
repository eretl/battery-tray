//! SteelSeries add-in: Arctis headsets via their USB dongle.

use hidapi::HidDevice;

use super::State;
use super::hid::HidSpec;
use super::Kind;

/// Arctis Nova 7X Gen 2 dongle (1038:229E), vendor interface 3.
pub const ARCTIS_NOVA_7X_GEN2: HidSpec = HidSpec {
    name: "Arctis Nova 7X Gen 2",
    kind: Kind::Headset,
    vid: 0x1038,
    pid: 0x229E,
    interface: 3,
    usage_page: 0xFFC0,
    usage: 0x01,
    read: arctis_nova_status,
};

/// SteelSeries Aerox 3 Wireless: its 2.4 GHz dongle, its USB cable, and the CS2 Dragon
/// Lore edition's own IDs, all listed as one device (`hid::merge_by_name`). Protocol from
/// rivalcfg (`aerox3_wireless_*.py`): battery command 0x92 on interface 3 (0xD2 through
/// the dongle: the wireless flag 0x40 added). FaZe Clan and other editions are expected
/// to use the plain IDs; not yet tested with hardware.
const AEROX_3_WIRELESS: &str = "SteelSeries Aerox 3 Wireless";

const fn aerox_3(pid: u16, read: fn(&HidDevice) -> Option<State>) -> HidSpec {
    HidSpec { name: AEROX_3_WIRELESS, kind: Kind::Mouse, vid: 0x1038, pid, interface: 3, usage_page: 0, usage: 0, read }
}

pub const AEROX_3_WIRELESS_DONGLE: HidSpec = aerox_3(0x1838, |d| aerox_battery(d, 0xD2));
pub const AEROX_3_WIRELESS_CABLE: HidSpec = aerox_3(0x183A, |d| aerox_battery(d, 0x92));
pub const AEROX_3_WIRELESS_DRAGON_LORE_DONGLE: HidSpec = aerox_3(0x1878, |d| aerox_battery(d, 0xD2));
pub const AEROX_3_WIRELESS_DRAGON_LORE_CABLE: HidSpec = aerox_3(0x187A, |d| aerox_battery(d, 0x92));

/// Writes the battery command (report 0, then `command`) and reads the reply.
fn aerox_battery(dev: &HidDevice, command: u8) -> Option<State> {
    dev.write(&[0x00, command]).ok()?;
    let mut buf = [0u8; 64];
    let n = dev.read_timeout(&mut buf, 300).ok()?;
    aerox_level(&buf[..n])
}

/// Reply byte 1: bit 7 = charging, bits 0–6 = level as 1..=21 for 0..=100 % in steps of 5.
/// Anything else (0 when the mouse is off) means no reading.
pub fn aerox_level(reply: &[u8]) -> Option<State> {
    let b = *reply.get(1)?;
    let raw = b & 0x7F;
    (1..=21).contains(&raw).then(|| State { level: (raw - 1) * 5, charging: b & 0x80 != 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aerox_battery_replies() {
        assert_eq!(aerox_level(&[0xD2, 21]), Some(State { level: 100, charging: false }));
        assert_eq!(aerox_level(&[0xD2, 1]), Some(State { level: 0, charging: false }));
        assert_eq!(aerox_level(&[0x92, 11]), Some(State { level: 50, charging: false }));
        assert_eq!(aerox_level(&[0xD2, 0x80 | 17]), Some(State { level: 80, charging: true }));
        assert_eq!(aerox_level(&[0xD2, 0]), None, "mouse off");
        assert_eq!(aerox_level(&[0xD2, 22]), None, "out of range");
        assert_eq!(aerox_level(&[0xD2]), None, "short reply");
        assert_eq!(aerox_level(&[]), None);
    }
}

/// Status command 0xB0. Reply: [0xB0, ?, battery %, status, ...] with status
/// 0 = headset off, 1 = charging, 3 = on battery.
fn arctis_nova_status(dev: &HidDevice) -> Option<State> {
    let mut msg = [0u8; 64];
    msg[1] = 0xB0;
    dev.write(&msg).ok()?;
    let mut buf = [0u8; 64];
    let n = dev.read_timeout(&mut buf, 1000).ok()?;
    if n < 4 || buf[0] != 0xB0 || buf[3] == 0x00 {
        return None;
    }
    Some(State { level: buf[2].min(100), charging: buf[3] == 0x01 })
}
