//! Low-battery notifications as Windows toasts (notification centre, buttons, grouping).
//!
//! The app isn't packaged, so it registers an AppUserModelID under
//! `HKCU\Software\Classes\AppUserModelId\BatteryTray` (display name and icon) and shows
//! toasts with that ID. Each device has its own tag: a new alert replaces the previous one,
//! and [`remove`] takes it away (e.g. when the device starts charging). Button clicks and
//! clicks on the toast arrive while the app runs, through the toast's Activated event,
//! and are posted to the app window as [`WM_APP_TOAST`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastActivatedEventArgs, ToastNotification, ToastNotificationManager};
use windows::core::{HSTRING, IInspectable, Interface};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const AUMID: &str = "BatteryTray";
const GROUP: &str = "battery";
/// wParam: [`OPEN`] or [`SNOOZE`]; lParam: `Box<String>` with the device name.
pub const WM_APP_TOAST: u32 = WM_APP + 6;
pub const OPEN: usize = 1;
pub const SNOOZE: usize = 2;

thread_local! {
    /// Shown toasts by device, kept alive so their Activated handlers stay registered.
    static SHOWN: RefCell<HashMap<String, ToastNotification>> = RefCell::new(HashMap::new());
}

fn data_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("BatteryTray");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Registers the app's notification identity (name and icon). Call once at startup.
pub fn register() {
    let icon = data_dir().map(|d| d.join("app.png"));
    if let Some(p) = &icon {
        let _ = std::fs::write(p, png(96, &crate::ui::app_icon(96)));
    }
    let set = |name: &str, value: &str| {
        let key: Vec<u16> = format!("Software\\Classes\\AppUserModelId\\{AUMID}").encode_utf16().chain([0]).collect();
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let v: Vec<u16> = value.encode_utf16().chain([0]).collect();
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, v.as_ptr() as _, (v.len() * 2) as u32) };
    };
    set("DisplayName", "Battery Tray");
    if !installed() {
        ensure_shortcut();
    }
    if let Some(p) = icon {
        set("IconUri", &p.display().to_string());
    }
}

/// Start menu shortcut that carries the app ID. Windows only displays toasts of an
/// unpackaged app whose ID belongs to a Start menu shortcut; the installer makes one, a
/// portable copy makes its own here, pointing at wherever it runs from. A shortcut made
/// here is marked by a `.portable` file holding the exe path, so it's rewritten when the
/// exe moves and never confused with the installer's.
fn ensure_shortcut() {
    let Some(appdata) = std::env::var_os("APPDATA") else { return };
    let Ok(exe) = std::env::current_exe() else { return };
    let programs = PathBuf::from(appdata).join("Microsoft\\Windows\\Start Menu\\Programs");
    let ours = |name: &str| std::fs::read_to_string(programs.join(format!("{name}.portable"))).ok();
    // "Battery Tray" unless an installed copy's shortcut has that name.
    let name = if programs.join("Battery Tray.lnk").exists() && ours("Battery Tray").is_none() {
        "Battery Tray (portable)"
    } else {
        "Battery Tray"
    };
    let here = exe.display().to_string();
    let lnk = programs.join(format!("{name}.lnk"));
    if lnk.exists() && ours(name).as_deref() == Some(here.as_str()) {
        return;
    }
    match write_shortcut(&lnk, &exe) {
        Ok(()) => {
            let _ = std::fs::write(programs.join(format!("{name}.portable")), here);
        }
        Err(e) => {
            if std::env::var_os("BATTERY_TRAY_DEBUG").is_some() {
                eprintln!("shortcut failed: {e:?}");
            }
        }
    }
}

fn write_shortcut(lnk: &std::path::Path, exe: &std::path::Path) -> windows::core::Result<()> {
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{PCWSTR, PWSTR};
    let wide = |s: &std::ffi::OsStr| -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        s.encode_wide().chain([0]).collect()
    };
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let exe_w = wide(exe.as_os_str());
        link.SetPath(PCWSTR(exe_w.as_ptr()))?;
        if let Some(dir) = exe.parent() {
            let d = wide(dir.as_os_str());
            link.SetWorkingDirectory(PCWSTR(d.as_ptr()))?;
        }
        let store: IPropertyStore = link.cast()?;
        let mut id = wide(std::ffi::OsStr::new(AUMID));
        let mut pv = PROPVARIANT::default();
        (*pv.Anonymous.Anonymous).vt = VT_LPWSTR;
        (*pv.Anonymous.Anonymous).Anonymous.pwszVal = PWSTR(id.as_mut_ptr());
        let set = store.SetValue(&PKEY_AppUserModel_ID, &pv);
        std::mem::forget(pv); // the string belongs to `id`, not to the PROPVARIANT
        set?;
        store.Commit()?;
        let file: IPersistFile = link.cast()?;
        let l = wide(lnk.as_os_str());
        file.Save(PCWSTR(l.as_ptr()), true)?;
    }
    Ok(())
}

/// Installed with the setup (which makes the Start menu shortcut itself).
fn installed() -> bool {
    std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("unins000.exe").exists())).unwrap_or(false)
}

/// Toast tag for a device (tags are limited to 64 characters).
fn tag(name: &str) -> String {
    // FNV-1a: stable across runs, unlike std's hasher.
    let h = name.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    format!("{h:016x}")
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Shows (or replaces) the alert for `device`. `icon`: RGBA pixels, `n`×`n`.
/// Returns false if toasts aren't available, so the caller can fall back to a balloon.
/// `snooze`: offer "Remind me in 30 min" (low-battery alerts).
pub fn show(hwnd: HWND, device: &str, title: &str, body: &str, icon: (&[u8], usize), snooze: bool) -> bool {
    let image = data_dir().and_then(|d| {
        let p = d.join(format!("toast-{}.png", tag(device)));
        std::fs::write(&p, png(icon.1, icon.0)).ok()?;
        Some(p)
    });
    let tr = crate::i18n::tr();
    let image_xml = image.map_or(String::new(), |p| {
        format!(r#"<image placement="appLogoOverride" src="file:///{}"/>"#, xml_escape(&p.display().to_string().replace('\\', "/")))
    });
    let snooze_xml = if snooze {
        format!(r#"<action content="{}" arguments="snooze" activationType="foreground"/>"#, xml_escape(tr.remind_later))
    } else {
        String::new()
    };
    let xml = format!(
        r#"<toast launch="open"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text>{image_xml}</binding></visual><actions>{snooze_xml}<action content="" arguments="dismiss" activationType="system"/></actions></toast>"#,
        xml_escape(title),
        xml_escape(body),
    );
    let hwnd = hwnd as usize;
    let device_owned = device.to_string();
    let result = (|| -> windows::core::Result<ToastNotification> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        toast.SetTag(&HSTRING::from(tag(device)))?;
        toast.SetGroup(&HSTRING::from(GROUP))?;
        let name = device_owned.clone();
        toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, args| {
            let what = args
                .as_ref()
                .and_then(|a| a.cast::<ToastActivatedEventArgs>().ok())
                .and_then(|a| a.Arguments().ok())
                .map_or(String::new(), |s| s.to_string_lossy());
            let action = if what == "snooze" { SNOOZE } else { OPEN };
            if std::env::var_os("BATTERY_TRAY_DEBUG").is_some() {
                eprintln!("toast activated: {what:?}");
            }
            let lparam = Box::into_raw(Box::new(name.clone())) as isize;
            unsafe { PostMessageW(hwnd as HWND, WM_APP_TOAST, action, lparam) };
            Ok(())
        }))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?.Show(&toast)?;
        Ok(toast)
    })();
    match result {
        Ok(toast) => {
            SHOWN.with(|s| s.borrow_mut().insert(device_owned, toast));
            true
        }
        Err(e) => {
            if std::env::var_os("BATTERY_TRAY_DEBUG").is_some() {
                eprintln!("toast failed: {e:?}");
            }
            false
        }
    }
}

/// Removes the device's alert from the screen and the notification centre.
pub fn remove(device: &str) {
    if SHOWN.with(|s| s.borrow_mut().remove(device)).is_none() {
        return;
    }
    if let Ok(history) = ToastNotificationManager::History() {
        let _ = history.RemoveGroupedTagWithId(&HSTRING::from(tag(device)), &HSTRING::from(GROUP), &HSTRING::from(AUMID));
    }
}

/// Number of this app's toasts in the notification centre (for tests and diagnostics).
pub fn history_count() -> Option<u32> {
    ToastNotificationManager::History().ok()?.GetHistoryWithId(&HSTRING::from(AUMID)).ok()?.Size().ok()
}

// --------------------------------------------------------------- PNG ---

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// Minimal PNG (RGBA, stored deflate blocks): small icons don't need compression.
pub fn png(n: usize, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(n * (n * 4 + 1));
    for row in rgba.chunks(n * 4).take(n) {
        raw.push(0); // filter: none
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push((i + 1 == blocks.len()) as u8);
        z.extend_from_slice(&(b.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(n as u32).to_be_bytes());
    ihdr.extend_from_slice(&(n as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_layout() {
        let p = png(2, &[255u8; 16]);
        assert_eq!(&p[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&p[12..16], b"IHDR");
        assert_eq!(crc32(b"IEND"), 0xAE426082);
    }

    #[test]
    fn tags_are_short_and_stable() {
        assert_eq!(tag("Logitech G305"), tag("Logitech G305"));
        assert_ne!(tag("a"), tag("b"));
        assert_eq!(tag("x").len(), 16);
    }
}
