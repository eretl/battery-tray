//! When to notify: low battery, critically low battery, fully charged. Pure logic, no
//! Windows calls, so it can be tested; `check_alerts` in `main.rs` shows the results.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::{Reading, State};

/// Default low-battery level, %.
pub const DEFAULT_LEVEL: u8 = 20;
/// An alert is over once the level is this many points above the threshold again.
pub const MARGIN: u8 = 5;
/// "Remind me later" on a low-battery notification.
pub const SNOOZE: Duration = Duration::from_secs(30 * 60);
/// "Fully charged" may fire again after the level fell below this.
pub const FULL_RESET: u8 = 95;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    Low,
    Critical,
    Full,
}

/// Per-device alert state.
#[derive(Default)]
pub struct Alerts {
    /// Lowest threshold already notified (low or critical) for each device.
    pub alerted: HashMap<String, u8>,
    /// Snoozed low-battery alerts, until when.
    pub remind: HashMap<String, Instant>,
    /// Devices that got their fully-charged notification for this charge.
    pub full_done: HashSet<String>,
    /// Devices seen charging (a device reporting 100% is only "fully charged" after that).
    pub was_charging: HashSet<String>,
}

/// What `check` decided.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Notifications to show.
    pub fire: Vec<(Reading, State, Alert)>,
    /// Devices whose low-battery notification is over (charging, recovered, alerts off):
    /// remove it from the notification centre.
    pub clear: Vec<String>,
}

impl Alerts {
    /// Evaluates new readings. `level_of(name)` is the device's low-battery level (0 =
    /// off); `full_alerts` the devices with the fully-charged notification on.
    pub fn check(&mut self, readings: &[Reading], level_of: impl Fn(&str) -> u8, full_alerts: &[String], now: Instant) -> Outcome {
        let mut out = Outcome::default();
        // Snoozed alerts that are due fire again (if the device is still low).
        let due: Vec<String> = self.remind.iter().filter(|(_, t)| now >= **t).map(|(n, _)| n.clone()).collect();
        for n in due {
            self.remind.remove(&n);
            self.alerted.remove(&n);
        }
        for r in readings {
            let Some(st) = r.state else { continue };
            // Fully charged: once per charge, when a device seen charging reaches 100% (some
            // report "charging" until unplugged, some stop charging at full).
            if st.charging {
                self.was_charging.insert(r.name.clone());
            }
            if st.level < FULL_RESET {
                self.full_done.remove(&r.name);
                if !st.charging {
                    self.was_charging.remove(&r.name);
                }
            }
            if st.level >= 100
                && self.was_charging.contains(&r.name)
                && full_alerts.contains(&r.name)
                && self.full_done.insert(r.name.clone())
            {
                out.fire.push((r.clone(), st, Alert::Full));
            }
            let level = level_of(&r.name);
            if st.charging || level == 0 || st.level > level.saturating_add(MARGIN) {
                // `|`, not `||`: both entries must go.
                if self.alerted.remove(&r.name).is_some() | self.remind.remove(&r.name).is_some() {
                    out.clear.push(r.name.clone());
                }
                continue;
            }
            if self.remind.contains_key(&r.name) {
                continue; // snoozed
            }
            let critical = level / 2;
            let threshold = if st.level <= critical && critical >= 5 {
                critical
            } else if st.level <= level {
                level
            } else {
                continue;
            };
            let done = self.alerted.get(&r.name).copied().unwrap_or(u8::MAX);
            if threshold < done {
                self.alerted.insert(r.name.clone(), threshold);
                out.fire.push((r.clone(), st, if threshold < level { Alert::Critical } else { Alert::Low }));
            }
        }
        out
    }

    /// "Remind me later" was pressed on the device's notification.
    /// Drops everything known about a device (Settings → Remove device).
    pub fn forget(&mut self, name: &str) {
        self.alerted.remove(name);
        self.remind.remove(name);
        self.full_done.remove(name);
        self.was_charging.remove(name);
    }

    pub fn snooze(&mut self, name: &str, now: Instant) {
        self.remind.insert(name.to_string(), now + SNOOZE);
    }
}
