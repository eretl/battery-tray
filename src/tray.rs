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
    /// The icon shown now: one of `frames`, not owned separately.
    hicon: HICON,
    tip: String,
    /// Icons made so far for what the icon currently shows, by frame (the charging pulse
    /// step; a steady icon has one). Reused instead of redrawn; cleared by `clear_frames`.
    frames: Vec<(u32, HICON)>,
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
        let mut me = NotifyIcon { hwnd, uid, guid: stable_guid(key), hicon: null_mut(), tip: String::new(), frames: Vec::new() };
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

    /// Forgets the cached frames (what the icon shows changed). The icon on screen stays
    /// until the next `show`.
    pub fn clear_frames(&mut self) {
        for &(_, h) in &self.frames {
            if h != self.hicon {
                unsafe { DestroyIcon(h) };
            }
        }
        self.frames.clear();
        // The shown icon is kept alive until it is replaced (see `show`).
        if !self.hicon.is_null() {
            self.frames.push((u32::MAX, self.hicon));
        }
    }

    /// Shows frame `frame`, drawing it with `draw` (RGBA, `n`×`n`) only the first time,
    /// and sets the tooltip.
    pub fn show(&mut self, frame: u32, n: i32, draw: impl FnOnce() -> Vec<u8>, tip: &str) {
        let mut flags = 0;
        let h = match self.frames.iter().find(|(f, _)| *f == frame) {
            Some(&(_, h)) => h,
            None => {
                let h = hicon_from_rgba(&draw(), n);
                if !h.is_null() {
                    self.frames.push((frame, h));
                }
                h
            }
        };
        let mut stale = None;
        if !h.is_null() && h != self.hicon {
            // A stale icon kept by `clear_frames` goes once it is no longer shown.
            stale = self.frames.iter().position(|&(f, o)| f == u32::MAX && o == self.hicon).map(|i| self.frames.remove(i).1);
            self.hicon = h;
            flags |= NIF_ICON;
        }
        if tip != self.tip {
            self.tip = tip.to_string();
            flags |= NIF_TIP | NIF_SHOWTIP;
        }
        if flags != 0 {
            // With NOTIFYICON_VERSION_4 every NIM_MODIFY must repeat NIF_SHOWTIP, or the
            // shell drops the standard tooltip (an icon-only update used to turn it off).
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.data(flags | NIF_TIP | NIF_SHOWTIP)) };
        }
        if let Some(old) = stale {
            unsafe { DestroyIcon(old) };
        }
    }

    /// Windows notification (shown as a toast on Windows 10/11) from this icon.
    /// `icon`: optional large image as straight-alpha RGBA.
    pub fn balloon(&self, title: &str, text: &str, icon: Option<(&[u8], i32)>) {
        unsafe {
            let mut d = self.data(NIF_INFO | NIF_TIP | NIF_SHOWTIP); // keep the tooltip (see `set`)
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
            let _ok = Shell_NotifyIconW(NIM_MODIFY, &d);
            debug_log!("balloon uid={} ok={_ok} err={}", self.uid, GetLastError());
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
            for &(_, h) in &self.frames {
                DestroyIcon(h);
            }
        }
    }
}
