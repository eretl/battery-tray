//! Bluetooth add-in: battery levels of paired Bluetooth devices.

use std::collections::HashMap;
use std::ffi::c_void;

use super::{Kind, Provider, Reading, State};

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
fn gatt_battery_levels() -> HashMap<u32, u8> {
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

    let mut out = HashMap::new();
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

/// Bluetooth devices that report a battery level: every paired device Windows knows a
/// battery level for (Windows' PnP property), refreshed by a live GATT read when allowed.
#[derive(Default)]
pub struct Bluetooth {
    /// Last live GATT levels, reused between live reads.
    live: Option<HashMap<u32, u8>>,
}

impl Provider for Bluetooth {
    fn poll(&mut self, live_bt: bool) -> Vec<Reading> {
        if live_bt || self.live.is_none() {
            self.live = Some(gatt_battery_levels());
        }
        read_bluetooth(self.live.as_ref().unwrap_or(&HashMap::new()))
    }
}

fn read_bluetooth(live: &HashMap<u32, u8>) -> Vec<Reading> {
    let mut out = Vec::new();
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
