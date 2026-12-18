//! Battery history per device, for the 24-hour graph and the time-left estimate.
//!
//! A sample is recorded when a device's level or charging state changes, and at least
//! every 10 minutes while it is connected. Samples are appended to
//! `%LOCALAPPDATA%\BatteryTray\history.tsv` (time, name, level, charging) and the last
//! 7 days are kept: the file is rewritten without older samples at start and once a day
//! while running. Rewrites go to a temporary file that then replaces the old one, so a
//! crash or power cut mid-write can't lose the history.

use crate::devices::clean_name;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::devices::Reading;

const KEEP: u64 = 7 * 24 * 3600;
const RESAMPLE: u64 = 600;
/// How often the file is rewritten without old samples while the app runs.
const COMPACT_EVERY: u64 = 24 * 3600;
/// Samples further apart than this are not connected in the graph.
pub const GAP: u64 = 30 * 60;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub t: u64,
    pub level: u8,
    pub charging: bool,
}

#[derive(Default)]
pub struct History {
    devices: HashMap<String, Vec<Sample>>,
    file: Option<PathBuf>,
    /// When the file was last rewritten without old samples.
    compacted: u64,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn path() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("BatteryTray");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("history.tsv"))
}

impl History {
    /// Loads the saved history, dropping old samples (and rewriting the file compacted).
    pub fn load() -> Self {
        let file = path();
        let mut h = History { devices: HashMap::new(), file: file.clone(), compacted: now() };
        let Some(file) = file else { return h };
        let cutoff = now().saturating_sub(KEEP);
        if let Ok(text) = std::fs::read_to_string(&file) {
            for line in text.lines() {
                let mut f = line.split('\t');
                let (Some(t), Some(name), Some(level), Some(ch)) = (f.next(), f.next(), f.next(), f.next()) else {
                    continue;
                };
                let (Ok(t), Ok(level)) = (t.parse::<u64>(), level.parse::<u8>()) else { continue };
                if t >= cutoff {
                    h.devices.entry(name.to_string()).or_default().push(Sample { t, level, charging: ch == "1" });
                }
            }
            h.save();
        }
        h
    }

    /// Rewrites the file with the samples kept.
    fn save(&self) {
        let Some(file) = &self.file else { return };
        let mut out = String::new();
        for (name, v) in &self.devices {
            for s in v {
                out += &format!("{}\t{}\t{}\t{}\n", s.t, clean_name(name), s.level, s.charging as u8);
            }
        }
        let _ = write_replacing(file, out.as_bytes());
    }

    /// Drops samples older than a week from every device, connected or not, and
    /// rewrites the file with what is left.
    fn compact(&mut self, t: u64) {
        let cutoff = t.saturating_sub(KEEP);
        self.devices.retain(|_, v| {
            v.retain(|s| s.t >= cutoff);
            !v.is_empty()
        });
        self.compacted = t;
        self.save();
    }

    /// Deletes a device's samples (Settings → Remove device).
    pub fn forget(&mut self, name: &str) {
        if self.devices.remove(name).is_some() {
            self.save();
        }
    }

    /// Records the connected devices' current state.
    pub fn record(&mut self, readings: &[Reading]) {
        self.record_at(readings, now());
    }

    fn record_at(&mut self, readings: &[Reading], t: u64) {
        let mut lines = String::new();
        for r in readings {
            let Some(st) = r.state else { continue };
            let v = self.devices.entry(r.name.clone()).or_default();
            let due = match v.last() {
                None => true,
                Some(l) => l.level != st.level || l.charging != st.charging || t >= l.t + RESAMPLE,
            };
            if due {
                v.push(Sample { t, level: st.level, charging: st.charging });
                // Cleaned here too (names already are, in `poll_all`): a tab or line break in a
                // name would split this line.
                lines += &format!("{t}\t{}\t{}\t{}\n", clean_name(&r.name), st.level, st.charging as u8);
            }
            let cutoff = t.saturating_sub(KEEP);
            if v.first().is_some_and(|s| s.t < cutoff) {
                v.retain(|s| s.t >= cutoff);
            }
        }
        if t >= self.compacted + COMPACT_EVERY {
            self.compact(t); // writes the new samples too
        } else if let (false, Some(file)) = (lines.is_empty(), &self.file) {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(file) {
                let _ = f.write_all(lines.as_bytes());
            }
        }
    }

    /// Devices with samples in the kept period.
    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.devices.keys()
    }

    pub fn samples(&self, name: &str) -> &[Sample] {
        self.devices.get(name).map_or(&[], |v| v.as_slice())
    }

    /// The last level recorded for a device (what a disconnected device shows).
    pub fn last_level(&self, name: &str) -> Option<u8> {
        self.samples(name).last().map(|s| s.level)
    }

    /// Estimated time until empty (discharging) or full (charging), in seconds.
    pub fn estimate(&self, name: &str) -> Option<(bool, u64)> {
        let v = self.samples(name);
        let last = *v.last()?;
        if now() > last.t + GAP {
            return None; // stale
        }
        // The current run: same charging state, no gaps, no jumps the other way
        // (battery swap / brief charge).
        let mut start = v.len() - 1;
        while start > 0 {
            let (a, b) = (v[start - 1], v[start]);
            let wrong_way = if last.charging { a.level > b.level + 1 } else { b.level > a.level + 1 };
            if a.charging != last.charging || b.t - a.t > GAP || wrong_way {
                break;
            }
            start -= 1;
        }
        let run = &v[start..];
        let span = last.t - run[0].t;
        let change = (last.level as i32 - run[0].level as i32).abs();
        let (min_span, min_change) = if last.charging { (10 * 60, 2) } else { (30 * 60, 3) };
        if span < min_span || change < min_change {
            return None;
        }
        // Least-squares slope, % per second.
        let n = run.len() as f64;
        let t0 = run[0].t as f64;
        let (sx, sy) = run.iter().fold((0.0, 0.0), |(a, b), s| (a + (s.t as f64 - t0), b + s.level as f64));
        let (mx, my) = (sx / n, sy / n);
        let (num, den) = run.iter().fold((0.0, 0.0), |(a, b), s| {
            let dx = s.t as f64 - t0 - mx;
            (a + dx * (s.level as f64 - my), b + dx * dx)
        });
        if den <= 0.0 {
            return None;
        }
        let slope = num / den;
        let remaining = if last.charging { 100.0 - last.level as f64 } else { last.level as f64 };
        let rate = if last.charging { slope } else { -slope };
        if rate <= 0.0 {
            return None;
        }
        let secs = remaining / rate;
        (secs.is_finite() && secs < 60.0 * 24.0 * 3600.0).then_some((last.charging, secs as u64))
    }
}

/// Replaces `file` with `data` through a temporary file next to it, so the file is
/// always either the old or the new content, never half written.
pub(crate) fn write_replacing(file: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let written = std::fs::File::create(&tmp).and_then(|mut f| {
        f.write_all(data)?;
        f.sync_all()
    });
    match written.and_then(|()| std::fs::rename(&tmp, file)) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// "3 d", "9 h", "2 h 15 min", "40 min".
pub fn format_duration(secs: u64) -> String {
    let tr = crate::i18n::tr();
    let mins = (secs + 59) / 60;
    let (h, m) = (mins / 60, mins % 60);
    if h >= 48 {
        format!("{} {}", (h + 12) / 24, tr.unit_d)
    } else if h >= 10 || (h > 0 && m == 0) {
        format!("{h} {}", tr.unit_h)
    } else if h > 0 {
        format!("{h} {} {m} {}", tr.unit_h, tr.unit_min)
    } else {
        format!("{} {}", m.max(1), tr.unit_min)
    }
}

/// "About 9 h left" / "Full in 40 min", if there is an estimate.
pub fn estimate_text(h: &History, name: &str) -> Option<String> {
    let (charging, secs) = h.estimate(name)?;
    let tr = crate::i18n::tr();
    let template = if charging { tr.time_full } else { tr.time_left };
    Some(template.replace("{}", &format_duration(secs)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bt-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn rewrites_replace_the_file_whole() {
        let d = scratch_dir("replace");
        let f = d.join("history.tsv");
        std::fs::write(&f, "old content that is longer than the new").unwrap();
        write_replacing(&f, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "new");
        assert!(!d.join("history.tsv.tmp").exists(), "no temporary file left behind");
        // A file that can't be replaced (here: a folder in its place) leaves no temporary file.
        let blocked = d.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        assert!(write_replacing(&blocked, b"x").is_err());
        assert!(!d.join("blocked.tmp").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Running for weeks without a restart: the file is rewritten once a day without
    /// samples older than a week, also those of devices no longer connected.
    #[test]
    fn the_file_is_compacted_daily_while_running() {
        let d = scratch_dir("compact");
        let f = d.join("history.tsv");
        let t0 = 1_700_000_000;
        let mut h = History { devices: HashMap::new(), file: Some(f.clone()), compacted: t0 };
        h.record_at(&[crate::tests::dev(crate::Kind::Mouse, "Gone", 80, false)], t0);
        let lines = |f: &PathBuf| std::fs::read_to_string(f).unwrap().lines().map(String::from).collect::<Vec<_>>();
        // Four weeks of a connected mouse, a sample every 10 min.
        let mut t = t0;
        while t < t0 + 28 * 24 * 3600 {
            t += RESAMPLE;
            h.record_at(&[crate::tests::dev(crate::Kind::Mouse, "M", 50, false)], t);
        }
        let kept = lines(&f);
        assert!(kept.iter().all(|l| l.split('\t').next().unwrap().parse::<u64>().unwrap() + KEEP + COMPACT_EVERY >= t), "only about a week is kept");
        assert!(kept.len() <= ((KEEP + COMPACT_EVERY) / RESAMPLE + 1) as usize, "{} lines", kept.len());
        assert!(!kept.iter().any(|l| l.contains("Gone")), "a device not seen for weeks is dropped");
        assert!(h.samples("Gone").is_empty());
        // Appending still works between compactions.
        let before = lines(&f).len();
        h.record_at(&[crate::tests::dev(crate::Kind::Mouse, "M", 49, false)], t + 1);
        assert_eq!(lines(&f).len(), before + 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn forgetting_a_device_drops_only_its_samples() {
        let mut h = History { devices: HashMap::new(), file: None, compacted: 0 };
        h.devices.insert("A".into(), vec![Sample { t: 1, level: 50, charging: false }]);
        h.devices.insert("B".into(), vec![Sample { t: 1, level: 60, charging: false }]);
        h.forget("A");
        assert!(h.samples("A").is_empty());
        assert_eq!(h.samples("B").len(), 1);
        h.forget("missing"); // nothing to do, no panic
    }

    #[test]
    fn unchanged_readings_do_not_grow_the_history() {
        let mut h = History { devices: HashMap::new(), file: None, compacted: 0 };
        let r = [crate::tests::dev(crate::Kind::Mouse, "M", 50, false)];
        for _ in 0..10_000 {
            h.record(&r);
        }
        assert_eq!(h.samples("M").len(), 1, "a sample only when something changed or every 10 min");
    }

    #[test]
    fn old_samples_are_dropped_as_new_ones_arrive() {
        let mut h = History { devices: HashMap::new(), file: None, compacted: 0 };
        let old = now() - KEEP - 3600;
        h.devices.insert("M".into(), (0..1000).map(|k| Sample { t: old - k, level: 90, charging: false }).collect());
        h.record(&[crate::tests::dev(crate::Kind::Mouse, "M", 50, false)]);
        assert_eq!(h.samples("M").len(), 1, "samples older than a week are dropped");
    }

    /// A full week at the most samples a device can produce (one every 10 min, more when
    /// the level changes): the estimate runs on every flyout frame of every device.
    #[cfg(not(debug_assertions))]
    #[test]
    fn estimate_over_a_full_week_is_fast() {
        let start = now() - KEEP + 60;
        let v: Vec<Sample> = (0..3000u64).map(|k| Sample { t: start + k * 200, level: (100 - (k % 100)) as u8, charging: false }).collect();
        let h = History { devices: HashMap::from([("d".to_string(), v)]), file: None, compacted: 0 };
        let each = (0..20)
            .map(|_| {
                let t = std::time::Instant::now();
                std::hint::black_box(estimate_text(&h, "d"));
                t.elapsed()
            })
            .min()
            .unwrap();
        assert!(each < std::time::Duration::from_micros(500), "estimate took {each:?}");
    }

    /// Recording runs after every poll for every device.
    #[cfg(not(debug_assertions))]
    #[test]
    fn recording_twenty_devices_is_fast() {
        let mut h = History { devices: HashMap::new(), file: None, compacted: 0 };
        let r: Vec<_> = (0..20).map(|k| crate::tests::dev(crate::Kind::Mouse, &format!("D{k}"), 50, false)).collect();
        h.record(&r);
        let each = (0..200)
            .map(|_| {
                let t = std::time::Instant::now();
                h.record(&r);
                t.elapsed()
            })
            .min()
            .unwrap();
        assert!(each < std::time::Duration::from_micros(100), "record took {each:?}");
    }

    fn hist(samples: &[(u64, u8, bool)]) -> History {
        let base = now() - samples.last().unwrap().0;
        let v = samples.iter().map(|&(t, level, charging)| Sample { t: base + t, level, charging }).collect();
        History { devices: HashMap::from([("d".to_string(), v)]), file: None, compacted: 0 }
    }

    #[test]
    fn steady_discharge() {
        // 1 % per 10 minutes, now at 50 % -> about 500 minutes left.
        let s: Vec<_> = (0..=10).map(|i| (i * 600, 60 - i as u8, false)).collect();
        let (charging, secs) = hist(&s).estimate("d").unwrap();
        assert!(!charging);
        assert!((secs as i64 - 30_000).abs() < 600, "{secs}");
    }

    #[test]
    fn charging_run_only() {
        // Discharged, then charging 2 % per 5 min from 40 % to 50 %: 50 % left -> 125 min.
        let mut s = vec![(0, 60, false), (600, 55, false), (1200, 40, false)];
        s.extend((0..=5).map(|i| (1800 + i * 300, 40 + 2 * i as u8, true)));
        let (charging, secs) = hist(&s).estimate("d").unwrap();
        assert!(charging);
        assert!((secs as i64 - 7500).abs() < 300, "{secs}");
    }

    #[test]
    fn not_enough_data() {
        assert!(hist(&[(0, 50, false), (300, 49, false)]).estimate("d").is_none());
    }
}
