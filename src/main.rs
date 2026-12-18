//! Battery tray for Logitech G305, SteelSeries Arctis Nova 7X Gen 2 and Bluetooth
//! devices (Xbox controller, …).
//!
//! Tray: one Windows 11-style icon per pinned, connected device (or one showing the
//! lowest battery). Left-click: WinUI-style flyout. Right-click: Refresh / Settings / Quit.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Debug logging to stderr, only in `dev` builds and with BATTERY_TRAY_DEBUG set.
macro_rules! debug_log {
    ($($t:tt)*) => {
        #[cfg(feature = "dev")]
        if std::env::var_os("BATTERY_TRAY_DEBUG").is_some() {
            eprintln!($($t)*);
        }
    };
}

mod a11y;
mod calendar;
#[cfg(feature = "dev")]
mod dev;
mod devices;
mod alerts;
#[cfg(test)]
mod tests;
mod history;
mod icons;
mod toast;
mod updater;
mod i18n;
mod menu;
mod tray;
mod ui;

pub use devices::{Kind, Reading, State};

use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

/// Regular re-read interval; device plug/unplug events trigger an immediate read too.
const POLL: Duration = Duration::from_secs(15);
/// How often Bluetooth LE devices are asked for a fresh level (wakes their radio).
const LIVE_BT_EVERY: Duration = Duration::from_secs(60);
/// With Windows' Energy saver on, polls are this many times rarer.
const SAVER_SLOWDOWN: u32 = 4;
const SAVER_LIVE_SLOWDOWN: u32 = 5;

const WM_APP_READINGS: u32 = WM_APP + 1;
pub const WM_APP_TRAY: u32 = WM_APP + 2;
/// Flyout: tell screen readers about focus (wParam 1: and a state/layout change).
const WM_APP_A11Y: u32 = WM_APP + 3;
/// Flyout: a screen reader invoked target wParam.
const WM_APP_A11Y_DO: u32 = WM_APP + 4;
/// Update check/install finished: lParam = Box<updater::Status>, or 0 = quit for the update.
const WM_APP_UPDATE: u32 = WM_APP + 5;
const WM_MOUSELEAVE: u32 = 0x02A3;
const NIN_SELECT: u32 = WM_USER; // left click on a tray icon
const NIN_KEYSELECT: u32 = WM_USER + 1; // Enter/Space on a focused tray icon
const THEME_TIMER: usize = 1;
const DEVCHANGE_TIMER: usize = 2;
const ANIM_TIMER: usize = 3;
/// Charging pulse of the tray icons: runs while a tray icon shows a charging device.
const PULSE_TIMER: usize = 4;
const PULSE_MS: u64 = 2400; // one slow breath
const PULSE_STEPS: u8 = 12; // brightness levels; each is drawn once and cached
const PULSE_TICK_MS: u32 = 125;
const CMD_REFRESH: u32 = 1;
const CMD_QUIT: u32 = 2;
const CMD_SETTINGS: u32 = 3;

static MSG_HWND: AtomicIsize = AtomicIsize::new(0);
/// `--test-alert`: pretend the first device is at 9 % in the first readings.

/// Data handed to the UI thread. The thread that has it puts it here and posts a message
/// without payload; the window procedure takes it out. A pointer in `lparam` instead would
/// let any program on the desktop post that message with an address of its choosing,
/// which the app would then read as a box; a forged message now finds nothing to take.
pub struct Mailbox<T>(std::sync::Mutex<std::collections::VecDeque<T>>);

impl<T> Mailbox<T> {
    pub const fn new() -> Self {
        Self(std::sync::Mutex::new(std::collections::VecDeque::new()))
    }

    pub fn put(&self, v: T) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push_back(v);
    }

    pub fn take(&self) -> Option<T> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
    }
}

/// Readings from the poll worker (`WM_APP_READINGS`).
static READINGS: Mailbox<Vec<Reading>> = Mailbox::new();
/// Update check or install results (`WM_APP_UPDATE`); `None`: quit, the update runs.
static UPDATES: Mailbox<Option<updater::Status>> = Mailbox::new();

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
    hidden: Vec<String>,
    /// Low-battery alert level per device (0 = off); others use DEFAULT_ALERT.
    alert_levels: Vec<(String, u8)>,
    startup: bool,
    /// Number inside the outline, or a ring around it (Settings → Tray icon).
    /// Default tray icon style ("TrayStyle", from before it was per device).
    tray_style: ui::TrayStyle,
    /// Per-device tray icon styles ("TrayStyles": "name<TAB>number|ring").
    tray_styles: Vec<(String, ui::TrayStyle)>,
    /// Charging pulse: current step (0..=PULSE_STEPS, PULSE_STEPS = brightest), and
    /// whether its timer runs.
    pulse: u8,
    pulsing: bool,
    /// Notification state per device (see `alerts.rs`).
    alerts: alerts::Alerts,
    /// Devices with the fully-charged notification on ("FullAlerts").
    full_alerts: Vec<String>,
    /// Per-device choice of keeping the pinned tray icon while disconnected
    /// ("OfflineIcons"); devices not in it follow `keeps_offline_icon`'s default.
    offline_icons: Vec<(String, bool)>,
    /// Devices that have reported a battery level on this PC ("SeenDevices"); others are
    /// not listed (see `keep_known`).
    seen: Vec<String>,
    /// Device whose notification options are open in Settings.
    expanded: Option<usize>,
    theme: SysTheme,
    // flyout
    flyout: HWND,
    acrylic: bool,
    view: ui::View,
    /// Where Back goes from Settings: the details it was opened from, else the main view.
    back_to: ui::View,
    /// What the details view's history chart shows (today when details open).
    span: ui::Span,
    /// After the next paint, put keyboard focus on the target with this action (the
    /// targets change when the chart's span does).
    refocus: Option<ui::Action>,
    /// Clickable elements from the last paint; hover/pressed/focus index into it.
    targets: Vec<ui::Target>,
    hover: Option<usize>,
    pressed: Option<usize>,
    focus: Option<usize>,
    focus_visible: bool,
    /// The mouse over the flyout (physical px), and where over the history chart it shows
    /// a reading (from the last paint).
    pointer: Option<(f32, f32)>,
    chart: Option<[f32; 4]>,
    /// Device list scroll offset and its limit (logical px), and its visible band (physical px).
    scroll: f32,
    max_scroll: f32,
    list_band: [f32; 2],
    closed_at: Instant,
    history: history::History,
    update: updater::Status,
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

pub(crate) fn load_list(value: &str) -> Vec<String> {
    let value: Vec<u16> = value.encode_utf16().chain([0]).collect();
    reg_string(SETTINGS_KEY, value.as_ptr()).map_or_else(Vec::new, |s| s.split('\n').filter(|s| !s.is_empty()).map(String::from).collect())
}

/// A REG_SZ value of any length under HKCU. The buffer is sized from the value itself: a
/// fixed buffer would read a long list (many devices seen) as missing, and the next save
/// would then overwrite it with only what is in memory.
pub(crate) fn reg_string(key: *const u16, value: *const u16) -> Option<String> {
    let mut buf: Vec<u16> = vec![0; 256];
    // The value can grow between asking its size and reading it: ask again then.
    for _ in 0..4 {
        let mut size = (buf.len() * 2) as u32;
        let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, value, RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as _, &mut size) };
        match r {
            0 => {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                return Some(String::from_utf16_lossy(&buf[..len]));
            }
            ERROR_MORE_DATA => buf = vec![0; (size as usize).div_ceil(2) + 1],
            _ => return None,
        }
    }
    None
}

pub fn list_text(names: &[String]) -> String {
    names.iter().map(|n| n.replace(['\r', '\n'], " ")).collect::<Vec<_>>().join("\n")
}

/// "name<TAB>level" lines; names cleaned so they can't add fields or lines.
fn save_alert_levels(levels: &[(String, u8)]) {
    save_list("AlertLevels", &levels.iter().map(|(n, l)| format!("{}\t{l}", devices::clean_name(n))).collect::<Vec<_>>());
}

/// "name<TAB>1|0" lines (see `keeps_offline_icon`).
fn save_offline_icons(icons: &[(String, bool)]) {
    save_list("OfflineIcons", &icons.iter().map(|(n, k)| format!("{}\t{}", devices::clean_name(n), u8::from(*k))).collect::<Vec<_>>());
}

/// Saves one entry per line. Line breaks inside an entry become spaces, so an entry
/// (a device name) can't add lines of its own.
pub(crate) fn save_list(value: &str, names: &[String]) {
    let value: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let v: Vec<u16> = list_text(names).encode_utf16().chain([0]).collect();
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, SETTINGS_KEY, value.as_ptr(), REG_SZ, v.as_ptr() as _, (v.len() * 2) as u32);
    }
}

const RUN_KEY: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

fn startup_enabled() -> bool {
    let mut size = 0u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, w!("BatteryTray"), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut size) == 0 }
}

/// Adds/removes the HKCU Run entry pointing at this exe.
fn set_startup(on: bool) {
    unsafe {
        if on {
            let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
            let v: Vec<u16> = format!("\"{exe}\"").encode_utf16().chain([0]).collect();
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("BatteryTray"), REG_SZ, v.as_ptr() as _, (v.len() * 2) as u32);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("BatteryTray"));
        }
    }
}

/// Alert level used for devices without their own setting.
const DEFAULT_ALERT: u8 = alerts::DEFAULT_LEVEL;
const ALERT_CHOICES: [u8; 8] = [0, 10, 15, 20, 25, 30, 40, 50];

/// "AlertLevels": lines of "name<TAB>level". Devices from the older "NoAlerts" list are off.
fn load_alert_levels() -> Vec<(String, u8)> {
    let mut v: Vec<(String, u8)> = load_list("AlertLevels")
        .iter()
        .filter_map(|l| {
            let (n, lv) = l.rsplit_once('\t')?;
            Some((n.to_string(), lv.parse().ok()?))
        })
        .collect();
    for n in load_list("NoAlerts") {
        if !v.iter().any(|(m, _)| *m == n) {
            v.push((n, 0));
        }
    }
    v
}

fn alert_level(a: &App, name: &str) -> u8 {
    a.alert_levels.iter().find(|(n, _)| n == name).map_or(DEFAULT_ALERT, |&(_, l)| l)
}

/// Forgets a device: its settings, alert state and history, and that it was seen. It is
/// listed again (with default settings) once it reports a battery level.
fn forget_device(a: &mut App, name: &str) {
    for list in [&mut a.pinned, &mut a.hidden, &mut a.full_alerts, &mut a.seen] {
        list.retain(|n| n != name);
    }
    a.alert_levels.retain(|(n, _)| n != name);
    a.offline_icons.retain(|(n, _)| n != name);
    a.tray_styles.retain(|(n, _)| n != name);
    a.readings.retain(|r| r.name != name);
    a.alerts.forget(name);
    a.history.forget(name);
}

/// Asks (a one-item menu over the button) before removing `readings[i]`.
fn confirm_remove(hwnd: HWND, i: usize) {
    let Some((name, rect, dark, theme, keyboard)) = with_app(|a| {
        let name = a.readings.get(i)?.name.clone();
        let rect = a.targets.iter().find(|t| t.action == ui::Action::Remove(i))?.rect;
        let (dark, t) = flyout_theme(&a.theme);
        Some((name, rect, dark, t, a.focus_visible))
    })
    .flatten() else {
        return;
    };
    let mut p = POINT { x: rect[0] as i32, y: rect[1] as i32 };
    unsafe { ClientToScreen(hwnd, &mut p) };
    let button = RECT { left: p.x, top: p.y, right: p.x + rect[2] as i32, bottom: p.y + rect[3] as i32 };
    let items = vec![menu::Item::new(1, i18n::tr().remove_confirm, Some('\u{E74D}'))];
    let cmd = menu::show(hwnd, menu::Place::Over(button), items, None, dark, theme, keyboard);
    unsafe { InvalidateRect(hwnd, null_mut(), 0) };
    if cmd != 1 {
        return;
    }
    toast::remove(&name);
    with_app(|a| {
        forget_device(a, &name);
        for (list, value) in [(&a.pinned, "Pinned"), (&a.hidden, "Hidden"), (&a.full_alerts, "FullAlerts"), (&a.seen, "SeenDevices")] {
            save_list(value, list);
        }
        save_alert_levels(&a.alert_levels);
        save_offline_icons(&a.offline_icons);
        save_tray_styles(&a.tray_styles);
        a.expanded = None;
        a.focus = None;
        a.back_to = ui::View::Main; // the details it came from may be this device's
        update_tray(a);
    });
    relayout_flyout(hwnd);
}

/// Opens the alert-level menu under the device's alert button and stores the choice.
fn choose_alert_level(hwnd: HWND, i: usize) {
    let Some((name, current, rect)) = with_app(|a| {
        let name = a.readings.get(i)?.name.clone();
        let rect = a.targets.iter().find(|t| t.action == ui::Action::Alerts(i))?.rect;
        Some((name.clone(), alert_level(a, &name), rect))
    })
    .flatten() else {
        return;
    };
    let items: Vec<menu::Item> = ALERT_CHOICES
        .iter()
        .map(|&l| {
            let label = if l == 0 { i18n::tr().off.to_string() } else { format!("{l}%") };
            menu::Item::new(l as u32 + 1, &label, None)
        })
        .collect();
    let mut p = POINT { x: rect[0] as i32, y: rect[1] as i32 };
    unsafe { ClientToScreen(hwnd, &mut p) };
    let button = RECT { left: p.x, top: p.y, right: p.x + rect[2] as i32, bottom: p.y + rect[3] as i32 };
    let Some((dark, theme, keyboard)) = with_app(|a| {
        let (dark, t) = flyout_theme(&a.theme);
        (dark, t, a.focus_visible)
    }) else {
        return;
    };
    let cmd = menu::show(hwnd, menu::Place::Over(button), items, Some(current as u32 + 1), dark, theme, keyboard);
    unsafe { InvalidateRect(hwnd, null_mut(), 0) };
    if cmd == 0 {
        return;
    }
    let level = (cmd - 1) as u8;
    with_app(|a| {
        a.alert_levels.retain(|(n, _)| *n != name);
        if level != DEFAULT_ALERT {
            a.alert_levels.push((name.clone(), level));
        }
        save_alert_levels(&a.alert_levels);
        save_list("NoAlerts", &[]);
        a.alerts.alerted.remove(&name); // re-evaluate against the new level
    });
}

fn load_tray_style() -> ui::TrayStyle {
    match load_list("TrayStyle").first().map(String::as_str) {
        Some("ring") => ui::TrayStyle::Ring,
        _ => ui::TrayStyle::Number,
    }
}

/// A device's tray icon style: its own choice, else the default.
pub fn tray_style_of(name: &str, default: ui::TrayStyle, styles: &[(String, ui::TrayStyle)]) -> ui::TrayStyle {
    styles.iter().find(|(n, _)| n == name).map_or(default, |&(_, st)| st)
}

fn style_word(style: ui::TrayStyle) -> &'static str {
    if style == ui::TrayStyle::Ring { "ring" } else { "number" }
}

pub fn parse_tray_styles(lines: &[String]) -> Vec<(String, ui::TrayStyle)> {
    lines
        .iter()
        .filter_map(|l| {
            let (name, st) = l.rsplit_once('\t')?;
            let st = match st {
                "ring" => ui::TrayStyle::Ring,
                "number" => ui::TrayStyle::Number,
                _ => return None,
            };
            Some((name.to_string(), st))
        })
        .collect()
}

fn save_tray_styles(styles: &[(String, ui::TrayStyle)]) {
    save_list("TrayStyles", &styles.iter().map(|(n, st)| format!("{}\t{}", devices::clean_name(n), style_word(*st))).collect::<Vec<_>>());
}

/// The tray icon style's menu labels, in menu order.
fn tray_style_choices() -> [(ui::TrayStyle, &'static str); 2] {
    let tr = i18n::tr();
    [(ui::TrayStyle::Number, tr.style_number), (ui::TrayStyle::Ring, tr.style_ring)]
}

/// Opens the tray icon style menu over a device's combo box, stores the choice and
/// redraws the tray icons.
fn choose_tray_style(hwnd: HWND, i: usize) {
    let Some((name, current, rect, dark, theme, keyboard)) = with_app(|a| {
        let name = a.readings.get(i)?.name.clone();
        let rect = a.targets.iter().find(|t| t.action == ui::Action::TrayStyle(i))?.rect;
        let (dark, t) = flyout_theme(&a.theme);
        Some((name.clone(), tray_style_of(&name, a.tray_style, &a.tray_styles), rect, dark, t, a.focus_visible))
    })
    .flatten() else {
        return;
    };
    let choices = tray_style_choices();
    let items: Vec<menu::Item> = choices.iter().enumerate().map(|(k, (_, l))| menu::Item::new(k as u32 + 1, l, None)).collect();
    let selected = choices.iter().position(|(st, _)| *st == current).map(|k| k as u32 + 1);
    let mut p = POINT { x: rect[0] as i32, y: rect[1] as i32 };
    unsafe { ClientToScreen(hwnd, &mut p) };
    let button = RECT { left: p.x, top: p.y, right: p.x + rect[2] as i32, bottom: p.y + rect[3] as i32 };
    let cmd = menu::show(hwnd, menu::Place::Over(button), items, selected, dark, theme, keyboard);
    unsafe { InvalidateRect(hwnd, null_mut(), 0) };
    let Some(&(style, _)) = (cmd as usize).checked_sub(1).and_then(|k| choices.get(k)) else { return };
    with_app(|a| {
        a.tray_styles.retain(|(n, _)| *n != name);
        a.tray_styles.push((name, style));
        save_tray_styles(&a.tray_styles);
        update_tray(a);
    });
}

fn toggle_name(list: &mut Vec<String>, name: &str) {
    if let Some(i) = list.iter().position(|p| p == name) {
        list.remove(i);
    } else {
        list.push(name.to_string());
    }
}

/// Lowest battery among connected devices (used when nothing is pinned).
fn lowest(app: &App) -> Option<&Reading> {
    lowest_of(&app.readings, &app.hidden)
}

/// The connected, not hidden device with the lowest battery (the automatic tray icon).
fn lowest_of<'a>(readings: &'a [Reading], hidden: &[String]) -> Option<&'a Reading> {
    readings.iter().filter(|r| r.state.is_some() && !hidden.contains(&r.name)).min_by_key(|r| r.state.map(|s| s.level))
}

// ------------------------------------------------------------ tray icon ---

/// A device's state in words; `last`: its last recorded level, said when it is not connected.
fn describe(r: &Reading, last: Option<u8>) -> String {
    match r.state {
        None => match last {
            Some(l) => format!("{}: {}, {l}%", r.name, i18n::tr().not_connected.to_lowercase()),
            None => format!("{}: {}", r.name, i18n::tr().not_connected.to_lowercase()),
        },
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
    /// What the icon shows (kind, device, state, style, theme, size). When it changes, the
    /// icon's cached frames are dropped; pulse steps are frames of the same key.
    drawn: Option<(Option<Kind>, Option<String>, Option<State>, bool, ui::TrayStyle, SysTheme, i32)>,
}

/// Fits a tooltip into Windows' buffer: 127 UTF-16 units (plus the terminating zero).
/// Drops whole lines from the end, so no device's line is cut in the middle; a single
/// line that is too long is cut at a character boundary.
fn clamp_tip(tip: String) -> String {
    const MAX: usize = 127;
    let units = |s: &str| s.encode_utf16().count();
    if units(&tip) <= MAX {
        return tip;
    }
    let mut out = String::new();
    for line in tip.lines() {
        let extra = units(line) + usize::from(!out.is_empty());
        if units(&out) + extra > MAX {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    if out.is_empty() {
        // One long line: as many whole characters as fit.
        let mut n = 0;
        out = tip.chars().take_while(|c| { n += c.len_utf16(); n <= MAX }).collect();
    }
    out
}

/// Keys of the tray icons to show: each pinned device that is not hidden, in pin order,
/// or `""` (one automatic icon) if there is none. A disconnected pinned device keeps its
/// icon (drawn dimmed with a ✕) if `keeps_offline_icon` says so.
fn tray_keys(pinned: &[String], hidden: &[String], offline_icons: &[(String, bool)], readings: &[Reading]) -> Vec<String> {
    let reading = |p: &String| readings.iter().find(|r| &r.name == p);
    let keep = |p: &String| match reading(p) {
        Some(r) => r.state.is_some() || keeps_offline_icon(Some(r.kind), p, offline_icons),
        None => keeps_offline_icon(None, p, offline_icons),
    };
    let mut wanted: Vec<String> = pinned
        .iter()
        .filter(|p| !hidden.contains(p) && keep(p))
        .cloned()
        .collect();
    if wanted.is_empty() {
        wanted.push(String::new());
    }
    wanted
}

/// Whether a pinned device keeps its tray icon while disconnected: the user's choice
/// (Settings → Keep tray icon when disconnected), else by kind: yes for mice, headsets and
/// keyboards (used every day, worth seeing when off), no for the rest (controllers and
/// other Bluetooth devices, often off for days). Unknown devices: no.
pub fn keeps_offline_icon(kind: Option<Kind>, name: &str, overrides: &[(String, bool)]) -> bool {
    overrides
        .iter()
        .find(|(n, _)| n == name)
        .map_or(matches!(kind, Some(Kind::Mouse | Kind::Headset | Kind::Keyboard)), |&(_, keep)| keep)
}

/// "OfflineIcons": lines of "name<TAB>1" (keep) or "name<TAB>0" (remove).
fn load_offline_icons() -> Vec<(String, bool)> {
    load_list("OfflineIcons")
        .iter()
        .filter_map(|l| l.split_once('\t'))
        .map(|(n, v)| (n.to_string(), v == "1"))
        .collect()
}

/// Leaves out devices that have never reported a battery level on this PC (built-in
/// devices the user doesn't own, a receiver whose device was never switched on), and
/// remembers the ones reporting now, so they stay listed ("Not connected") when they
/// are off. Returns whether `seen` changed.
fn keep_known(readings: &mut Vec<Reading>, seen: &mut Vec<String>) -> bool {
    let before = seen.len();
    for r in readings.iter().filter(|r| r.state.is_some()) {
        if !seen.contains(&r.name) {
            seen.push(r.name.clone());
        }
    }
    readings.retain(|r| seen.contains(&r.name));
    seen.len() != before
}

/// Devices known at start: the saved list, plus (for settings from before it existed)
/// devices with battery history or pinned.
fn load_seen(history: &history::History, pinned: &[String]) -> Vec<String> {
    let mut seen = load_list("SeenDevices");
    for n in history.names().chain(pinned) {
        if !seen.contains(n) {
            seen.push(n.clone());
        }
    }
    seen
}

fn update_tray(app: &mut App) {
    let wanted = tray_keys(&app.pinned, &app.hidden, &app.offline_icons, &app.readings);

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
    let animate = animations_enabled() && !SAVER.load(Ordering::Relaxed) && !paused();
    let mut any_charging = false;
    for e in &mut trays {
        let dev = if e.key.is_empty() { auto.clone() } else { app.readings.iter().find(|r| r.name == e.key).cloned() };
        let (kind, state) = (dev.as_ref().map(|r| r.kind), dev.as_ref().and_then(|r| r.state));
        let name = dev.as_ref().map(|r| r.name.clone());
        let charging = state.is_some_and(|s| s.charging);
        any_charging |= charging;
        let pulse = if charging && animate { app.pulse } else { PULSE_STEPS };
        // A pinned device known to be disconnected (not just not read yet).
        let offline = !e.key.is_empty() && state.is_none() && app.have_readings;
        let style = name.as_deref().map_or(app.tray_style, |n| tray_style_of(n, app.tray_style, &app.tray_styles));
        let key = (kind, name, state, offline, style, app.theme, size);
        if e.drawn.as_ref() != Some(&key) {
            e.icon.clear_frames();
        }
        let draw = || match offline {
            true => ui::tray_icon_offline(size as usize, kind, key.1.as_deref(), style, &t),
            false => ui::tray_icon(size as usize, kind, key.1.as_deref(), state, style, pulse as f32 / PULSE_STEPS as f32, &t),
        };

        let tip = if !app.have_readings {
            i18n::tr().tip_reading.to_string()
        } else if e.key.is_empty() {
            // Shown device first, then the other connected ones.
            let first = dev.as_ref().map(|r| r.name.clone());
            let mut lines: Vec<String> = dev.iter().map(|r| describe(r, app.history.last_level(&r.name))).collect();
            lines.extend(
                app.readings
                    .iter()
                    .filter(|r| r.state.is_some() && !app.hidden.contains(&r.name) && Some(&r.name) != first.as_ref())
                    .map(|r| describe(r, None)),
            );
            if lines.is_empty() { i18n::tr().no_devices.into() } else { lines.join("\n") }
        } else {
            dev.as_ref().map(|r| describe(r, app.history.last_level(&r.name))).unwrap_or_default()
        };
        e.icon.show(pulse as u32, size, draw, &clamp_tip(tip));
        e.drawn = Some(key);
    }
    app.trays = trays;

    // Pulse while something charges and someone can see it: animation effects on,
    // Energy saver off, not locked, display on.
    let pulse = any_charging && animate && !SAVER.load(Ordering::Relaxed) && !paused();
    if pulse != app.pulsing {
        app.pulsing = pulse;
        unsafe {
            if pulse {
                SetTimer(app.hwnd, PULSE_TIMER, PULSE_TICK_MS, None);
            } else {
                KillTimer(app.hwnd, PULSE_TIMER);
                app.pulse = PULSE_STEPS;
            }
        }
    }
}

// ------------------------------------------------------------ power use ---

/// The session is locked, or the display is off: nobody is looking, so polling and the
/// charging pulse pause until it's back.
static LOCKED: AtomicBool = AtomicBool::new(false);
static DISPLAY_OFF: AtomicBool = AtomicBool::new(false);
/// Windows' Energy saver (or the older battery saver) is on.
static SAVER: AtomicBool = AtomicBool::new(false);

fn paused() -> bool {
    LOCKED.load(Ordering::Relaxed) || DISPLAY_OFF.load(Ordering::Relaxed)
}

/// Windows 11 Energy saver status (winnt.h; not in windows-sys yet). Data: 0 off,
/// 1 standard, 2 high savings.
const GUID_ENERGY_SAVER_STATUS: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0x550e8400_e29b_41d4_a716_446655440000);

/// Asks Windows for lock/unlock, display on/off and Energy saver changes. Each power
/// setting is also sent once right away with its current value.
fn register_power_notifications(hwnd: HWND) {
    use windows_sys::Win32::System::Power::RegisterPowerSettingNotification;
    use windows_sys::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
    use windows_sys::Win32::System::SystemServices::{GUID_CONSOLE_DISPLAY_STATE, GUID_POWER_SAVING_STATUS};
    unsafe {
        WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        for g in [GUID_CONSOLE_DISPLAY_STATE, GUID_ENERGY_SAVER_STATUS, GUID_POWER_SAVING_STATUS] {
            // Handles are released by Windows when the window is destroyed with the process.
            RegisterPowerSettingNotification(hwnd as _, &g, DEVICE_NOTIFY_WINDOW_HANDLE);
        }
    }
}

/// Handles a `PBT_POWERSETTINGCHANGE` (`lparam`: POWERBROADCAST_SETTING).
unsafe fn power_setting_changed(lparam: LPARAM) {
    use windows_sys::Win32::System::Power::POWERBROADCAST_SETTING;
    use windows_sys::Win32::System::SystemServices::{GUID_CONSOLE_DISPLAY_STATE, GUID_POWER_SAVING_STATUS};
    let s = unsafe { &*(lparam as *const POWERBROADCAST_SETTING) };
    if s.DataLength < 4 {
        return;
    }
    let value = unsafe { std::ptr::read_unaligned(s.Data.as_ptr() as *const u32) };
    let same = |g: &windows_sys::core::GUID| {
        let p = &s.PowerSetting;
        p.data1 == g.data1 && p.data2 == g.data2 && p.data3 == g.data3 && p.data4 == g.data4
    };
    if same(&GUID_CONSOLE_DISPLAY_STATE) {
        DISPLAY_OFF.store(value == 0, Ordering::Relaxed); // 1 on, 2 dimmed
    } else if same(&GUID_ENERGY_SAVER_STATUS) || same(&GUID_POWER_SAVING_STATUS) {
        SAVER.store(value != 0, Ordering::Relaxed);
    } else {
        return;
    }
    power_state_changed();
}

/// After a lock, display or Energy saver change: refresh when coming back, and start or
/// stop the pulse.
fn power_state_changed() {
    static WAS_PAUSED: AtomicBool = AtomicBool::new(false);
    let now = paused();
    let resumed = WAS_PAUSED.swap(now, Ordering::Relaxed) && !now;
    if resumed {
        request_refresh(false); // also wakes the worker from its pause
    }
    with_app(update_tray);
}

/// Efficiency mode (EcoQoS): Windows may run the process slower and on efficient cores.
/// On while the flyout is closed, off while it is open so its animation stays smooth.
fn set_efficiency_mode(on: bool) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
    };
    let st = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    unsafe { SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, &st as *const _ as _, size_of_val(&st) as u32) };
}

/// Advances the charging pulse: a cosine from bright to dim and back every PULSE_MS,
/// quantised so icons are only redrawn when the step changes.
fn pulse_tick(app: &mut App) {
    let t = (unsafe { GetTickCount64() } % PULSE_MS) as f32 / PULSE_MS as f32;
    let p = 0.5 + 0.5 * (t * std::f32::consts::TAU).cos();
    let step = (p * PULSE_STEPS as f32).round() as u8;
    if step != app.pulse {
        app.pulse = step;
        update_tray(app);
    }
}

// --------------------------------------------------------------- flyout ---

/// Flyout size in physical px for the current view.
fn flyout_size(a: &App, dpi: u32) -> (i32, i32) {
    let s = dpi as f32 / 96.0;
    let h = match a.view {
        ui::View::Main => ui::main_height(a.readings.iter().filter(|r| !a.hidden.contains(&r.name)).count()),
        ui::View::Settings => ui::settings_height(a.readings.len(), a.expanded.is_some_and(|e| e < a.readings.len())),
        ui::View::Details(_) => ui::details_height(),
    };
    ((ui::FLYOUT_W * s).round() as i32, (h * s).round() as i32)
}

fn animations_enabled() -> bool {
    let mut on: i32 = 1;
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut i32 as _, 0) };
    on != 0
}

/// Accessible name: Narrator reads the window title when the flyout opens.
fn flyout_title(a: &App) -> Vec<u16> {
    let mut s = format!("{}. ", i18n::tr().battery);
    s += &a.readings.iter().filter(|r| !a.hidden.contains(&r.name)).map(|r| describe(r, a.history.last_level(&r.name))).collect::<Vec<_>>().join(". ");
    s.encode_utf16().chain([0]).collect()
}

fn open_flyout(anchor: RECT, keyboard: bool) {
    let Some((dark, title)) = with_app(|a| {
        a.view = ui::View::Main;
        (a.theme.taskbar_dark, flyout_title(a))
    }) else {
        return;
    };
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
        // Fixed border colour (COLORREF), like the shell's flyouts, instead of the
        // active/inactive window border.
        set(DWMWA_BORDER_COLOR as i32, if dark { 0x00353535 } else { 0x00D4D4D4 });
        let acrylic = set(DWMWA_SYSTEMBACKDROP_TYPE as i32, DWMSBT_TRANSIENTWINDOW as i32) == 0;
        let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        DwmExtendFrameIntoClientArea(hwnd, &m);

        let dpi = GetDpiForWindow(hwnd);
        let s = dpi as f32 / 96.0;
        let Some((w, h)) = with_app(|a| flyout_size(a, dpi)) else { return };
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
        set_efficiency_mode(false);
        with_app(|a| {
            a.flyout = hwnd;
            a.acrylic = acrylic;
            a.hover = None;
            a.pointer = None;
            a.pressed = None;
            a.scroll = 0.0;
            a.focus = keyboard.then_some(0);
            a.focus_visible = keyboard;
            a.anim = (offset != 0).then(|| (Instant::now(), y + offset, y));
        });
        // Show it cloaked and paint the first frame before the compositor shows anything:
        // otherwise DWM can flash an empty (white-bordered) frame on quick open/close.
        set_cloak(hwnd, true);
        SetWindowPos(hwnd, HWND_TOPMOST, x, y + offset, w, h, SWP_FRAMECHANGED);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        UpdateWindow(hwnd);
        DwmFlush();
        set_cloak(hwnd, false);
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

fn set_cloak(hwnd: HWND, on: bool) {
    let v = on as i32;
    unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CLOAK as _, &v as *const i32 as _, 4) };
}

/// Resize the open flyout (device list or view changed), keeping its bottom edge.
fn relayout_flyout(hwnd: HWND) {
    unsafe {
        if let Some(title) = with_app(|a| flyout_title(a)) {
            SetWindowTextW(hwnd, title.as_ptr());
        }
        let dpi = GetDpiForWindow(hwnd);
        let Some((w, h)) = with_app(|a| flyout_size(a, dpi)) else { return };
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
            let tr = i18n::tr();
            let status = if a.refreshing {
                tr.refreshing.to_string()
            } else if a.have_readings {
                format!("{}\n{}", tr.updated.replace("{}", &a.updated), tr.pin_hint)
            } else {
                tr.reading.to_string()
            };
            let mut c = ui::Canvas::new(w as usize, h as usize);
            let estimates: Vec<Option<String>> =
                a.readings.iter().map(|r| r.state.and_then(|_| history::estimate_text(&a.history, &r.name))).collect();
            let last_levels: Vec<Option<u8>> = a.readings.iter().map(|r| a.history.last_level(&r.name)).collect();
            let samples = match a.view {
                ui::View::Details(i) => a.readings.get(i).map_or(&[][..], |r| a.history.samples(&r.name)),
                _ => &[],
            };
            let now = history::now();
            let days = if matches!(a.view, ui::View::Details(_)) { calendar::week(now) } else { Vec::new() };
            let model = ui::FlyoutModel {
                view: a.view,
                readings: &a.readings,
                status: &status,
                pinned: &a.pinned,
                hidden: &a.hidden,
                alert_levels: &a.alert_levels,
                default_alert: DEFAULT_ALERT,
                full_alerts: &a.full_alerts,
                offline_icons: &a.offline_icons,
                expanded: a.expanded,
                startup: a.startup,
                tray_style: a.tray_style,
                tray_styles: &a.tray_styles,
                hover: a.hover,
                pressed: a.pressed,
                focus: if a.focus_visible { a.focus } else { None },
                pointer: a.pointer,
                scroll: a.scroll,
                estimates: &estimates,
                last_levels: &last_levels,
                history: samples,
                span: a.span,
                days: &days,
                now,
                update: &a.update,
            };
            let out = ui::render_flyout(&mut c, s, &t, a.acrylic, &model);
            a.targets = out.targets;
            a.chart = out.chart;
            if let Some(want) = a.refocus.take() {
                // The same control if it is still there (‹ › stepping through days), else
                // the switch's segment for what is shown now.
                let at = |w: ui::Action| a.targets.iter().position(|t| t.action == w);
                a.focus = at(want).or_else(|| at(ui::Action::Week(a.span == ui::Span::Week))).or(a.focus);
            }
            a.max_scroll = out.max_scroll;
            a.scroll = a.scroll.clamp(0.0, a.max_scroll);
            a.list_band = out.list_band;
            if a.focus.is_some_and(|f| f >= a.targets.len()) {
                a.focus = a.targets.len().checked_sub(1);
            }
            c.to_bgra_premul()
        });

        if let Some(pixels) = pixels {
            blit_bgra(hdc, w, h, &pixels);
        }
        EndPaint(hwnd, &ps);
    }
}

/// Copies premultiplied BGRA pixels to `hdc` at (0, 0).
pub fn blit_bgra(hdc: HDC, w: i32, h: i32, pixels: &[u8]) {
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB as _;
        let mut bits = null_mut();
        let dib = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if dib.is_null() {
            return;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
        let mem = CreateCompatibleDC(hdc);
        let old = SelectObject(mem, dib);
        BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteDC(mem);
        DeleteObject(dib);
    }
}

fn target_at(a: &App, lparam: LPARAM) -> Option<usize> {
    let (x, y) = point_of(lparam);
    // Last match = drawn last = on top (a row's details button over the row).
    a.targets.iter().rposition(|t| t.hit(x, y))
}

/// The client-area point in a mouse message.
fn point_of(lparam: LPARAM) -> (f32, f32) {
    ((lparam & 0xFFFF) as i16 as f32, ((lparam >> 16) & 0xFFFF) as i16 as f32)
}

/// Whether the history chart must be redrawn for the mouse moving from `from` to `to`:
/// it shows a reading where the mouse is while it is over `chart`.
fn chart_moved(chart: Option<[f32; 4]>, from: Option<(f32, f32)>, to: Option<(f32, f32)>) -> bool {
    let inside = |p: Option<(f32, f32)>| {
        matches!((chart, p), (Some([x, y, w, h]), Some((px, py))) if px >= x && px <= x + w && py >= y && py <= y + h)
    };
    from != to && (inside(from) || inside(to))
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

/// Runs a flyout action (click, or Enter/Space on the focused target).
fn perform(hwnd: HWND, action: ui::Action) {
    use ui::Action::*;
    let mut relayout = false;
    match action {
        Refresh => request_refresh(true),
        OpenSettings | Back | Details(_) | DeviceSettings(_) => {
            with_app(|a| {
                let from = a.view;
                a.view = match action {
                    OpenSettings | DeviceSettings(_) => ui::View::Settings,
                    Details(i) => {
                        a.span = ui::Span::Day(0);
                        ui::View::Details(i)
                    }
                    _ if from == ui::View::Settings => std::mem::replace(&mut a.back_to, ui::View::Main),
                    _ => ui::View::Main,
                };
                if !matches!(from, ui::View::Details(_)) || matches!(action, DeviceSettings(_)) {
                    a.scroll = 0.0; // coming back from details keeps the list where it was
                }
                if let DeviceSettings(i) = action {
                    // That device's card open and scrolled into view; Back returns here.
                    a.back_to = from;
                    a.expanded = Some(i);
                    a.scroll = ui::settings_scroll_to(i, a.readings.len(), 0.0);
                } else if action == OpenSettings {
                    a.back_to = ui::View::Main;
                }
                a.hover = None;
                a.pressed = None;
                // Keep keyboard users on a sensible control: the back button, or the
                // control that opened the page. Main view targets: per visible device its
                // card (details) and its pin button, then gear and refresh.
                let visible: Vec<usize> = (0..a.readings.len()).filter(|&k| !a.hidden.contains(&a.readings[k].name)).collect();
                a.focus = a.focus_visible.then(|| match (a.view, from) {
                    (ui::View::Main, ui::View::Details(i)) => {
                        visible.iter().position(|&k| k == i).map_or(0, |p| 2 * p)
                    }
                    (ui::View::Main, _) => 2 * visible.len(),
                    _ => 0,
                });
            });
            relayout = true;
        }
        Span(_) | Week(_) => {
            with_app(|a| {
                a.span = match action {
                    Span(span) => span,
                    Week(true) => ui::Span::Week,
                    _ => ui::Span::Day(0),
                };
                a.hover = None;
                a.pressed = None;
                if a.focus_visible {
                    a.refocus = Some(action);
                }
            });
        }
        Alerts(i) => choose_alert_level(hwnd, i),
        Remove(i) => confirm_remove(hwnd, i),
        TrayStyle(i) => choose_tray_style(hwnd, i),
        Expand(i) => {
            with_app(|a| {
                a.expanded = if a.expanded == Some(i) { None } else { Some(i) };
                if a.expanded.is_some() {
                    a.scroll = ui::settings_scroll_to(i, a.readings.len(), a.scroll);
                }
            });
            relayout = true;
        }
        FullCharge(i) => {
            with_app(|a| {
                let Some(name) = a.readings.get(i).map(|r| r.name.clone()) else { return };
                toggle_name(&mut a.full_alerts, &name);
                save_list("FullAlerts", &a.full_alerts);
                a.alerts.full_done.remove(&name);
            });
        }
        KeepOffline(i) => {
            with_app(|a| {
                let Some(r) = a.readings.get(i) else { return };
                let (name, keep) = (r.name.clone(), !keeps_offline_icon(Some(r.kind), &r.name, &a.offline_icons));
                a.offline_icons.retain(|(n, _)| *n != name);
                a.offline_icons.push((name, keep));
                save_offline_icons(&a.offline_icons);
                update_tray(a);
            });
        }
        Pin(i) | PinSwitch(i) | Show(i) => {
            with_app(|a| {
                let Some(name) = a.readings.get(i).map(|r| r.name.clone()) else { return };
                match action {
                    Pin(_) | PinSwitch(_) => {
                        toggle_name(&mut a.pinned, &name);
                        save_list("Pinned", &a.pinned);
                    }
                    _ => {
                        toggle_name(&mut a.hidden, &name);
                        save_list("Hidden", &a.hidden);
                    }
                }
                update_tray(a);
            });
        }
        Update => start_update(),
        Startup => {
            with_app(|a| {
                a.startup = !a.startup;
                set_startup(a.startup);
                a.startup = startup_enabled();
            });
        }
    }
    if relayout {
        relayout_flyout(hwnd);
    }
    unsafe {
        InvalidateRect(hwnd, null_mut(), 0);
        PostMessageW(hwnd, WM_APP_A11Y, 1, 0);
    }
}

// --------------------------------------------------------------- update ---

/// The Settings page's update button: check, or install what the check found.
fn start_update() {
    let Some((hwnd, status)) = with_app(|a| (a.hwnd, a.update.clone())) else { return };
    let next = match &status {
        updater::Status::Checking | updater::Status::Downloading => return,
        updater::Status::Available(_) => updater::Status::Downloading,
        _ => updater::Status::Checking,
    };
    with_app(|a| a.update = next);
    let hwnd = hwnd as usize;
    std::thread::spawn(move || {
        UPDATES.put(match status {
            updater::Status::Available(r) => match updater::install(&r) {
                Ok(()) => None,
                Err(()) => Some(updater::Status::InstallFailed),
            },
            _ => Some(updater::check()),
        });
        unsafe { PostMessageW(hwnd as HWND, WM_APP_UPDATE, 0, 0) };
    });
}

// -------------------------------------------------------- accessibility ---

const FLYOUT_A11Y: a11y::Provider = a11y::Provider {
    model: flyout_a11y_model,
    invoke: |hwnd, i| unsafe {
        PostMessageW(hwnd, WM_APP_A11Y_DO, i, 0);
    },
    select: |hwnd, i| {
        let ok = with_app(|a| {
            let ok = i < a.targets.len();
            if ok {
                a.focus = Some(i);
                a.focus_visible = true;
            }
            ok
        });
        if ok == Some(true) {
            scroll_focus_into_view(hwnd);
            unsafe {
                InvalidateRect(hwnd, null_mut(), 0);
                PostMessageW(hwnd, WM_APP_A11Y, 0, 0);
            }
        }
    },
};

/// What screen readers see in the flyout: every target, then static text. Requests can
/// arrive while the app state is borrowed (e.g. during a Shell_NotifyIcon call, which
/// dispatches incoming sent messages): then the last snapshot is used.
fn flyout_a11y_model(hwnd: HWND) -> Option<a11y::Model> {
    thread_local! {
        static LAST: RefCell<Option<a11y::Model>> = const { RefCell::new(None) };
    }
    match build_flyout_a11y_model(hwnd) {
        Some(m) => {
            LAST.with(|l| *l.borrow_mut() = Some(m.clone()));
            Some(m)
        }
        None => LAST.with(|l| l.borrow().clone()),
    }
}

fn build_flyout_a11y_model(_hwnd: HWND) -> Option<a11y::Model> {
    use a11y::*;
    use ui::Action::*;
    with_app(|a| {
        let tr = i18n::tr();
        let est = |r: &Reading| r.state.and_then(|_| history::estimate_text(&a.history, &r.name));
        let full = |r: &Reading| match est(r) {
            Some(e) => format!("{}, {}", describe(r, a.history.last_level(&r.name)), e),
            None => describe(r, a.history.last_level(&r.name)),
        };
        let days = if matches!(a.view, ui::View::Details(_)) { calendar::week(history::now()) } else { Vec::new() };
        let day_name = |n: u8| days.get(n as usize).map_or(String::new(), |d| d.long.clone());
        let mut items: Vec<Item> = a
            .targets
            .iter()
            .map(|t| {
                let rect = [t.rect[0] as i32, t.rect[1] as i32, t.rect[2] as i32, t.rect[3] as i32];
                let reading = |i: usize| a.readings.get(i);
                let name_of = |i: usize| reading(i).map_or(String::new(), |r| r.name.clone());
                let kind_of = |i: usize| reading(i).map(|r| r.kind);
                let mut it = Item { rect, state: STATE_FOCUSABLE, action: Some("Press"), role: ROLE_PUSHBUTTON, ..Default::default() };
                match t.action {
                    Pin(i) => {
                        // The pin button of a main view card or the details header.
                        it.name = format!("{}: {}", name_of(i), tr.pin_to_tray);
                        it.role = ROLE_CHECKBUTTON;
                        it.action = Some("Toggle");
                        if a.pinned.contains(&name_of(i)) {
                            it.state |= STATE_CHECKED;
                        }
                    }
                    PinSwitch(i) => {
                        it.name = format!("{}: {}", name_of(i), tr.pin_to_tray);
                        it.description = Some(tr.device_group.to_string()); // its group
                        it.role = ROLE_CHECKBUTTON;
                        it.action = Some("Toggle");
                        if a.pinned.contains(&name_of(i)) {
                            it.state |= STATE_CHECKED;
                        }
                    }
                    Details(i) => {
                        // A main view card: the device and its state; it opens details.
                        it.name = reading(i).map(full).unwrap_or_default();
                        if a.pinned.contains(&name_of(i)) {
                            it.name += &format!(", {}", tr.pinned);
                        }
                        it.description = Some(tr.details.to_string());
                    }
                    Refresh => it.name = tr.refresh.to_string(),
                    OpenSettings => it.name = tr.settings.to_string(),
                    DeviceSettings(i) => it.name = format!("{}: {}", name_of(i), tr.settings),
                    Back => it.name = tr.back.to_string(),
                    Week(week) => {
                        // The switch as two toggle buttons, the chosen one pressed.
                        it.name = format!("{}: {}", tr.history, if week { tr.range_week } else { tr.range_day });
                        it.role = ROLE_CHECKBUTTON;
                        if week == (a.span == ui::Span::Week) {
                            it.state |= STATE_PRESSED;
                        }
                    }
                    Span(sp) => {
                        // Days by name: the week's columns, and ‹ › from a day.
                        let n = if let ui::Span::Day(n) = sp { n } else { 0 };
                        it.name = match a.span {
                            ui::Span::Day(cur) if n > cur => format!("{}: {}", tr.previous_day, day_name(n)),
                            ui::Span::Day(_) => format!("{}: {}", tr.next_day, day_name(n)),
                            ui::Span::Week => day_name(n),
                        };
                        it.description = Some(tr.history.to_string());
                    }
                    Update => {
                        it.name = match &a.update {
                            updater::Status::Available(r) => format!("{} {}", tr.update, r.version),
                            updater::Status::Checking => tr.checking.to_string(),
                            updater::Status::Downloading => tr.downloading.to_string(),
                            _ => tr.check_updates.to_string(),
                        };
                        it.description = Some(match &a.update {
                            updater::Status::UpToDate => tr.up_to_date.to_string(),
                            updater::Status::Failed => tr.check_failed.to_string(),
                            updater::Status::InstallFailed => tr.update_failed.to_string(),
                            updater::Status::Available(r) => tr.update_available.replace("{}", &r.version),
                            _ => tr.version.replace("{}", updater::CURRENT),
                        });
                    }
                    Startup => {
                        it.name = tr.start_with_windows.to_string();
                        it.role = ROLE_CHECKBUTTON;
                        it.action = Some("Toggle");
                        if a.startup {
                            it.state |= STATE_CHECKED;
                        }
                    }
                    Expand(i) => {
                        let level = alert_level(a, &name_of(i));
                        let full = a.full_alerts.contains(&name_of(i));
                        it.name = format!("{}: {}", name_of(i), tr.device_options);
                        let open = a.expanded == Some(i);
                        it.action = Some(if open { "Collapse" } else { "Expand" });
                        it.state |= if open { STATE_EXPANDED } else { STATE_COLLAPSED };
                        let low = if level == 0 { tr.off.to_string() } else { format!("{level}%") };
                        let full = if full { tr.on } else { tr.off };
                        let keep = if keeps_offline_icon(kind_of(i), &name_of(i), &a.offline_icons) { tr.on } else { tr.off };
                        let style = tray_style_of(&name_of(i), a.tray_style, &a.tray_styles);
                        let style = tray_style_choices().iter().find(|(st, _)| *st == style).map_or("", |(_, l)| l);
                        let pin = if a.pinned.contains(&name_of(i)) { tr.on } else { tr.off };
                        it.description = Some(format!(
                            "{}: {low}. {}: {full}. {}: {pin}. {}: {style}. {}: {keep}.",
                            tr.low_battery, tr.when_full, tr.pin_to_tray, tr.tray_icon, tr.keep_offline
                        ));
                    }
                    KeepOffline(i) => {
                        it.name = format!("{}: {}", name_of(i), tr.keep_offline);
                        it.description = Some(tr.device_group.to_string()); // its group
                        it.role = ROLE_CHECKBUTTON;
                        it.action = Some("Toggle");
                        if keeps_offline_icon(kind_of(i), &name_of(i), &a.offline_icons) {
                            it.state |= STATE_CHECKED;
                        }
                    }
                    FullCharge(i) => {
                        it.name = format!("{}: {}", name_of(i), tr.when_full);
                        it.description = Some(tr.notifications.to_string()); // its group
                        it.role = ROLE_CHECKBUTTON;
                        it.action = Some("Toggle");
                        if a.full_alerts.contains(&name_of(i)) {
                            it.state |= STATE_CHECKED;
                        }
                    }
                    Alerts(i) => {
                        let level = alert_level(a, &name_of(i));
                        it.name = format!("{}: {}", name_of(i), tr.low_battery);
                        it.description = Some(tr.notifications.to_string()); // its group
                        it.role = ROLE_COMBOBOX;
                        it.state |= STATE_HASPOPUP;
                        it.action = Some("Open");
                        it.value = Some(if level == 0 { tr.off.to_string() } else { format!("{level}%") });
                    }
                    Remove(i) => {
                        it.name = format!("{}: {}", name_of(i), tr.remove_device);
                        it.state |= STATE_HASPOPUP;
                        it.description = Some(tr.remove_confirm.to_string());
                    }
                    TrayStyle(i) => {
                        let style = tray_style_of(&name_of(i), a.tray_style, &a.tray_styles);
                        it.name = format!("{}: {}", name_of(i), tr.tray_icon);
                        it.description = Some(tr.device_group.to_string()); // its group
                        it.role = ROLE_COMBOBOX;
                        it.state |= STATE_HASPOPUP;
                        it.action = Some("Open");
                        it.value = tray_style_choices().iter().find(|(st, _)| *st == style).map(|(_, l)| l.to_string());
                    }
                    Show(i) => {
                        it.name = format!("{}: {}", name_of(i), tr.show);
                        it.role = ROLE_CHECKBUTTON;
                        it.action = Some("Toggle");
                        if !a.hidden.contains(&name_of(i)) {
                            it.state |= STATE_CHECKED;
                        }
                    }
                }
                // Scrolled out of the list's visible band.
                if t.rect[1] + t.rect[3] <= t.clip[0] || t.rect[1] >= t.clip[1] {
                    it.state |= STATE_OFFSCREEN;
                }
                it
            })
            .collect();
        let text = |name: String| Item { name, role: ROLE_STATICTEXT, state: STATE_READONLY, ..Default::default() };
        match a.view {
            ui::View::Main if a.refreshing => items.push(text(tr.refreshing.to_string())),
            ui::View::Main if a.have_readings => items.push(text(tr.updated.replace("{}", &a.updated))),
            ui::View::Details(i) => {
                if let Some(r) = a.readings.get(i) {
                    items.push(text(full(r)));
                    let now = history::now();
                    let (since, until, what) = match a.span {
                        ui::Span::Day(n) if (n as usize) < days.len() => (days[n as usize].start, days[n as usize].end, day_name(n)),
                        ui::Span::Week if !days.is_empty() => (days[days.len() - 1].start, now, tr.range_week.to_string()),
                        _ => (now.saturating_sub(24 * 3600), now, tr.today.to_string()),
                    };
                    let day: Vec<_> = a.history.samples(&r.name).iter().filter(|s| (since..until).contains(&s.t)).collect();
                    let graph = match (day.first(), day.last()) {
                        (Some(f), Some(l)) if day.len() > 1 => {
                            let lo = day.iter().map(|s| s.level).min().unwrap_or(0);
                            let hi = day.iter().map(|s| s.level).max().unwrap_or(0);
                            format!("{}, {what}: {}% → {}% ({lo}–{hi}%)", tr.history, f.level, l.level)
                        }
                        _ => format!("{}, {what}: {}", tr.history, tr.no_history),
                    };
                    items.push(Item { name: graph, role: ROLE_GRAPHIC, state: STATE_READONLY, ..Default::default() });
                }
            }
            _ => {}
        }
        a11y::Model { role: ROLE_PANE, items, focus: a.focus.filter(|&f| f < a.targets.len()) }
    })
}

/// Sends the WinEvents for WM_APP_A11Y (outside any App borrow).
fn flyout_a11y_events(hwnd: HWND, changed: bool) {
    unsafe { UpdateWindow(hwnd) }; // lay out the current view first
    let focus = with_app(|a| a.focus.filter(|&f| f < a.targets.len())).flatten();
    if changed {
        a11y::notify(hwnd, a11y::EVENT_REORDER, None);
    }
    if let Some(f) = focus {
        a11y::notify(hwnd, a11y::EVENT_FOCUS, Some(f));
        if changed {
            a11y::notify(hwnd, a11y::EVENT_STATECHANGE, Some(f));
            a11y::notify(hwnd, a11y::EVENT_NAMECHANGE, Some(f));
        }
    }
}

/// Scrolls the device list so the keyboard-focused target is fully visible.
fn scroll_focus_into_view(hwnd: HWND) {
    let s = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    with_app(|a| {
        let Some(t) = a.focus.and_then(|f| a.targets.get(f)) else { return };
        if t.clip[0] == f32::MIN {
            return; // not in the list
        }
        let (top, bottom) = (t.rect[1], t.rect[1] + t.rect[3]);
        let [band_top, band_bottom] = a.list_band;
        if top < band_top {
            a.scroll -= (band_top - top) / s;
        } else if bottom > band_bottom {
            a.scroll += (bottom - band_bottom) / s;
        }
        a.scroll = a.scroll.clamp(0.0, a.max_scroll);
    });
}

/// Mouse wheel: scroll the device list by 48 logical px per notch.
fn wheel(hwnd: HWND, delta: i16) {
    let changed = with_app(|a| {
        let old = a.scroll;
        a.scroll = (a.scroll - delta as f32 / 120.0 * 48.0).clamp(0.0, a.max_scroll);
        if a.scroll != old {
            a.hover = None; // targets moved; the next mouse move recomputes hover
            a.pressed = None;
            true
        } else {
            false
        }
    });
    if changed == Some(true) {
        unsafe { InvalidateRect(hwnd, null_mut(), 0) };
    }
}

/// Keyboard handling for the flyout. Returns true if the key was used.
fn flyout_key(hwnd: HWND, vk: u16) -> bool {
    let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
    let alt = unsafe { GetKeyState(VK_MENU as i32) } < 0;
    enum Do {
        Nothing,
        Redraw,
        Run(ui::Action),
        Close,
    }
    let what = with_app(|a| {
        let count = a.targets.len().max(1);
        let cur = a.focus;
        let next = |d: isize| Some(cur.map_or(if d > 0 { 0 } else { count - 1 }, |c| (c as isize + d).rem_euclid(count as isize) as usize));
        let settings = a.view != ui::View::Main;
        // From the week chart, Esc and Backspace go back to today first.
        if a.span == ui::Span::Week && matches!(a.view, ui::View::Details(_)) && (vk == VK_ESCAPE || vk == VK_BACK) {
            return Do::Run(ui::Action::Week(false));
        }
        match vk {
            VK_ESCAPE | VK_BACK if settings => return Do::Run(ui::Action::Back),
            VK_LEFT if alt && settings => return Do::Run(ui::Action::Back),
            VK_ESCAPE => return Do::Close,
            _ => {}
        }
        a.focus_visible = true;
        match vk {
            VK_TAB if shift => a.focus = next(-1),
            VK_TAB | VK_DOWN | VK_RIGHT => a.focus = next(1),
            VK_UP | VK_LEFT => a.focus = next(-1),
            VK_HOME => a.focus = Some(0),
            VK_END => a.focus = Some(count - 1),
            VK_RETURN | VK_SPACE => {
                return match cur.and_then(|c| a.targets.get(c)) {
                    Some(t) => Do::Run(t.action),
                    None => Do::Redraw,
                };
            }
            _ => return Do::Nothing,
        }
        Do::Redraw
    })
    .unwrap_or(Do::Nothing);
    match what {
        Do::Nothing => false,
        Do::Redraw => {
            scroll_focus_into_view(hwnd);
            unsafe {
                InvalidateRect(hwnd, null_mut(), 0);
                PostMessageW(hwnd, WM_APP_A11Y, 0, 0);
            }
            true
        }
        Do::Run(action) => {
            perform(hwnd, action);
            true
        }
        Do::Close => {
            unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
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
                let hand = with_app(|a| a.hover.is_some()).unwrap_or(false);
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
            // Always draw the frame as active: otherwise, on losing focus, DWM switches the
            // border and acrylic to their inactive look for a frame or two before we close.
            WM_NCACTIVATE => return DefWindowProcW(hwnd, msg, 1, lparam),
            WM_ACTIVATE => {
                if (wparam & 0xFFFF) as u32 == WA_INACTIVE {
                    set_cloak(hwnd, true); // vanish now; destroy on the next message
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            }
            WM_CLOSE => {
                // Hide from the compositor first, so no frame flashes while it is torn down.
                set_cloak(hwnd, true);
                DestroyWindow(hwnd);
                return 0;
            }
            WM_GETDLGCODE => return DLGC_WANTALLKEYS as LRESULT,
            WM_GETOBJECT => {
                if let Some(r) = a11y::get_object(hwnd, wparam, lparam, FLYOUT_A11Y) {
                    return r;
                }
            }
            WM_APP_A11Y => {
                flyout_a11y_events(hwnd, wparam == 1);
                return 0;
            }
            WM_APP_A11Y_DO => {
                let action = with_app(|a| {
                    a.focus = Some(wparam);
                    a.targets.get(wparam).map(|t| t.action)
                })
                .flatten();
                if let Some(action) = action {
                    perform(hwnd, action);
                }
                return 0;
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if flyout_key(hwnd, wparam as u16) {
                    return 0;
                }
            }
            WM_MOUSEMOVE => {
                let changed = with_app(|a| {
                    let h = target_at(a, lparam);
                    let p = Some(point_of(lparam));
                    let changed = a.hover != h || chart_moved(a.chart, a.pointer, p);
                    a.pointer = p;
                    a.hover = h;
                    if a.pressed.is_some() && a.pressed != h {
                        a.pressed = None;
                    }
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
            WM_MOUSEWHEEL => {
                wheel(hwnd, ((wparam >> 16) & 0xFFFF) as u16 as i16);
                return 0;
            }
            WM_MOUSELEAVE => {
                with_app(|a| {
                    a.hover = None;
                    a.pointer = None;
                    a.pressed = None;
                });
                InvalidateRect(hwnd, null_mut(), 0);
            }
            WM_LBUTTONDOWN => {
                with_app(|a| {
                    a.pressed = target_at(a, lparam);
                    a.focus_visible = false; // focus rings only for keyboard use
                });
                InvalidateRect(hwnd, null_mut(), 0);
            }
            WM_LBUTTONUP => {
                let action = with_app(|a| {
                    let p = a.pressed.take();
                    let t = target_at(a, lparam);
                    if p.is_some() && p == t {
                        a.focus = t;
                        t.and_then(|i| a.targets.get(i)).map(|t| t.action)
                    } else {
                        None
                    }
                })
                .flatten();
                if let Some(action) = action {
                    perform(hwnd, action);
                }
                InvalidateRect(hwnd, null_mut(), 0);
            }
            WM_DPICHANGED => {
                let r = &*(lparam as *const RECT);
                let dpi = ((wparam >> 16) & 0xFFFF) as u32;
                if let Some((w, h)) = with_app(|a| flyout_size(a, dpi)) {
                    SetWindowPos(hwnd, null_mut(), r.left, r.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                return 0;
            }
            WM_DESTROY => {
                KillTimer(hwnd, ANIM_TIMER);
                set_efficiency_mode(true);
                with_app(|a| {
                    a.flyout = null_mut();
                    a.anim = None;
                    a.targets = Vec::new();
                    a.closed_at = Instant::now();
                });
                trim_memory();
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// Windows notification when a device drops to its alert level (20 % by default) and again
/// at half that level, once each per discharge. Level 0 turns alerts off for a device.
fn check_alerts(a: &mut App) {
    let levels = a.alert_levels.clone();
    let level_of = |name: &str| levels.iter().find(|(n, _)| n == name).map_or(DEFAULT_ALERT, |&(_, l)| l);
    let out = a.alerts.check(&a.readings, level_of, &a.full_alerts, Instant::now());
    for name in &out.clear {
        toast::remove(name); // charging (or alerts off): the alert is over
    }
    let fire = out.fire;
    let Some(icon) = a.trays.first() else { return };
    let size = unsafe { GetSystemMetrics(SM_CXICON) }.max(32);
    let t = tray_theme(&a.theme);
    // The toast's icon sits on the notification's own background (apps theme).
    let toast_theme = tray_theme(&SysTheme { taskbar_dark: a.theme.apps_dark, taskbar_accent: false, ..a.theme });
    for (r, st, kind) in fire {
        let tr = i18n::tr();
        let body = match kind {
            alerts::Alert::Low => tr.alert_low,
            alerts::Alert::Critical => tr.alert_critical,
            alerts::Alert::Full => tr.alert_full,
        };
        let title = format!("{}: {}%", r.name, st.level);
        let style = tray_style_of(&r.name, a.tray_style, &a.tray_styles);
        let big = ui::tray_icon(64, Some(r.kind), Some(&r.name), Some(st), style, 1.0, &toast_theme);
        if !toast::show(a.hwnd, &r.name, &title, body, (&big, 64), kind != alerts::Alert::Full) {
            let px = ui::tray_icon(size as usize, Some(r.kind), Some(&r.name), Some(st), style, 1.0, &t);
            icon.icon.balloon(&title, body, Some((&px, size)));
        }
    }
}

// --------------------------------------------------- app message window ---

/// Returns pages the app no longer needs (flyout bitmaps, startup work) to Windows.
fn trim_memory() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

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
            toast::WM_APP_TOAST => {
                let Some((wparam, name)) = toast::ACTIVATED.take() else { return 0 };
                match wparam {
                    toast::SNOOZE => {
                        with_app(|a| a.alerts.snooze(&name, Instant::now()));
                    }
                    _ => {
                        // Open the flyout (toggle_flyout would close an open one).
                        let uid = with_app(|a| a.trays.first().filter(|_| a.flyout.is_null()).map(|t| t.icon.uid)).flatten();
                        if let Some(uid) = uid {
                            SetForegroundWindow(hwnd); // allowed: the user just clicked our toast
                            toggle_flyout(uid, false);
                        }
                    }
                }
                return 0;
            }
            WM_APP_UPDATE => {
                let Some(status) = UPDATES.take() else { return 0 };
                let Some(status) = status else {
                    PostQuitMessage(0); // the setup or the new exe takes over
                    return 0;
                };
                let flyout = with_app(|a| {
                    a.update = status;
                    a.flyout
                });
                if let Some(f) = flyout.filter(|f| !f.is_null()) {
                    InvalidateRect(f, null_mut(), 0);
                    PostMessageW(f, WM_APP_A11Y, 1, 0);
                }
                return 0;
            }
            WM_APP_READINGS => {
                #[cfg_attr(not(feature = "dev"), allow(unused_mut))]
                let Some(mut readings) = READINGS.take() else { return 0 };
                #[cfg(feature = "dev")]
                dev::fake_low_battery(&mut readings);
                let first = with_app(|a| !a.have_readings).unwrap_or(false);
                let flyout = with_app(|a| {
                    if keep_known(&mut readings, &mut a.seen) {
                        save_list("SeenDevices", &a.seen);
                    }
                    a.readings = readings;
                    a.have_readings = true;
                    a.refreshing = false;
                    a.updated = now_hhmm();
                    a.theme = read_theme(); // fallback in case a theme message was missed
                    a.history.record(&a.readings);
                    update_tray(a);
                    check_alerts(a);
                    a.flyout
                });
                if let Some(f) = flyout {
                    if !f.is_null() {
                        relayout_flyout(f);
                    }
                }
                if first {
                    trim_memory();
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
                        let tr = i18n::tr();
                        let items = vec![
                            menu::Item::new(CMD_REFRESH, tr.refresh, Some('\u{E72C}')),
                            menu::Item::new(CMD_SETTINGS, tr.settings, Some('\u{E713}')),
                            menu::Item::separator(),
                            menu::Item::new(CMD_QUIT, tr.quit, Some('\u{E8BB}')),
                        ];
                        let Some((dark, theme)) = with_app(|a| flyout_theme(&a.theme)) else { return 0 };
                        match menu::show(hwnd, menu::Place::Point { x, y, above: true }, items, None, dark, theme, false) {
                            CMD_REFRESH => request_refresh(true),
                            CMD_SETTINGS => {
                                toggle_flyout(uid, false);
                                if let Some(f) = with_app(|a| a.flyout).filter(|f| !f.is_null()) {
                                    perform(f, ui::Action::OpenSettings);
                                }
                            }
                            CMD_QUIT => PostQuitMessage(0),
                            _ => {}
                        }
                    }
                    _ => {}
                }
                return 0;
            }
            WM_WTSSESSION_CHANGE => {
                match wparam as u32 {
                    WTS_SESSION_LOCK => LOCKED.store(true, Ordering::Relaxed),
                    WTS_SESSION_UNLOCK => LOCKED.store(false, Ordering::Relaxed),
                    _ => return 0,
                }
                power_state_changed();
                return 0;
            }
            WM_POWERBROADCAST if wparam as u32 == PBT_POWERSETTINGCHANGE => {
                power_setting_changed(lparam);
                return 1;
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
            WM_TIMER if wparam == PULSE_TIMER => {
                with_app(pulse_tick);
                return 0;
            }
            WM_TIMER if wparam == DEVCHANGE_TIMER => {
                KillTimer(hwnd, DEVCHANGE_TIMER);
                request_refresh(false);
                return 0;
            }
            WM_SETTINGCHANGE | WM_DPICHANGED | WM_DISPLAYCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
                SetTimer(hwnd, THEME_TIMER, 300, None); // re-check theme/size soon
            }
            WM_TIMER if wparam == THEME_TIMER => {
                KillTimer(hwnd, THEME_TIMER); // one-shot: theme changes arrive as messages
                let th = read_theme();
                let flyout = with_app(|a| {
                    let changed = th != a.theme;
                    a.theme = th;
                    update_tray(a); // also picks up tray icon size changes
                    (changed && !a.flyout.is_null()).then_some(a.flyout)
                })
                .flatten();
                if let Some(f) = flyout {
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
    a11y::init_thread();
    toast::register();
    let args: Vec<String> = std::env::args().collect();
    #[cfg(feature = "dev")]
    if dev::run_tool(&args) {
        return;
    }
    // Keep the autostart entry pointing at this exe if it was moved.
    if startup_enabled() {
        set_startup(true);
    }

    let updated = args.iter().any(|a| a == "--updated");
    unsafe {
        // After a portable update the old copy may still be exiting: give it a few seconds.
        let mut tries = if updated { 40 } else { 1 };
        loop {
            let m = CreateMutexW(null_mut(), 0, w!("BatteryTrayMutex"));
            if GetLastError() != ERROR_ALREADY_EXISTS {
                break;
            }
            CloseHandle(m);
            tries -= 1;
            if tries == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        updater::cleanup();
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
    }

    let hwnd = unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hIcon = LoadIconW(hinst, 1 as _); // app icon resource (build.rs)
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
        register_device_notifications(hwnd);
        register_power_notifications(hwnd);
        set_efficiency_mode(true);
        hwnd
    };
    let _ = ui::fonts(); // load fonts up front

    // Worker thread polls devices.
    let (refresh_tx, refresh_rx) = mpsc::channel::<()>();
    // Bluetooth LE devices are asked over the air at most once a minute, or right after a
    // device event / manual refresh; regular polls reuse that value.
    std::thread::spawn(move || {
        let mut providers = devices::providers();
        let mut live = true;
        let mut last_live = Instant::now();
        loop {
            if live {
                last_live = Instant::now();
            }
            READINGS.put(devices::poll_all(&mut providers, live));
            post(WM_APP_READINGS, 0, 0);
            // Locked or display off: sleep until a refresh (sent when it's back).
            // Energy saver: poll less often.
            let saver = SAVER.load(Ordering::Relaxed);
            let (poll, live_every) = if saver { (POLL * SAVER_SLOWDOWN, LIVE_BT_EVERY * SAVER_LIVE_SLOWDOWN) } else { (POLL, LIVE_BT_EVERY) };
            live = if paused() {
                match refresh_rx.recv() {
                    Ok(()) => true,
                    Err(_) => return,
                }
            } else {
                match refresh_rx.recv_timeout(poll) {
                    Ok(()) => true,
                    Err(RecvTimeoutError::Timeout) => last_live.elapsed() >= live_every,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            };
            while refresh_rx.try_recv().is_ok() {}
        }
    });

    let history = history::History::load();
    let pinned = load_list("Pinned");
    let seen = load_seen(&history, &pinned);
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
            pinned,
            hidden: load_list("Hidden"),
            alert_levels: load_alert_levels(),
            startup: startup_enabled(),
            tray_style: load_tray_style(),
            tray_styles: parse_tray_styles(&load_list("TrayStyles")),
            pulse: PULSE_STEPS,
            pulsing: false,
            alerts: Default::default(),
            full_alerts: load_list("FullAlerts"),
            offline_icons: load_offline_icons(),
            seen,
            expanded: None,
            theme: read_theme(),
            flyout: null_mut(),
            acrylic: false,
            history,
            update: updater::Status::Idle,
            view: ui::View::Main,
            back_to: ui::View::Main,
            targets: Vec::new(),
            hover: None,
            pressed: None,
            focus: None,
            focus_visible: false,
            pointer: None,
            chart: None,
            scroll: 0.0,
            max_scroll: 0.0,
            list_band: [0.0; 2],
            span: ui::Span::Day(0),
            refocus: None,
            closed_at: Instant::now() - Duration::from_secs(10),
            anim: None,
        })
    });
    with_app(update_tray);

    #[cfg(feature = "dev")]
    dev::after_start(hwnd, &args);

    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    APP.with(|a| a.borrow_mut().take()); // removes the tray icons
}
