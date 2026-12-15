//! UI strings, loaded from language files (`lang/<code>.lang`).
//!
//! The files in the repository's `lang` folder are built into the exe. A `lang` folder
//! next to the exe can add languages or override built-in ones without rebuilding.
//! Format: `key = value` lines, `#` comments; missing keys fall back to English.
//! The language follows the Windows display language (e.g. `cs-CZ` → `cs-CZ.lang`, then
//! `cs.lang`); `BATTERY_TRAY_LANG` overrides it.

use std::collections::HashMap;
#[cfg(not(test))]
use std::sync::OnceLock;

/// Built-in languages: (code, file contents).
const BUILTIN: &[(&str, &str)] = &[
    ("en", include_str!("../lang/en.lang")),
    ("cs", include_str!("../lang/cs.lang")),
    ("de", include_str!("../lang/de.lang")),
    ("es", include_str!("../lang/es.lang")),
    ("fr", include_str!("../lang/fr.lang")),
    ("zh", include_str!("../lang/zh.lang")),
];

macro_rules! strings {
    ($($key:ident),* $(,)?) => {
        /// Every UI string; each field is a key in the language files.
        pub struct Strings {
            $(pub $key: &'static str,)*
        }

        impl Strings {
            /// Tests: every key the app uses.
            #[cfg(test)]
            pub const KEYS: &'static [&'static str] = &[$(stringify!($key)),*];

            fn from(lang: &HashMap<String, &'static str>, en: &HashMap<String, &'static str>) -> Self {
                Strings {
                    $($key: lang
                        .get(stringify!($key))
                        .or_else(|| en.get(stringify!($key)))
                        .copied()
                        .unwrap_or(stringify!($key)),)*
                }
            }
        }
    };
}

strings! {
    battery, reading, charging, low, on_battery, not_connected, refreshing, updated, pin_hint,
    tip_reading, no_devices, refresh, quit, settings, tray_icon, style_number, style_ring, start_with_windows, devices, device_options, notifications, device_group, low_battery, when_full, pin_to_tray, keep_offline, remove_device, remove_confirm, show,
    alert_low, alert_critical, off, on, history, no_history, time_left, time_full, unit_d, unit_h,
    unit_min, hours_ago, now, details, back, pinned, range_24h, range_week, today, previous_day,
    next_day, day_label,
    version, check_updates, checking, up_to_date, update_available, update, downloading,
    check_failed, update_failed, remind_later, alert_full,
}

fn parse(text: &'static str) -> HashMap<String, &'static str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim()))
        .collect()
}

/// A language file from the `lang` folder next to the exe, if there is one.
#[cfg_attr(test, allow(dead_code))]
fn external(code: &str) -> Option<&'static str> {
    let dir = std::env::current_exe().ok()?.parent()?.join("lang");
    let text = std::fs::read_to_string(dir.join(format!("{code}.lang"))).ok()?;
    Some(Box::leak(text.into_boxed_str()))
}

fn builtin(code: &str) -> Option<&'static str> {
    BUILTIN.iter().find(|(c, _)| c.eq_ignore_ascii_case(code)).map(|&(_, t)| t)
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserDefaultLocaleName(name: *mut u16, len: i32) -> i32;
    fn GetUserPreferredUILanguages(flags: u32, num: *mut u32, buf: *mut u16, len: *mut u32) -> i32;
}

/// The Windows display language as a BCP 47 tag, e.g. "cs-CZ".
#[cfg_attr(test, allow(dead_code))]
fn windows_language() -> String {
    const MUI_LANGUAGE_NAME: u32 = 0x8;
    let mut num = 0u32;
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    let ok = unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut num, buf.as_mut_ptr(), &mut len) } != 0;
    let first = if ok { buf.iter().position(|&c| c == 0).unwrap_or(0) } else { 0 };
    if first > 0 {
        return String::from_utf16_lossy(&buf[..first]);
    }
    let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
}

// Tests: the language of this thread (each test runs on its own thread); English unless
// `set_test_language` chose another.
#[cfg(test)]
thread_local! {
    static TEST_LANG: std::cell::Cell<Option<&'static Strings>> = const { std::cell::Cell::new(None) };
}

/// Tests: use built-in language `code` for `tr()` on this thread.
#[cfg(test)]
pub fn set_test_language(code: &str) {
    let en = parse(BUILTIN[0].1);
    let s: &'static Strings = Box::leak(Box::new(Strings::from(&parse(builtin(code).expect("built-in language")), &en)));
    TEST_LANG.with(|l| l.set(Some(s)));
}

/// Tests: the built-in language files, (code, contents).
#[cfg(test)]
pub fn builtin_files() -> &'static [(&'static str, &'static str)] {
    BUILTIN
}

/// Tests: a language file's keys and values.
#[cfg(test)]
pub fn parse_file(text: &'static str) -> HashMap<String, &'static str> {
    parse(text)
}

/// Strings for the current language.
#[cfg(test)]
pub fn tr() -> &'static Strings {
    if TEST_LANG.with(|l| l.get()).is_none() {
        set_test_language("en");
    }
    TEST_LANG.with(|l| l.get()).expect("set above")
}

/// The app's language as a locale name ("cs-CZ"), for dates in the same language.
#[cfg(not(test))]
pub fn locale() -> &'static str {
    static TAG: OnceLock<String> = OnceLock::new();
    TAG.get_or_init(|| std::env::var("BATTERY_TRAY_LANG").ok().filter(|t| !t.is_empty()).unwrap_or_else(windows_language))
}

/// Tests: dates in English, whatever the machine's settings.
#[cfg(test)]
pub fn locale() -> &'static str {
    "en-US"
}

/// Strings for the current language.
#[cfg(not(test))]
pub fn tr() -> &'static Strings {
    static S: OnceLock<Strings> = OnceLock::new();
    S.get_or_init(|| {
        let tag = locale();
        let primary = tag.split(['-', '_']).next().unwrap_or("en").to_string();
        let load = |code: &str| external(code).or_else(|| builtin(code));
        let text = load(tag).or_else(|| load(&primary)).unwrap_or(BUILTIN[0].1);
        let en = parse(external("en").unwrap_or(BUILTIN[0].1));
        Strings::from(&parse(text), &en)
    })
}
