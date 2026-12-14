//! Native notification-area icons (Shell_NotifyIcon, NOTIFYICON_VERSION_4).
//!
//! Each icon is identified by a GUID derived from the exe path and a stable key
//! (the device name), so Windows remembers per-device "show on taskbar" settings
//! no matter in which order icons are created.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::GUID;

pub struct NotifyIcon {
    hwnd: HWND,
    pub uid: u32,
    guid: GUID,
    hicon: HICON,
    tip: String,
}

/// FNV-1a based, deterministic GUID for (exe path, key).
fn stable_guid(key: &str) -> GUID {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    let hash = |seed: u64| {
        let mut h = 0xcbf29ce484222325u64 ^ seed;
        for b in exe.bytes().chain([0]).chain(key.bytes()) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    };
    let (a, b) = (hash(0x9E3779B97F4A7C15), hash(0x2545F4914F6CDD1D));
    let mut d4 = b.to_be_bytes();
    d4[0] = (d4[0] & 0x3F) | 0x80; // RFC 4122 variant
    GUID {
        data1: (a >> 32) as u32,
        data2: (a >> 16) as u16,
        data3: ((a as u16) & 0x0FFF) | 0x4000, // version 4
        data4: d4,
    }
}

fn to_wide_buf<const N: usize>(s: &str) -> [u16; N] {
    let mut buf = [0u16; N];
    for (i, c) in s.encode_utf16().take(N - 1).enumerate() {
        buf[i] = c;
    }
    buf
}

/// HICON from straight-alpha RGBA pixels.
pub fn hicon_from_rgba(rgba: &[u8], n: i32) -> HICON {
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = n;
        bmi.bmiHeader.biHeight = -n;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB as _;
        let mut bits = null_mut();
        let hdc = GetDC(null_mut());
        let color = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        ReleaseDC(null_mut(), hdc);
        if color.is_null() {
            return null_mut();
        }
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (n * n * 4) as usize);
        for (d, s) in dst.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
            d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
        }
        let mask = CreateBitmap(n, n, 1, 1, null_mut());
        let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&ii);
        DeleteObject(mask);
        DeleteObject(color);
        icon
    }
}

impl NotifyIcon {
    fn data(&self, flags: u32) -> NOTIFYICONDATAW {
        let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        d.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        d.hWnd = self.hwnd;
        d.uID = self.uid;
        d.guidItem = self.guid;
        d.uFlags = flags | NIF_GUID;
        d.uCallbackMessage = crate::WM_APP_TRAY;
        d.hIcon = self.hicon;
        d.szTip = to_wide_buf::<128>(&self.tip);
        d
    }

    pub fn new(hwnd: HWND, uid: u32, key: &str) -> Self {
        let mut me = NotifyIcon { hwnd, uid, guid: stable_guid(key), hicon: null_mut(), tip: String::new() };
        me.add();
        me
    }

    /// (Re-)registers the icon with the shell, e.g. after Explorer restarts.
    pub fn add(&mut self) {
        unsafe {
            // A stale registration with the same GUID (crash, old process) blocks NIM_ADD.
            let del = self.data(0);
            Shell_NotifyIconW(NIM_DELETE, &del);
            let mut d = self.data(NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP | if self.hicon.is_null() { 0 } else { NIF_ICON });
            Shell_NotifyIconW(NIM_ADD, &d);
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &d);
        }
    }

    pub fn set(&mut self, rgba: Option<(&[u8], i32)>, tip: &str) {
        let mut flags = 0;
        let old = self.hicon;
        if let Some((px, n)) = rgba {
            let h = hicon_from_rgba(px, n);
            if !h.is_null() {
                self.hicon = h;
                flags |= NIF_ICON;
            }
        }
        if tip != self.tip {
            self.tip = tip.to_string();
            flags |= NIF_TIP | NIF_SHOWTIP;
        }
        if flags != 0 {
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.data(flags)) };
        }
        if flags & NIF_ICON != 0 && !old.is_null() {
            unsafe { DestroyIcon(old) };
        }
    }

    /// Windows notification (shown as a toast on Windows 10/11) from this icon.
    /// `icon`: optional large image as straight-alpha RGBA.
    pub fn balloon(&self, title: &str, text: &str, icon: Option<(&[u8], i32)>) {
        unsafe {
            let mut d = self.data(NIF_INFO);
            d.szInfoTitle = to_wide_buf::<64>(title);
            d.szInfo = to_wide_buf::<256>(text);
            let big = icon.map(|(px, n)| hicon_from_rgba(px, n)).filter(|h| !h.is_null());
            d.dwInfoFlags = match big {
                Some(h) => {
                    d.hBalloonIcon = h;
                    NIIF_USER | NIIF_LARGE_ICON
                }
                None => NIIF_WARNING,
            };
            let ok = Shell_NotifyIconW(NIM_MODIFY, &d);
            if std::env::var_os("BATTERY_TRAY_DEBUG").is_some() {
                eprintln!("balloon uid={} ok={ok} err={}", self.uid, GetLastError());
            }
            if let Some(h) = big {
                DestroyIcon(h);
            }
        }
    }

    /// Screen rectangle of the icon (physical px).
    pub fn rect(&self) -> Option<RECT> {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: self.uid,
            guidItem: self.guid,
        };
        let mut r: RECT = unsafe { std::mem::zeroed() };
        (unsafe { Shell_NotifyIconGetRect(&id, &mut r) } == 0).then_some(r)
    }
}

impl Drop for NotifyIcon {
    fn drop(&mut self) {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.data(0));
            if !self.hicon.is_null() {
                DestroyIcon(self.hicon);
            }
        }
    }
}

/// Right-click menu. Returns the chosen command id (0 = none).
pub fn context_menu(hwnd: HWND, x: i32, y: i32, items: &[(u32, &str)]) -> u32 {
    popup_menu(hwnd, x, y, items, None, true)
}

/// Popup menu at (x, y): opening upwards (`above`) or downwards, with an optional
/// radio-style check on `checked`. Returns the chosen command id (0 = none).
pub fn popup_menu(hwnd: HWND, x: i32, y: i32, items: &[(u32, &str)], checked: Option<u32>, above: bool) -> u32 {
    unsafe {
        let menu = CreatePopupMenu();
        for &(id, text) in items {
            if id == 0 {
                AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            } else {
                let w: Vec<u16> = text.encode_utf16().chain([0]).collect();
                let flags = MF_STRING | if checked == Some(id) { MF_CHECKED } else { 0 };
                AppendMenuW(menu, flags, id as usize, w.as_ptr());
            }
        }
        SetForegroundWindow(hwnd);
        let align = if above { TPM_BOTTOMALIGN } else { TPM_TOPALIGN };
        let cmd = TrackPopupMenuEx(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | align, x, y, hwnd, null_mut());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        cmd as u32
    }
}

/// Lets classic Win32 menus follow the system dark mode, like Windows 11's own tray menus.
/// Uses uxtheme's SetPreferredAppMode / FlushMenuThemes (ordinals 135/136).
pub fn enable_dark_menus() {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    unsafe {
        let ux = LoadLibraryW(windows_sys::core::w!("uxtheme.dll"));
        if ux.is_null() {
            return;
        }
        if let Some(f) = GetProcAddress(ux, 135 as _) {
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set_mode(1); // AllowDark: follow the system setting
        }
        if let Some(f) = GetProcAddress(ux, 136 as _) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}
