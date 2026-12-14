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
