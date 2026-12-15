//! Devices that aren't HID, from Windows' device list: every USB device (a dongle with
//! its own driver, a headset's audio side) and the paired Bluetooth devices, with the
//! battery level Windows knows. So a run without arguments shows as many devices as
//! Windows does, not only the ones hidapi can open.

use std::ffi::c_void;
use std::fmt::Write as _;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid(u32, u16, u16, [u8; 8]);

#[repr(C)]
struct DevPropKey {
    fmtid: Guid,
    pid: u32,
}

#[repr(C)]
struct SpDevinfoData {
    cb_size: u32,
    class_guid: Guid,
    dev_inst: u32,
    reserved: usize,
}

#[link(name = "setupapi")]
unsafe extern "system" {
    fn SetupDiGetClassDevsW(class: *const Guid, enumerator: *const u16, hwnd: *mut c_void, flags: u32) -> *mut c_void;
    fn SetupDiEnumDeviceInfo(set: *mut c_void, index: u32, data: *mut SpDevinfoData) -> i32;
    fn SetupDiGetDeviceInstanceIdW(set: *mut c_void, data: *const SpDevinfoData, id: *mut u16, size: u32, required: *mut u32) -> i32;
    fn SetupDiGetDevicePropertyW(
        set: *mut c_void, data: *const SpDevinfoData, key: *const DevPropKey, ptype: *mut u32,
        buf: *mut u8, size: u32, required: *mut u32, flags: u32,
    ) -> i32;
    fn SetupDiDestroyDeviceInfoList(set: *mut c_void) -> i32;
}

const DIGCF_PRESENT: u32 = 0x2;
const DIGCF_ALLCLASSES: u32 = 0x4;
const INVALID: *mut c_void = -1isize as *mut c_void;

const GUID_DEVCLASS_BLUETOOTH: Guid = Guid(0xE0CBF06C, 0xCD8B, 0x4647, [0xBB, 0x8A, 0x26, 0x3B, 0x43, 0xF0, 0xF9, 0x74]);
const DEVICE: Guid = Guid(0xA45C254E, 0xDF1C, 0x4EFD, [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0]);
const DEVPKEY_DEVICE_DESC: DevPropKey = DevPropKey { fmtid: DEVICE, pid: 2 };
const DEVPKEY_DEVICE_CLASS: DevPropKey = DevPropKey { fmtid: DEVICE, pid: 9 };
const DEVPKEY_DEVICE_FRIENDLY_NAME: DevPropKey = DevPropKey { fmtid: DEVICE, pid: 14 };
/// The product name the device itself reports (a composite device's "USB Composite
/// Device" description says nothing).
const DEVPKEY_BUS_REPORTED_DESC: DevPropKey =
    DevPropKey { fmtid: Guid(0x540B947E, 0x8B40, 0x45BC, [0xA8, 0xA2, 0x6A, 0x0B, 0x89, 0x4C, 0xBD, 0xA2]), pid: 4 };
const DEVPKEY_IS_CONNECTED: DevPropKey =
    DevPropKey { fmtid: Guid(0x83DA6326, 0x97A6, 0x4088, [0x94, 0x53, 0xA1, 0x92, 0x3F, 0x57, 0x3B, 0x29]), pid: 15 };
const DEVPKEY_BLUETOOTH_BATTERY: DevPropKey =
    DevPropKey { fmtid: Guid(0x104EA319, 0x6EE2, 0x4701, [0xBD, 0x47, 0x8D, 0xDB, 0xF4, 0x25, 0xBB, 0xE5]), pid: 2 };

/// One device from Windows' list.
struct Dev {
    id: String,
    name: String,
    class: String,
    connected: Option<bool>,
    battery: Option<u8>,
}

/// Devices of a class or from an enumerator ("USB"); `present`: only those plugged in.
fn devices(class: Option<&Guid>, enumerator: Option<&str>, present: bool) -> Vec<Dev> {
    let en: Option<Vec<u16>> = enumerator.map(|e| e.encode_utf16().chain([0]).collect());
    let flags = if present { DIGCF_PRESENT } else { 0 } | if class.is_none() { DIGCF_ALLCLASSES } else { 0 };
    let mut out = Vec::new();
    unsafe {
        let set = SetupDiGetClassDevsW(
            class.map_or(std::ptr::null(), |g| g as *const Guid),
            en.as_ref().map_or(std::ptr::null(), |e| e.as_ptr()),
            std::ptr::null_mut(),
            flags,
        );
        if set == INVALID || set.is_null() {
            return out;
        }
        for i in 0.. {
            let mut d = SpDevinfoData { cb_size: size_of::<SpDevinfoData>() as u32, class_guid: Guid(0, 0, 0, [0; 8]), dev_inst: 0, reserved: 0 };
            if SetupDiEnumDeviceInfo(set, i, &mut d) == 0 {
                break;
            }
            let mut buf = [0u16; 512];
            let id = if SetupDiGetDeviceInstanceIdW(set, &d, buf.as_mut_ptr(), buf.len() as u32, std::ptr::null_mut()) != 0 {
                wide(&buf)
            } else {
                String::new()
            };
            let text = |key: &DevPropKey| prop(set, &d, key).map(|b| wide_bytes(&b)).filter(|s| !s.trim().is_empty());
            let name = text(&DEVPKEY_DEVICE_FRIENDLY_NAME)
                .or_else(|| text(&DEVPKEY_BUS_REPORTED_DESC))
                .or_else(|| text(&DEVPKEY_DEVICE_DESC))
                .unwrap_or_default();
            // The device's own product name is the better one for USB devices.
            let name = match text(&DEVPKEY_BUS_REPORTED_DESC) {
                Some(bus) if enumerator == Some("USB") && bus != name => format!("{bus} ({name})"),
                _ => name,
            };
            out.push(Dev {
                id,
                name,
                class: text(&DEVPKEY_DEVICE_CLASS).unwrap_or_default(),
                connected: prop(set, &d, &DEVPKEY_IS_CONNECTED).and_then(|b| b.first().map(|&v| v != 0)),
                battery: prop(set, &d, &DEVPKEY_BLUETOOTH_BATTERY).and_then(|b| b.first().copied()).filter(|&l| l <= 100),
            });
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

unsafe fn prop(set: *mut c_void, d: &SpDevinfoData, key: &DevPropKey) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 1024];
    let (mut ptype, mut size) = (0u32, 0u32);
    let ok = unsafe { SetupDiGetDevicePropertyW(set, d, key, &mut ptype, buf.as_mut_ptr(), buf.len() as u32, &mut size, 0) };
    (ok != 0).then(|| {
        buf.truncate(size as usize);
        buf
    })
}

fn wide(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
}

fn wide_bytes(b: &[u8]) -> String {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    wide(&w)
}

/// VID and PID from a device instance ID: "USB\\VID_046D&PID_C53F\\…",
/// "BTHENUM\\{…}_VID&0002046D_PID&B023\\…" (Bluetooth: source prefix, then the ID).
pub fn ids(instance: &str) -> Option<(u16, u16)> {
    let up = instance.to_ascii_uppercase();
    let hex_after = |key: &str| -> Option<u16> {
        let at = up.find(key)? + key.len();
        let digits: String = up[at..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
        // Bluetooth IDs carry a 4-digit source before the 4-digit ID: keep the last 4.
        u16::from_str_radix(&digits[digits.len().checked_sub(4)?..], 16).ok()
    };
    Some((hex_after("VID_").or_else(|| hex_after("VID&"))?, hex_after("PID_").or_else(|| hex_after("PID&"))?))
}

/// A USB device itself, "USB\\VID_046D&PID_C53F\\…": not one of its interfaces
/// ("…&MI_02") or the entries Windows adds under it ("…&LAMPARRAY"), nor a root hub.
pub fn is_device(instance: &str) -> bool {
    instance.split('\\').nth(1).is_some_and(|s| {
        let s = s.to_ascii_uppercase();
        s.starts_with("VID_") && s.matches('&').count() == 1
    })
}

/// USB devices (not their interfaces or hubs), then paired Bluetooth devices.
pub fn list(hid: &[(u16, u16)], out: &mut String) {
    let mut usb: Vec<(u16, u16, Dev)> = devices(None, Some("USB"), true)
        .into_iter()
        .filter(|d| is_device(&d.id))
        .filter_map(|d| ids(&d.id).map(|(v, p)| (v, p, d)))
        .collect();
    usb.sort_by_key(|(v, p, _)| (*v, *p));
    usb.dedup_by_key(|(v, p, _)| (*v, *p));
    let _ = writeln!(out, "\nUSB devices ({}):\n", usb.len());
    for (v, p, d) in &usb {
        let note = if hid.contains(&(*v, *p)) { "  <- HID: collections above" } else { "" };
        let class = if d.class.is_empty() { String::new() } else { format!("  [{}]", d.class) };
        let _ = writeln!(out, "{v:04X}:{p:04X}  {}{class}{note}", d.name);
    }
    if usb.is_empty() {
        out.push_str("(none found)\n");
    }

    // Every paired device, also while the radio is off or unplugged (then none is
    // present). The radio itself and its service entries have no device address in their ID.
    let present: Vec<String> = devices(Some(&GUID_DEVCLASS_BLUETOOTH), None, true).into_iter().map(|d| d.id).collect();
    let mut bt = devices(Some(&GUID_DEVCLASS_BLUETOOTH), None, false);
    bt.retain(|d| {
        let up = d.id.to_ascii_uppercase();
        up.starts_with("BTHENUM\\DEV_") || up.starts_with("BTHLE\\DEV_")
    });
    bt.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let _ = writeln!(out, "\nBluetooth devices ({}):\n", bt.len());
    for d in &bt {
        let kind = if d.id.to_ascii_uppercase().starts_with("BTHLE") { "LE" } else { "Classic" };
        let state = match d.connected {
            _ if !present.contains(&d.id) => "not present (Bluetooth off or the adapter unplugged)",
            Some(true) => "connected",
            Some(false) => "not connected",
            None => "",
        };
        let battery = d.battery.map_or("no battery level from Windows".to_string(), |l| format!("battery {l}%"));
        let _ = writeln!(out, "{}  ({kind})  {state}  {battery}", if d.name.is_empty() { &d.id } else { &d.name });
    }
    if bt.is_empty() {
        out.push_str("(none paired)\n");
    } else if present.is_empty() {
        out.push_str("\nBluetooth is off or its adapter is unplugged: levels are the last ones Windows knew.\n");
    }
    out.push_str(
        "\nA USB device without HID collections uses its own driver: hid-probe can't talk to\n\
         it, but its IDs help when asking for support. Bluetooth devices with a battery level\n\
         here already show in Battery Tray.\n",
    );
}

#[cfg(test)]
mod tests {
    use super::{ids, is_device};

    #[test]
    fn ids_from_instance_ids() {
        assert_eq!(ids(r"USB\VID_046D&PID_C53F\5&2C3B6A1&0&3"), Some((0x046D, 0xC53F)));
        assert_eq!(ids(r"usb\vid_1038&pid_229e&mi_03\6&1"), Some((0x1038, 0x229E)));
        assert_eq!(ids(r"BTHENUM\{00001124-0000-1000-8000-00805f9b34fb}_VID&0002045E_PID&0B13\7&1"), Some((0x045E, 0x0B13)));
        assert_eq!(ids(r"USB\ROOT_HUB30\4&1"), None);
        assert_eq!(ids(r"BTHLE\DEV_C0FFEE001122\8&1"), None);
    }

    #[test]
    fn only_devices_not_their_parts() {
        assert!(is_device(r"USB\VID_046D&PID_C53F\6&101BC49B&1&3"));
        assert!(!is_device(r"USB\VID_046D&PID_C53F&MI_02\7&29A55BEC&0&0002"));
        assert!(!is_device(r"USB\VID_046D&PID_C53F&LAMPARRAY\7&29A55BEC&0&3_SLOT00"));
        assert!(!is_device(r"USB\ROOT_HUB30\4&1"));
    }
}
