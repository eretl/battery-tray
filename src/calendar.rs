//! Local calendar days for the history chart: where each day starts and ends (a day is
//! 23 or 25 hours long when daylight saving time changes), and its names, from Windows
//! in the app's language ("Mon", "Mon, December 14").

use crate::ui::{Day, WEEK_DAYS};

/// A moment in local time: its date and the seconds since that date's 0:00 on the clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub date: (u16, u8, u8),
    pub secs: u64,
}

/// Unix time of the start of the local day holding `t`, given how a moment reads on the
/// local clock. Usually `t` minus the clock's seconds since midnight; when the clock
/// jumped earlier that day the result is off by the jump and is corrected. A midnight
/// the clock skips (a change at 0:00) gives the first moment of the day.
pub fn day_start(t: u64, local: impl Fn(u64) -> Local) -> u64 {
    let here = local(t);
    let mut c = t.saturating_sub(here.secs);
    for _ in 0..4 {
        let l = local(c);
        if l.date == here.date {
            if l.secs == 0 {
                break;
            }
            c = c.saturating_sub(l.secs); // the clock went back: an hour too late
        } else {
            c += 86_400 - l.secs.min(86_400); // the clock went forward: into the day before
            if local(c).date == here.date {
                break;
            }
        }
    }
    c
}

/// (start, end) of `n` local days, today first.
pub fn day_bounds(now: u64, n: usize, local: impl Fn(u64) -> Local) -> Vec<(u64, u64)> {
    let today = day_start(now, &local);
    // 26 h on is in the next day whether today has 23, 24 or 25 hours.
    let mut end = day_start(today + 26 * 3600, &local);
    let mut start = today;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push((start, end));
        end = start;
        start = day_start(start.saturating_sub(1), &local);
    }
    out
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct SystemTime {
    year: u16,
    month: u16,
    weekday: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn FileTimeToSystemTime(ft: *const u64, st: *mut SystemTime) -> i32;
    fn SystemTimeToTzSpecificLocalTime(tz: *const std::ffi::c_void, utc: *const SystemTime, local: *mut SystemTime) -> i32;
    fn GetDateFormatEx(locale: *const u16, flags: u32, date: *const SystemTime, format: *const u16, out: *mut u16, len: i32, cal: *const u16) -> i32;
    fn GetLocaleInfoEx(locale: *const u16, kind: u32, out: *mut u16, len: i32) -> i32;
}

/// Unix time on the local clock (the time zone's rules for that date, so past days
/// across a daylight saving change are right).
fn system_local(t: u64) -> Option<SystemTime> {
    let ft = (t + 11_644_473_600) * 10_000_000;
    let (mut utc, mut local) = (SystemTime::default(), SystemTime::default());
    let ok = unsafe { FileTimeToSystemTime(&ft, &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0 };
    ok.then_some(local)
}

pub fn windows_local(t: u64) -> Local {
    match system_local(t) {
        Some(l) => Local { date: (l.year, l.month as u8, l.day as u8), secs: l.hour as u64 * 3600 + l.minute as u64 * 60 + l.second as u64 },
        // No clock conversion: UTC days.
        None => Local { date: (0, 0, (t / 86_400 % 256) as u8), secs: t % 86_400 },
    }
}

/// A date in the app's language, from a Windows date picture ("ddd", "d. MMMM"); in the
/// user's own format if Windows doesn't know the language.
fn date_text(st: &SystemTime, format: &str) -> String {
    let format: Vec<u16> = format.encode_utf16().chain([0]).collect();
    let locale: Vec<u16> = crate::i18n::locale().encode_utf16().chain([0]).collect();
    let mut buf = [0u16; 128];
    for loc in [locale.as_ptr(), std::ptr::null()] {
        let n = unsafe { GetDateFormatEx(loc, 0, st, format.as_ptr(), buf.as_mut_ptr(), buf.len() as i32, std::ptr::null()) };
        if n > 1 {
            return String::from_utf16_lossy(&buf[..n as usize - 1]);
        }
    }
    String::new()
}

/// The language's picture for a day of a month: "MMMM d" (English), "d. MMMM" (Czech).
fn month_day_format() -> String {
    const LOCALE_SMONTHDAY: u32 = 0x78;
    let locale: Vec<u16> = crate::i18n::locale().encode_utf16().chain([0]).collect();
    let mut buf = [0u16; 80];
    for loc in [locale.as_ptr(), std::ptr::null()] {
        let n = unsafe { GetLocaleInfoEx(loc, LOCALE_SMONTHDAY, buf.as_mut_ptr(), buf.len() as i32) };
        if n > 1 {
            return String::from_utf16_lossy(&buf[..n as usize - 1]);
        }
    }
    "d MMMM".into()
}

/// The week chart's days, today first, with their names.
pub fn week(now: u64) -> Vec<Day> {
    let tr = crate::i18n::tr();
    let month_day = month_day_format();
    day_bounds(now, WEEK_DAYS, windows_local)
        .into_iter()
        .enumerate()
        .map(|(n, (start, end))| {
            // Noon: inside the day whatever its length.
            let st = system_local(start + 12 * 3600).unwrap_or_default();
            let short = date_text(&st, "ddd");
            let long = if n == 0 {
                tr.today.to_string()
            } else {
                tr.day_label.replace("{weekday}", &short).replace("{date}", &date_text(&st, &month_day))
            };
            Day { start, end, short, long }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3600;
    const D: u64 = 86_400;

    /// A made-up zone: UTC+1, UTC+2 from `fwd` on (the clock jumps an hour ahead), back to
    /// UTC+1 from `back` on. Dates count days from the Unix epoch.
    fn zone(fwd: u64, back: u64) -> impl Fn(u64) -> Local {
        move |t| {
            let off = if (fwd..back).contains(&t) { 2 * H } else { H };
            let (l, day) = (t + off, (t + off) / D);
            Local { date: ((day >> 16) as u16, (day >> 8) as u8, day as u8), secs: l % D }
        }
    }

    #[test]
    fn days_start_at_local_midnight() {
        let z = zone(u64::MAX, u64::MAX);
        let day = 20_000 * D - H; // local midnight of day 20,000 in UTC+1
        for t in [day, day + 1, day + 12 * H, day + D - 1] {
            assert_eq!(day_start(t, &z), day, "{t}");
        }
        assert_eq!(day_start(day + D, &z), day + D);
    }

    #[test]
    fn daylight_saving_days_are_23_and_25_hours() {
        let day = 20_000 * D - H;
        // Spring: at 1:00 local the clock goes to 2:00.
        let spring = zone(day + H, u64::MAX);
        for t in [day, day + H - 1, day + H, day + 20 * H] {
            assert_eq!(day_start(t, &spring), day, "spring {t}");
        }
        let b = day_bounds(day + 20 * H, 3, &spring);
        assert_eq!(b[0], (day, day + 23 * H), "the short day");
        assert_eq!(b[1], (day - D, day));
        // Autumn: at 2:00 local (summer time) the clock goes back to 1:00.
        let autumn = zone(0, day + H); // summer time until day + 1 h UTC
        let start = day - H; // local midnight in summer time
        for t in [start, start + 3 * H, start + 20 * H] {
            assert_eq!(day_start(t, &autumn), start, "autumn {t}");
        }
        assert_eq!(day_bounds(start + 20 * H, 1, &autumn)[0], (start, start + 25 * H), "the long day");
    }

    #[test]
    fn a_skipped_midnight_starts_the_day_at_one() {
        // The clock jumps from 0:00 to 1:00: the day's first moment is 1:00.
        let day = 20_000 * D - H;
        let z = zone(day, u64::MAX);
        assert_eq!(day_start(day + 10 * H, &z), day);
        assert_eq!(z(day).secs, H, "1:00 on the clock");
    }

    #[test]
    fn a_week_of_bounds_is_contiguous() {
        let z = zone(u64::MAX, u64::MAX);
        let now = 20_000 * D + 5 * H;
        let b = day_bounds(now, 7, &z);
        assert_eq!(b.len(), 7);
        assert!(b[0].0 <= now && now < b[0].1, "today holds now");
        for w in b.windows(2) {
            assert_eq!(w[1].1, w[0].0, "each day ends where the next starts");
            assert_eq!(w[0].1 - w[0].0, D);
        }
    }

    /// The real clock: seven named days, today first, each 23–25 hours.
    #[test]
    fn this_machines_week() {
        let now = crate::history::now();
        let w = week(now);
        assert_eq!(w.len(), WEEK_DAYS);
        assert!(w[0].start <= now && now < w[0].end);
        assert_eq!(w[0].long, crate::i18n::tr().today);
        for (k, d) in w.iter().enumerate() {
            assert!((23 * H..=25 * H).contains(&(d.end - d.start)), "day {k} is {} h", (d.end - d.start) / H);
            assert!(!d.short.is_empty() && !d.long.is_empty(), "day {k} has names");
            assert_eq!(windows_local(d.start).secs, 0, "day {k} starts at 0:00");
        }
        assert!(w[1].long.contains(&w[1].short), "{:?} names its weekday", w[1].long);
        assert!(w[1].long.chars().any(|c| c.is_ascii_digit()), "{:?} has the day of the month", w[1].long);
        assert!(w[1].long.len() > w[1].short.len() + 4, "{:?} has the month", w[1].long);
        let mut shorts: Vec<_> = w.iter().map(|d| d.short.clone()).collect();
        shorts.sort();
        shorts.dedup();
        assert_eq!(shorts.len(), 7, "seven different weekdays");
    }
}
