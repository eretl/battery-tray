//! Battery readers: Logitech HID++ (G305), SteelSeries Arctis, Bluetooth (Windows PnP property).

use std::ffi::c_void;
use std::time::{Duration, Instant};

use hidapi::HidApi;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct State {
    pub level: u8,
    pub charging: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Mouse,
    Headset,
    Gamepad,
    Keyboard,
    Bluetooth,
}

impl Kind {
    fn from_name(name: &str) -> Kind {
        let n = name.to_lowercase();
        let has = |w: &[&str]| w.iter().any(|x| n.contains(x));
        if has(&["controller", "gamepad", "xbox", "dualsense", "steam"]) {
            Kind::Gamepad
        } else if has(&["headset", "headphone", "buds", "airpods", "arctis", "earbuds"]) {
            Kind::Headset
        } else if has(&["mouse", "mx "]) {
            Kind::Mouse
        } else if has(&["keyboard", "keys"]) {
            Kind::Keyboard
        } else {
            Kind::Bluetooth
        }
    }
}

#[derive(Clone, Debug)]
pub struct Reading {
    pub kind: Kind,
    pub name: String,
    pub state: Option<State>,
}

// ------------------------------------------------------------------ HID ---

/// Device paths found by earlier enumerations, keyed by (vid, pid, interface).
/// Opening a known path directly is far cheaper than enumerating HID devices.
static PATHS: std::sync::Mutex<Vec<((u16, u16, i32), std::ffi::CString)>> = std::sync::Mutex::new(Vec::new());

fn open(api: &mut HidApi, vid: u16, pid: u16, iface: i32, page: u16, usage: u16) -> Option<hidapi::HidDevice> {
    let key = (vid, pid, iface);
    let cached = PATHS.lock().ok()?.iter().find(|(k, _)| *k == key).map(|(_, p)| p.clone());
    if let Some(dev) = cached.and_then(|p| api.open_path(&p).ok()) {
        return Some(dev);
    }
    // Not known or gone: enumerate just this VID/PID.
    api.reset_devices().ok()?;
    api.add_devices(vid, pid).ok()?;
    let info = api.device_list().find(|d| d.interface_number() == iface && d.usage_page() == page && d.usage() == usage)?;
    let path = info.path().to_owned();
    let dev = info.open_device(api).ok();
    if let Ok(mut paths) = PATHS.lock() {
        paths.retain(|(k, _)| *k != key);
        if dev.is_some() {
            paths.push((key, path));
        }
    }
    dev
}

/// Logitech HID++ 2.0, feature 0x1000 (Battery Level Status), device index 1.
fn read_g305(api: &mut HidApi) -> Option<State> {
    let dev = open(api, 0x046D, 0xC53F, 2, 0xFF00, 0x02)?;
    let request = |feat: u8, func: u8, params: &[u8]| -> Option<[u8; 20]> {
        let mut msg = [0u8; 20];
        msg[..4].copy_from_slice(&[0x11, 0x01, feat, (func << 4) | 0x0A]);
        msg[4..4 + params.len()].copy_from_slice(params);
        dev.write(&msg).ok()?;
        let end = Instant::now() + Duration::from_millis(1500);
        let mut buf = [0u8; 20];
        while Instant::now() < end {
            let n = dev.read_timeout(&mut buf, 300).ok()?;
            if n >= 7 && buf[1] == 0x01 && (buf[2] == feat || buf[2] == 0xFF) && buf[3] & 0x0F == 0x0A {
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
    Some(State { level: r[4].min(100), charging: matches!(r[6], 1..=3) })
}

/// SteelSeries Arctis Nova 7X Gen 2 dongle: command 0xB0 on the 0xFFC0 interface.
/// Reply: [0xB0, ?, battery %, status (0 = headset off, 1 = charging), ...]
fn read_arctis(api: &mut HidApi) -> Option<State> {
    let dev = open(api, 0x1038, 0x229E, 3, 0xFFC0, 0x01)?;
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

// ------------------------------------------------------------ Bluetooth ---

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
    fn SetupDiGetDevicePropertyW(
        set: *mut c_void, data: *const SpDevinfoData, key: *const DevPropKey, ptype: *mut u32,
        buf: *mut u8, size: u32, required: *mut u32, flags: u32,
    ) -> i32;
    fn SetupDiDestroyDeviceInfoList(set: *mut c_void) -> i32;
}

const GUID_DEVCLASS_BLUETOOTH: Guid =
    Guid(0xE0CBF06C, 0xCD8B, 0x4647, [0xBB, 0x8A, 0x26, 0x3B, 0x43, 0xF0, 0xF9, 0x74]);
const DEVPKEY_BLUETOOTH_BATTERY: DevPropKey = DevPropKey {
    fmtid: Guid(0x104EA319, 0x6EE2, 0x4701, [0xBD, 0x47, 0x8D, 0xDB, 0xF4, 0x25, 0xBB, 0xE5]),
    pid: 2,
};
const DEVPKEY_DEVICE_ISCONNECTED: DevPropKey = DevPropKey {
    fmtid: Guid(0x83DA6326, 0x97A6, 0x4088, [0x94, 0x53, 0xA1, 0x92, 0x3F, 0x57, 0x3B, 0x29]),
    pid: 15,
};
const DEVPKEY_DEVICE_FRIENDLYNAME: DevPropKey = DevPropKey {
    fmtid: Guid(0xA45C254E, 0xDF1C, 0x4EFD, [0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0]),
    pid: 14,
};
const DIGCF_PRESENT: u32 = 0x2;

/// Live battery levels read straight from Bluetooth LE devices' Battery Service
/// (GATT 0x180F / characteristic 0x2A19), keyed by the device's devnode (DEVINST).
/// Windows' cached PnP battery property can lag; this asks the device itself.
fn gatt_battery_levels() -> std::collections::HashMap<u32, u8> {
    use windows_sys::Win32::Devices::Bluetooth::*;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation as di;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::core::GUID;

    const BATTERY_SERVICE: GUID = GUID {
        data1: 0x0000180F,
        data2: 0x0000,
        data3: 0x1000,
        data4: [0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB],
    };
    const BATTERY_LEVEL: u16 = 0x2A19;
    const FORCE_READ_FROM_DEVICE: u32 = 0x4;

    let mut out = std::collections::HashMap::new();
    unsafe {
        let set = di::SetupDiGetClassDevsW(&BATTERY_SERVICE, std::ptr::null(), std::ptr::null_mut(), di::DIGCF_PRESENT | di::DIGCF_DEVICEINTERFACE);
        if set == -1 || set == 0 {
            return out;
        }
        let mut idx = 0;
        loop {
            let mut ifd: di::SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            ifd.cbSize = size_of::<di::SP_DEVICE_INTERFACE_DATA>() as u32;
            if di::SetupDiEnumDeviceInterfaces(set, std::ptr::null(), &BATTERY_SERVICE, idx, &mut ifd) == 0 {
                break;
            }
            idx += 1;

            let mut need = 0u32;
            di::SetupDiGetDeviceInterfaceDetailW(set, &ifd, std::ptr::null_mut(), 0, &mut need, std::ptr::null_mut());
            if need == 0 {
                continue;
            }
            let mut buf = vec![0u64; need as usize / 8 + 1];
            let detail = buf.as_mut_ptr() as *mut di::SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = size_of::<di::SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut dev: di::SP_DEVINFO_DATA = std::mem::zeroed();
            dev.cbSize = size_of::<di::SP_DEVINFO_DATA>() as u32;
            if di::SetupDiGetDeviceInterfaceDetailW(set, &ifd, detail, need, std::ptr::null_mut(), &mut dev) == 0 {
                continue;
            }
            // The service devnode's parent is the BTHLE device itself.
            let mut parent = 0u32;
            if di::CM_Get_Parent(&mut parent, dev.DevInst, 0) != di::CR_SUCCESS {
                continue;
            }
            // Only ask devices Windows reports as connected (a read from an off device stalls).
            let mut ptype = 0u32;
            let mut connected = 0u8;
            let mut size = 1u32;
            let key = windows_sys::Win32::Foundation::DEVPROPKEY {
                fmtid: GUID { data1: 0x83DA6326, data2: 0x97A6, data3: 0x4088, data4: [0x94, 0x53, 0xA1, 0x92, 0x3F, 0x57, 0x3B, 0x29] },
                pid: 15,
            };
            let r = di::CM_Get_DevNode_PropertyW(parent, &key, &mut ptype, &mut connected, &mut size, 0);
            if r == di::CR_SUCCESS && connected == 0 {
                continue;
            }

            let path = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let h = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
            if h == INVALID_HANDLE_VALUE {
                continue;
            }
            let level = (|| {
                let mut services: [BTH_LE_GATT_SERVICE; 4] = std::mem::zeroed();
                let mut n = 0u16;
                if BluetoothGATTGetServices(h, 4, services.as_mut_ptr(), &mut n, 0) != 0 || n == 0 {
                    return None;
                }
                let mut chars: [BTH_LE_GATT_CHARACTERISTIC; 8] = std::mem::zeroed();
                let mut m = 0u16;
                if BluetoothGATTGetCharacteristics(h, &services[0], 8, chars.as_mut_ptr(), &mut m, 0) != 0 {
                    return None;
                }
                let ch = chars[..m as usize]
                    .iter()
                    .find(|c| c.CharacteristicUuid.IsShortUuid != 0 && c.CharacteristicUuid.Value.ShortUuid == BATTERY_LEVEL)?;
                let mut vbuf = [0u64; 4];
                let val = vbuf.as_mut_ptr() as *mut BTH_LE_GATT_CHARACTERISTIC_VALUE;
                let mut req = 0u16;
                if BluetoothGATTGetCharacteristicValue(h, ch, 32, val, &mut req, FORCE_READ_FROM_DEVICE) != 0 || (*val).DataSize < 1 {
                    return None;
                }
                Some((*val).Data[0])
            })();
            CloseHandle(h);
            if let Some(l) = level {
                out.insert(parent, l.min(100));
            }
        }
        di::SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// Last live GATT levels, reused between live reads.
static GATT_CACHE: std::sync::Mutex<Option<std::collections::HashMap<u32, u8>>> = std::sync::Mutex::new(None);

fn read_bluetooth(live_bt: bool) -> Vec<Reading> {
    let mut out = Vec::new();
    let live = {
        let mut cache = GATT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if live_bt || cache.is_none() {
            *cache = Some(gatt_battery_levels());
        }
        cache.clone().unwrap_or_default()
    };
    unsafe {
        let set = SetupDiGetClassDevsW(&GUID_DEVCLASS_BLUETOOTH, std::ptr::null(), std::ptr::null_mut(), DIGCF_PRESENT);
        if set.is_null() || set as isize == -1 {
            return out;
        }
        let prop = |data: &SpDevinfoData, key: &DevPropKey| -> Option<Vec<u8>> {
            let mut ptype = 0u32;
            let mut buf = vec![0u8; 512];
            let mut req = 0u32;
            let ok = SetupDiGetDevicePropertyW(set, data, key, &mut ptype, buf.as_mut_ptr(), buf.len() as u32, &mut req, 0);
            if ok == 0 {
                return None;
            }
            buf.truncate(req as usize);
            Some(buf)
        };
        let mut i = 0;
        loop {
            let mut data = SpDevinfoData {
                cb_size: std::mem::size_of::<SpDevinfoData>() as u32,
                class_guid: Guid(0, 0, 0, [0; 8]),
                dev_inst: 0,
                reserved: 0,
            };
            if SetupDiEnumDeviceInfo(set, i, &mut data) == 0 {
                break;
            }
            i += 1;
            let Some(battery) = prop(&data, &DEVPKEY_BLUETOOTH_BATTERY).and_then(|b| b.first().copied()) else {
                continue;
            };
            // DEVPROP_BOOLEAN: 0x00 = false, 0xFF = true. Paired but off -> offline row.
            let connected = prop(&data, &DEVPKEY_DEVICE_ISCONNECTED).and_then(|b| b.first().copied()) != Some(0);
            let name = prop(&data, &DEVPKEY_DEVICE_FRIENDLYNAME)
                .map(|b| {
                    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    String::from_utf16_lossy(&w).trim_end_matches('\0').to_string()
                })
                .unwrap_or_else(|| "Bluetooth device".into());
            // Prefer the live GATT value; fall back to Windows' cached property.
            let level = live.get(&data.dev_inst).copied().unwrap_or(battery.min(100));
            if std::env::var_os("BATTERY_TRAY_DEBUG").is_some() {
                eprintln!("bt devinst={} cached={battery} live={:?}", data.dev_inst, live.get(&data.dev_inst));
            }
            out.push(Reading {
                kind: Kind::from_name(&name),
                name,
                state: connected.then_some(State { level, charging: false }),
            });
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// Reads every device. `live_bt`: ask Bluetooth LE devices for a fresh level over the air
/// (wakes their radio); otherwise reuse the last live value.
pub fn poll_all(live_bt: bool) -> Vec<Reading> {
    // Devices are opened by cached path or a VID/PID-filtered enumeration (see `open`),
    // so skip hidapi's enumeration of every HID device on startup.
    static DISCOVERY_OFF: std::sync::Once = std::sync::Once::new();
    DISCOVERY_OFF.call_once(HidApi::disable_device_discovery);
    let mut api = HidApi::new().ok();
    let mut hid = |f: fn(&mut HidApi) -> Option<State>| api.as_mut().and_then(f);
    let mut v = vec![
        Reading { kind: Kind::Mouse, name: "Logitech G305".into(), state: hid(read_g305) },
        Reading { kind: Kind::Headset, name: "Arctis Nova 7X Gen 2".into(), state: hid(read_arctis) },
    ];
    v.extend(read_bluetooth(live_bt));
    v
}

