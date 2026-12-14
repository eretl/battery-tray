//! Battery tray for Logitech G305, SteelSeries Arctis Nova 7X Gen 2 and Bluetooth
//! devices (Xbox controller, …).
//!
//! Tray: one Windows 11-style icon per pinned, connected device (or one showing the
//! lowest battery). Left-click: WinUI-style flyout. Right-click: Refresh / Quit.
#![windows_subsystem = "windows"]

mod devices;
mod i18n;
mod tray;
mod ui;

pub use devices::{Kind, Reading, State};

use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

/// Regular re-read interval; device plug/unplug events trigger an immediate read too.
const POLL: Duration = Duration::from_secs(15);

const WM_APP_READINGS: u32 = WM_APP + 1;
pub const WM_APP_TRAY: u32 = WM_APP + 2;
const WM_MOUSELEAVE: u32 = 0x02A3;
const NIN_SELECT: u32 = WM_USER; // left click on a tray icon
const NIN_KEYSELECT: u32 = WM_USER + 1; // Enter/Space on a focused tray icon
const THEME_TIMER: usize = 1;
const DEVCHANGE_TIMER: usize = 2;
const ANIM_TIMER: usize = 3;
const CMD_REFRESH: u32 = 1;
const CMD_QUIT: u32 = 2;

static MSG_HWND: AtomicIsize = AtomicIsize::new(0);

fn post(msg: u32, wparam: usize, lparam: isize) {
    let h = MSG_HWND.load(Ordering::SeqCst) as HWND;
    if !h.is_null() {
        unsafe { PostMessageW(h, msg, wparam, lparam) };
    }
}

// ---------------------------------------------------------------- state ---

struct App {
    hwnd: HWND,
    trays: Vec<TrayEntry>,
    next_uid: u32,
    readings: Vec<Reading>,
    have_readings: bool,
    updated: String,
    refreshing: bool,
    refresh_tx: Sender<()>,
    pinned: Vec<String>,
    theme: SysTheme,
    // flyout
    flyout: HWND,
    acrylic: bool,
    hover: bool,
    pressed: bool,
    refresh_btn: [f32; 4],
    row_rects: Vec<[f32; 4]>,
    hover_row: Option<usize>,
    /// Keyboard focus: row index, or `readings.len()` for the refresh button.
    focus: Option<usize>,
    focus_visible: bool,
    closed_at: Instant,
    anim: Option<(Instant, i32, i32)>, // start, from y, to y
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` with the app state; returns None if it is already borrowed (re-entrant call).
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

// ---------------------------------------------------------------- theme ---

fn reg_dword(path: *const u16, name: *const u16) -> Option<u32> {
    let mut v = 0u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, path, name, RRF_RT_REG_DWORD, null_mut(), &mut v as *mut u32 as _, &mut size)
    };
    (r == 0).then_some(v)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SysTheme {
    taskbar_dark: bool,
    /// "Show accent colour on Start and taskbar" is on.
    taskbar_accent: bool,
    apps_dark: bool,
    /// Accent shades as WinUI uses them: AccentLight2 on dark, AccentDark1 on light.
    accent_on_dark: u32,
    accent_on_light: u32,
    /// Paler / deeper accent shades (AccentLight3 / AccentDark2) for tray icons.
    accent_light3: u32,
    accent_dark2: u32,
}

impl SysTheme {
    fn accent(&self, dark: bool) -> u32 {
        if dark { self.accent_on_dark } else { self.accent_on_light }
    }
}

fn read_theme() -> SysTheme {
    let p = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let taskbar_dark = reg_dword(p, w!("SystemUsesLightTheme")) != Some(1);
    let apps_dark = reg_dword(p, w!("AppsUseLightTheme")) == Some(0);
    let taskbar_accent = reg_dword(p, w!("ColorPrevalence")) == Some(1);

    // AccentPalette: 8 RGBA entries, Light3, Light2, Light1, Base, Dark1, Dark2, Dark3, (unused).
    let mut pal = [0u8; 32];
    let mut size = 32u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            null_mut(),
            pal.as_mut_ptr() as _,
            &mut size,
        )
    } == 0
        && size >= 28;
    let entry = |i: usize| ((pal[i * 4] as u32) << 16) | ((pal[i * 4 + 1] as u32) << 8) | pal[i * 4 + 2] as u32;
    let (accent_on_dark, accent_on_light, accent_light3, accent_dark2) = if ok {
        (entry(1), entry(4), entry(0), entry(5))
    } else {
        // AccentColor is stored as 0xAABBGGRR.
        let a = reg_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor"))
            .map(|abgr| ((abgr & 0xFF) << 16) | (abgr & 0xFF00) | ((abgr >> 16) & 0xFF))
            .unwrap_or(0x0078D4);
        (a, a, a, a)
    };
    SysTheme { taskbar_dark, taskbar_accent, apps_dark, accent_on_dark, accent_on_light, accent_light3, accent_dark2 }
}

// ------------------------------------------------------------- pinning ---

const SETTINGS_KEY: *const u16 = w!("Software\\BatteryTray");

fn load_pinned() -> Vec<String> {
    let mut buf = [0u16; 4096];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, SETTINGS_KEY, w!("Pinned"), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as _, &mut size)
    };
    if r != 0 {
        return Vec::new();
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
    String::from_utf16_lossy(&buf[..len]).split('\n').filter(|s| !s.is_empty()).map(String::from).collect()
}

fn save_pinned(names: &[String]) {
    let v: Vec<u16> = names.join("\n").encode_utf16().chain([0]).collect();
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, SETTINGS_KEY, w!("Pinned"), REG_SZ, v.as_ptr() as _, (v.len() * 2) as u32);
    }
}

/// Lowest battery among connected devices (used when nothing is pinned).
fn lowest(app: &App) -> Option<&Reading> {
    app.readings.iter().filter(|r| r.state.is_some()).min_by_key(|r| r.state.map(|s| s.level))
}

// ------------------------------------------------------------ tray icon ---

fn describe(r: &Reading) -> String {
    match r.state {
        None => format!("{}: {}", r.name, i18n::tr().not_connected.to_lowercase()),
        Some(s) if s.charging => format!("{}: {}%, {}", r.name, s.level, i18n::tr().charging.to_lowercase()),
        Some(s) => format!("{}: {}%", r.name, s.level),
    }
}

/// `start` moved towards white (dark) or black (light) just far enough to reach `ratio`
/// contrast against `bg`.
fn readable(start: u32, bg: u32, dark: bool, ratio: f32) -> ui::Rgba {
    let c0 = ui::rgb(start, 1.0);
    let bgc = ui::rgb(bg, 1.0);
    let target = if dark { 1.0 } else { 0.0 };
    let mut c = c0;
    for i in 0..=20 {
        let k = i as f32 / 20.0;
        c = [c0[0] + (target - c0[0]) * k, c0[1] + (target - c0[1]) * k, c0[2] + (target - c0[2]) * k, 1.0];
        if ui::contrast(c, bgc) >= ratio {
            break;
        }
    }
    c
}

/// Theme for tray icons: follows the taskbar's light/dark mode and tints the icons with
/// the Windows accent colour (AccentLight2 on dark, AccentLight3 on an accent-coloured
/// taskbar, AccentDark2 on light), adjusted only as far as needed for 4.5:1 contrast.
fn tray_theme(th: &SysTheme) -> ui::Theme {
    let dark = th.taskbar_dark;
    let mut t = ui::theme(dark, th.accent(dark));
    let (start, bg) = match (dark, th.taskbar_accent) {
        (true, true) => (th.accent_light3, th.accent_dark2),
        (true, false) => (th.accent_on_dark, 0x202020),
        (false, _) => (th.accent_dark2, 0xF3F3F3),
    };
    let ink = readable(start, bg, dark, 4.5);
    t.text = ink;
    t.text2 = [ink[0], ink[1], ink[2], 0.6];
    t
}

/// Flyout theme, as Windows' own taskbar flyouts do it: follows the Windows mode, and
/// with "Show accent colour on Start and taskbar" gets an accent-tinted backdrop.
fn flyout_theme(th: &SysTheme) -> (bool, ui::Theme) {
    let dark = th.taskbar_dark;
    let mut t = ui::theme(dark, th.accent(dark));
    if th.taskbar_accent && dark {
        let bg = th.accent_dark2;
        t.tint = ui::rgb(bg, 0.82);
        t.fallback_bg = ui::rgb(bg, 1.0);
        t.footer = ui::rgb(0x000000, 0.22);
        t.accent = readable(th.accent_on_dark, bg, true, 3.0);
    }
    (dark, t)
}

struct TrayEntry {
    /// "" = automatic (lowest battery); otherwise the pinned device's name.
    key: String,
    icon: tray::NotifyIcon,
    drawn: Option<(Option<Kind>, Option<State>, SysTheme, i32)>,
}

fn clamp_tip(mut tip: String) -> String {
    let mut cut = tip.len().min(127);
    while !tip.is_char_boundary(cut) {
        cut -= 1;
    }
    tip.truncate(cut);
    tip
}

/// One tray icon per pinned, connected device, or a single automatic one otherwise.
fn update_tray(app: &mut App) {
    let mut wanted: Vec<String> = app
        .pinned
        .iter()
        .filter(|p| app.readings.iter().any(|r| &r.name == *p && r.state.is_some()))
        .cloned()
        .collect();
    if wanted.is_empty() {
        wanted.push(String::new());
    }

    app.trays.retain(|t| wanted.contains(&t.key));
    for (i, key) in wanted.iter().enumerate() {
        if app.trays.iter().any(|t| &t.key == key) {
            continue;
        }
        app.next_uid += 1;
        let icon = tray::NotifyIcon::new(app.hwnd, app.next_uid, if key.is_empty() { "<auto>" } else { key });
        let pos = i.min(app.trays.len());
        app.trays.insert(pos, TrayEntry { key: key.clone(), icon, drawn: None });
    }

    let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) }.max(16);
    let t = tray_theme(&app.theme);
    let auto = lowest(app).cloned();
    let mut trays = std::mem::take(&mut app.trays);
    for e in &mut trays {
        let dev = if e.key.is_empty() { auto.clone() } else { app.readings.iter().find(|r| r.name == e.key).cloned() };
        let (kind, state) = (dev.as_ref().map(|r| r.kind), dev.as_ref().and_then(|r| r.state));
        let key = (kind, state, app.theme, size);
        let pixels = (e.drawn != Some(key)).then(|| ui::tray_icon(size as usize, kind, state, &t));
        e.drawn = Some(key);

        let tip = if !app.have_readings {
            i18n::tr().tip_reading.to_string()
        } else if e.key.is_empty() {
            // Shown device first, then the other connected ones.
            let first = dev.as_ref().map(|r| r.name.clone());
            let mut lines: Vec<String> = dev.iter().map(describe).collect();
            lines.extend(app.readings.iter().filter(|r| r.state.is_some() && Some(&r.name) != first.as_ref()).map(describe));
            if lines.is_empty() { i18n::tr().no_devices.into() } else { lines.join("\n") }
        } else {
            dev.as_ref().map(describe).unwrap_or_default()
        };
        e.icon.set(pixels.as_deref().map(|p| (p, size)), &clamp_tip(tip));
    }
    app.trays = trays;
}

// --------------------------------------------------------------- flyout ---

fn flyout_size(rows: usize, dpi: u32) -> (i32, i32) {
    let s = dpi as f32 / 96.0;
    ((ui::FLYOUT_W * s).round() as i32, (ui::flyout_height(rows) * s).round() as i32)
}

fn animations_enabled() -> bool {
    let mut on: i32 = 1;
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut i32 as _, 0) };
    on != 0
}

/// Accessible name: Narrator reads the window title when the flyout opens.
fn flyout_title(a: &App) -> Vec<u16> {
    let mut s = format!("{}. ", i18n::tr().battery);
    s += &a.readings.iter().map(describe).collect::<Vec<_>>().join(". ");
    s.encode_utf16().chain([0]).collect()
}

fn open_flyout(anchor: RECT, keyboard: bool) {
    let Some((rows, dark, title)) = with_app(|a| (a.readings.len(), a.theme.taskbar_dark, flyout_title(a))) else { return };
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cx = (anchor.left + anchor.right) / 2;
        let cy = (anchor.top + anchor.bottom) / 2;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("BatteryTrayFlyout"),
            title.as_ptr(),
            WS_POPUP | WS_THICKFRAME,
            cx,
            cy,
            1,
            1,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        let set = |attr: i32, v: i32| DwmSetWindowAttribute(hwnd, attr as _, &v as *const i32 as _, 4);
        set(DWMWA_USE_IMMERSIVE_DARK_MODE as i32, dark as i32);
        set(DWMWA_WINDOW_CORNER_PREFERENCE as i32, DWMWCP_ROUND as i32);
        set(DWMWA_TRANSITIONS_FORCEDISABLED as i32, 1); // we animate ourselves
        let acrylic = set(DWMWA_SYSTEMBACKDROP_TYPE as i32, DWMSBT_TRANSIENTWINDOW as i32) == 0;
        let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        DwmExtendFrameIntoClientArea(hwnd, &m);

        let dpi = GetDpiForWindow(hwnd);
        let s = dpi as f32 / 96.0;
        let (w, h) = flyout_size(rows, dpi);
        let gap = (12.0 * s) as i32;
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromPoint(POINT { x: cx, y: cy }, MONITOR_DEFAULTTONEAREST), &mut mi);
        let wa = mi.rcWork;
        let x = (cx - w / 2).clamp(wa.left + gap, wa.right - w - gap);
        let from_bottom = cy >= wa.bottom - 1 || cy > (wa.top + wa.bottom) / 2;
        let y = if from_bottom { wa.bottom - h - gap } else { wa.top + gap };

        // Windows 11 flyouts slide in from the taskbar side.
        let offset = if animations_enabled() { (40.0 * s) as i32 * if from_bottom { 1 } else { -1 } } else { 0 };
        with_app(|a| {
            a.flyout = hwnd;
            a.acrylic = acrylic;
            a.hover = false;
            a.pressed = false;
            a.hover_row = None;
            a.focus = keyboard.then_some(0);
            a.focus_visible = keyboard;
            a.anim = (offset != 0).then(|| (Instant::now(), y + offset, y));
        });
        SetWindowPos(hwnd, HWND_TOPMOST, x, y + offset, w, h, SWP_FRAMECHANGED);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        if offset != 0 {
            SetTimer(hwnd, ANIM_TIMER, 8, None);
        }
    }
}

fn step_animation(hwnd: HWND) {
    const DURATION: f32 = 0.22;
    let Some(Some((start, from, to))) = with_app(|a| a.anim) else { return };
    let p = (start.elapsed().as_secs_f32() / DURATION).min(1.0);
    let ease = 1.0 - (1.0 - p).powi(3); // ease-out cubic
    let y = from + ((to - from) as f32 * ease).round() as i32;
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut r);
        SetWindowPos(hwnd, null_mut(), r.left, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        if p >= 1.0 {
            KillTimer(hwnd, ANIM_TIMER);
            with_app(|a| a.anim = None);
        }
    }
}

/// Resize the open flyout (e.g. device list changed), keeping its bottom edge.
fn relayout_flyout(hwnd: HWND, rows: usize) {
    unsafe {
        if let Some(title) = with_app(|a| flyout_title(a)) {
            SetWindowTextW(hwnd, title.as_ptr());
        }
        let dpi = GetDpiForWindow(hwnd);
        let (w, h) = flyout_size(rows, dpi);
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut r);
        let dh = h - (r.bottom - r.top);
        if dh != 0 {
            // Grow/shrink upwards, keeping the bottom edge; shift a running slide-in too.
            with_app(|a| {
                if let Some((_, from, to)) = a.anim.as_mut() {
                    *from -= dh;
                    *to -= dh;
                }
            });
            SetWindowPos(hwnd, null_mut(), r.left, r.top - dh, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        InvalidateRect(hwnd, null_mut(), 0);
    }
}

fn paint_flyout(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let (w, h) = ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
        let s = GetDpiForWindow(hwnd) as f32 / 96.0;

        let pixels = with_app(|a| {
            let (_, t) = flyout_theme(&a.theme);
            let status = if a.refreshing {
                i18n::tr().refreshing.to_string()
            } else if a.have_readings {
                format!("{}\n{}", i18n::tr().updated.replace("{}", &a.updated), i18n::tr().pin_hint)
            } else {
                i18n::tr().reading.to_string()
            };
            let mut c = ui::Canvas::new(w as usize, h as usize);
            let model = ui::FlyoutModel {
                readings: &a.readings,
                status: &status,
                hover_refresh: a.hover,
                press_refresh: a.pressed,
                hover_row: a.hover_row,
                pinned: &a.pinned,
                focus: if a.focus_visible { a.focus } else { None },
            };
            let hits = ui::render_flyout(&mut c, s, &t, a.acrylic, &model);
            a.refresh_btn = hits.refresh;
            a.row_rects = hits.rows;
            c.to_bgra_premul()
        });

        if let Some(pixels) = pixels {
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB as _;
            let mut bits = null_mut();
            let dib = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if !dib.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
                let mem = CreateCompatibleDC(hdc);
                let old = SelectObject(mem, dib);
                BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
                SelectObject(mem, old);
                DeleteDC(mem);
                DeleteObject(dib);
            }
        }
        EndPaint(hwnd, &ps);
    }
}

fn hit(b: [f32; 4], lparam: LPARAM) -> bool {
    let x = (lparam & 0xFFFF) as i16 as f32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
    x >= b[0] && x < b[0] + b[2] && y >= b[1] && y < b[1] + b[3]
}

fn in_refresh(a: &App, lparam: LPARAM) -> bool {
    hit(a.refresh_btn, lparam)
}

fn row_at(a: &App, lparam: LPARAM) -> Option<usize> {
    a.row_rects.iter().position(|&r| hit(r, lparam))
}

fn toggle_pin(row: usize) {
    with_app(|a| {
        let Some(name) = a.readings.get(row).map(|r| r.name.clone()) else { return };
        if let Some(i) = a.pinned.iter().position(|p| *p == name) {
            a.pinned.remove(i);
        } else {
            a.pinned.push(name);
        }
        save_pinned(&a.pinned);
        update_tray(a);
    });
}

/// `visible`: show "Refreshing…" (user-initiated); device events refresh quietly.
fn request_refresh(visible: bool) {
    with_app(|a| {
        a.refreshing |= visible;
        let _ = a.refresh_tx.send(());
        if visible && !a.flyout.is_null() {
            unsafe { InvalidateRect(a.flyout, null_mut(), 0) };
        }
    });
}

/// Keyboard handling for the flyout. Returns true if the key was used.
fn flyout_key(hwnd: HWND, vk: u16) -> bool {
    let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
    let action = with_app(|a| {
        let count = a.readings.len() + 1; // rows + refresh button
        let cur = a.focus;
        let next = |d: isize| Some(cur.map_or(if d > 0 { 0 } else { count - 1 }, |c| (c as isize + d).rem_euclid(count as isize) as usize));
        a.focus_visible = true;
        match vk {
            VK_TAB if shift => a.focus = next(-1),
            VK_TAB | VK_DOWN | VK_RIGHT => a.focus = next(1),
            VK_UP | VK_LEFT => a.focus = next(-1),
            VK_HOME => a.focus = Some(0),
            VK_END => a.focus = Some(count - 1),
            VK_RETURN | VK_SPACE => return Some(cur.map(|c| if c + 1 == count { usize::MAX } else { c })),
            _ => return None,
        }
        Some(None)
    })
    .flatten();
    match action {
        None => false,
        Some(None) => {
            unsafe { InvalidateRect(hwnd, null_mut(), 0) };
            true
        }
        Some(Some(usize::MAX)) => {
            request_refresh(true);
            true
        }
        Some(Some(row)) => {
            toggle_pin(row);
            unsafe { InvalidateRect(hwnd, null_mut(), 0) };
            true
        }
    }
}

unsafe extern "system" fn flyout_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE if wparam != 0 => return 0,
            WM_NCHITTEST => return HTCLIENT as LRESULT,
            WM_SETCURSOR => {
                let hand = with_app(|a| a.hover || a.hover_row.is_some()).unwrap_or(false);
                SetCursor(LoadCursorW(null_mut(), if hand { IDC_HAND } else { IDC_ARROW }));
                return 1;
            }
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                paint_flyout(hwnd);
                return 0;
            }
            WM_TIMER if wparam == ANIM_TIMER => {
                step_animation(hwnd);
                return 0;
            }
            WM_ACTIVATE => {
                if (wparam & 0xFFFF) as u32 == WA_INACTIVE {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            }
            WM_GETDLGCODE => return DLGC_WANTALLKEYS as LRESULT,
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if wparam == VK_ESCAPE as usize {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    return 0;
                }
                if flyout_key(hwnd, wparam as u16) {
                    return 0;
                }
            }
            WM_MOUSEMOVE => {
                let changed = with_app(|a| {
                    let h = in_refresh(a, lparam);
                    let r = row_at(a, lparam);
                    let changed = a.hover != h || a.hover_row != r;
                    a.hover = h;
                    a.hover_row = r;
                    changed
                });
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tme);
                if changed == Some(true) {
                    InvalidateRect(hwnd, null_mut(), 0);
                }
            }
            WM_MOUSELEAVE => {
                with_app(|a| {
                    a.hover = false;
                    a.pressed = false;
                    a.hover_row = None;
                });
                InvalidateRect(hwnd, null_mut(), 0);
            }
            WM_LBUTTONDOWN => {
                with_app(|a| {
                    a.pressed = in_refresh(a, lparam);
                    a.focus_visible = false; // focus rings only for keyboard use
                });
                InvalidateRect(hwnd, null_mut(), 0);
            }
            WM_LBUTTONUP => {
                let (clicked, row) = with_app(|a| {
                    (std::mem::replace(&mut a.pressed, false) && in_refresh(a, lparam), row_at(a, lparam))
                })
                .unwrap_or((false, None));
                if clicked {
                    request_refresh(true);
                } else if let Some(r) = row {
                    with_app(|a| a.focus = Some(r));
                    toggle_pin(r);
                }
                InvalidateRect(hwnd, null_mut(), 0);
            }
            WM_DPICHANGED => {
                let r = &*(lparam as *const RECT);
                let rows = with_app(|a| a.readings.len()).unwrap_or(1);
                let (w, h) = flyout_size(rows, ((wparam >> 16) & 0xFFFF) as u32);
                SetWindowPos(hwnd, null_mut(), r.left, r.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                return 0;
            }
            WM_DESTROY => {
                KillTimer(hwnd, ANIM_TIMER);
                with_app(|a| {
                    a.flyout = null_mut();
                    a.anim = None;
                    a.closed_at = Instant::now();
                });
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

// --------------------------------------------------- app message window ---

fn now_hhmm() -> String {
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    format!("{:02}:{:02}", t.wHour, t.wMinute)
}

fn toggle_flyout(uid: u32, keyboard: bool) {
    let info = with_app(|a| {
        let rect = a.trays.iter().find(|t| t.icon.uid == uid).or(a.trays.first()).and_then(|t| t.icon.rect());
        (a.flyout, a.closed_at.elapsed() < Duration::from_millis(300), rect)
    });
    let Some((open, recently_closed, rect)) = info else { return };
    unsafe {
        if !open.is_null() {
            PostMessageW(open, WM_CLOSE, 0, 0);
        } else if !recently_closed {
            let r = rect.unwrap_or_else(|| {
                let mut p: POINT = std::mem::zeroed();
                GetCursorPos(&mut p);
                RECT { left: p.x, top: p.y, right: p.x, bottom: p.y }
            });
            open_flyout(r, keyboard);
        }
    }
}

static TASKBAR_CREATED: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

unsafe extern "system" fn app_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if Some(&msg) == TASKBAR_CREATED.get() {
            // Explorer restarted: re-add all icons.
            with_app(|a| {
                for t in &mut a.trays {
                    t.icon.add();
                    t.drawn = None;
                }
                update_tray(a);
            });
            return 0;
        }
        match msg {
            WM_APP_READINGS => {
                let readings = *Box::from_raw(lparam as *mut Vec<Reading>);
                let flyout = with_app(|a| {
                    a.readings = readings;
                    a.have_readings = true;
                    a.refreshing = false;
                    a.updated = now_hhmm();
                    if a.focus.is_some_and(|f| f > a.readings.len()) {
                        a.focus = Some(a.readings.len());
                    }
                    update_tray(a);
                    (a.flyout, a.readings.len())
                });
                if let Some((f, rows)) = flyout {
                    if !f.is_null() {
                        relayout_flyout(f, rows);
                    }
                }
                return 0;
            }
            WM_APP_TRAY => {
                // NOTIFYICON_VERSION_4: LOWORD(lParam) = event, HIWORD(lParam) = icon id,
                // wParam = anchor point (x, y).
                let event = (lparam & 0xFFFF) as u32;
                let uid = ((lparam >> 16) & 0xFFFF) as u32;
                match event {
                    NIN_SELECT => toggle_flyout(uid, false),
                    NIN_KEYSELECT => toggle_flyout(uid, true),
                    WM_CONTEXTMENU => {
                        let x = (wparam & 0xFFFF) as i16 as i32;
                        let y = ((wparam >> 16) & 0xFFFF) as i16 as i32;
                        match tray::context_menu(hwnd, x, y, &[(CMD_REFRESH, i18n::tr().refresh), (0, ""), (CMD_QUIT, i18n::tr().quit)]) {
                            CMD_REFRESH => request_refresh(true),
                            CMD_QUIT => PostQuitMessage(0),
                            _ => {}
                        }
                    }
                    _ => {}
                }
                return 0;
            }
            WM_DEVICECHANGE => {
                // Any device arrival/removal (dongles, Bluetooth connects): re-read shortly,
                // once things settle. Debounced via a one-shot timer.
                const DBT_DEVNODES_CHANGED: usize = 0x0007;
                const DBT_DEVICEARRIVAL: usize = 0x8000;
                const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
                if matches!(wparam, DBT_DEVNODES_CHANGED | DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) {
                    SetTimer(hwnd, DEVCHANGE_TIMER, 1500, None);
                }
                return 1;
            }
            WM_TIMER if wparam == DEVCHANGE_TIMER => {
                KillTimer(hwnd, DEVCHANGE_TIMER);
                request_refresh(false);
                return 0;
            }
            WM_SETTINGCHANGE | WM_DPICHANGED | WM_DISPLAYCHANGE => {
                SetTimer(hwnd, THEME_TIMER, 300, None); // re-check theme/size soon
            }
            WM_TIMER if wparam == THEME_TIMER => {
                SetTimer(hwnd, THEME_TIMER, 2000, None);
                let th = read_theme();
                let flyout = with_app(|a| {
                    let changed = th != a.theme;
                    a.theme = th;
                    update_tray(a); // also picks up tray icon size changes
                    (changed && !a.flyout.is_null()).then_some(a.flyout)
                })
                .flatten();
                if let Some(f) = flyout {
                    tray::enable_dark_menus();
                    let dark = th.taskbar_dark as i32;
                    DwmSetWindowAttribute(f, DWMWA_USE_IMMERSIVE_DARK_MODE as _, &dark as *const i32 as _, 4);
                    InvalidateRect(f, null_mut(), 0);
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// Ask for device-interface arrival/removal notifications for all interface classes.
fn register_device_notifications(hwnd: HWND) {
    #[repr(C)]
    struct DevBroadcastDeviceInterface {
        size: u32,
        devicetype: u32,
        reserved: u32,
        classguid: windows_sys::core::GUID,
        name: [u16; 1],
    }
    const DBT_DEVTYP_DEVICEINTERFACE: u32 = 5;
    const DEVICE_NOTIFY_WINDOW_HANDLE: u32 = 0;
    const DEVICE_NOTIFY_ALL_INTERFACE_CLASSES: u32 = 4;
    let filter = DevBroadcastDeviceInterface {
        size: size_of::<DevBroadcastDeviceInterface>() as u32,
        devicetype: DBT_DEVTYP_DEVICEINTERFACE,
        reserved: 0,
        classguid: unsafe { std::mem::zeroed() },
        name: [0],
    };
    unsafe {
        RegisterDeviceNotificationW(
            hwnd as _,
            &filter as *const _ as _,
            DEVICE_NOTIFY_WINDOW_HANDLE | DEVICE_NOTIFY_ALL_INTERFACE_CLASSES,
        );
    }
}

// ----------------------------------------------------------------- main ---

fn main() {
    // Developer aid: dump tray icons as raw RGBA files into the given folder.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--render-test") {
        let dir = args.get(i + 1).cloned().unwrap_or_else(|| ".".into());
        let th = read_theme();
        for dark in [true, false] {
            let t = tray_theme(&SysTheme { taskbar_dark: dark, ..th });
            let cases = [
                ("mouse90", Some(Kind::Mouse), Some(State { level: 90, charging: false })),
                ("head43c", Some(Kind::Headset), Some(State { level: 43, charging: true })),
                ("pad100c", Some(Kind::Gamepad), Some(State { level: 100, charging: true })),
                ("pad15", Some(Kind::Gamepad), Some(State { level: 15, charging: false })),
                ("mouse7", Some(Kind::Mouse), Some(State { level: 7, charging: false })),
                ("none", None, None),
                ("kbd64", Some(Kind::Keyboard), Some(State { level: 64, charging: false })),
                ("bt80", Some(Kind::Bluetooth), Some(State { level: 80, charging: false })),
                ("mouse55c", Some(Kind::Mouse), Some(State { level: 55, charging: true })),
            ];
            for n in [16usize, 20, 24, 32] {
                for (name, k, st) in cases {
                    let px = ui::tray_icon(n, k, st, &t);
                    let _ = std::fs::write(format!("{dir}/{}_{n}_{name}.rgba", if dark { "d" } else { "l" }), px);
                }
            }
        }
        return;
    }
    if args.iter().any(|a| a == "--print") {
        for r in devices::poll_all() {
            println!("{}", describe(&r));
        }
        return;
    }
    let test_flyout = args.iter().any(|a| a == "--flyout");
    let test_keyboard = args.iter().any(|a| a == "--keyboard");

    unsafe {
        CreateMutexW(null_mut(), 0, w!("BatteryTrayMutex"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        tray::enable_dark_menus();
        let _ = TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
    }

    let hwnd = unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.lpfnWndProc = Some(app_proc);
        wc.lpszClassName = w!("BatteryTrayMsg");
        RegisterClassExW(&wc);
        wc.lpfnWndProc = Some(flyout_proc);
        wc.lpszClassName = w!("BatteryTrayFlyout");
        RegisterClassExW(&wc);

        // Hidden top-level window (not message-only) so it receives broadcasts:
        // TaskbarCreated, WM_SETTINGCHANGE, WM_DEVICECHANGE.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW, w!("BatteryTrayMsg"), w!("BatteryTray"), WS_POPUP, 0, 0, 0, 0,
            null_mut(), null_mut(), hinst, null_mut(),
        );
        MSG_HWND.store(hwnd as isize, Ordering::SeqCst);
        SetTimer(hwnd, THEME_TIMER, 2000, None);
        register_device_notifications(hwnd);
        hwnd
    };
    let _ = ui::fonts(); // load fonts up front

    // Worker thread polls devices.
    let (refresh_tx, refresh_rx) = mpsc::channel::<()>();
    std::thread::spawn(move || loop {
        let readings = Box::new(devices::poll_all());
        post(WM_APP_READINGS, 0, Box::into_raw(readings) as isize);
        match refresh_rx.recv_timeout(POLL) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while refresh_rx.try_recv().is_ok() {}
    });

    APP.with(|a| {
        *a.borrow_mut() = Some(App {
            hwnd,
            trays: Vec::new(),
            next_uid: 0,
            readings: Vec::new(),
            have_readings: false,
            updated: String::new(),
            refreshing: false,
            refresh_tx,
            pinned: load_pinned(),
            theme: read_theme(),
            flyout: null_mut(),
            acrylic: false,
            hover: false,
            pressed: false,
            refresh_btn: [0.0; 4],
            row_rects: Vec::new(),
            hover_row: None,
            focus: None,
            focus_visible: false,
            closed_at: Instant::now() - Duration::from_secs(10),
            anim: None,
        })
    });
    with_app(update_tray);

    if test_flyout || test_keyboard {
        // Anchor above the bottom-right corner of the primary work area.
        unsafe {
            let mut wa: RECT = std::mem::zeroed();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut RECT as _, 0);
            open_flyout(RECT { left: wa.right - 200, top: wa.bottom + 4, right: wa.right - 180, bottom: wa.bottom + 24 }, test_keyboard);
        }
    }

    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    APP.with(|a| a.borrow_mut().take()); // removes the tray icons
}
