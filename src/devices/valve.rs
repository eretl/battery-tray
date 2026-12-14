//! Valve add-in (EXPERIMENTAL): Steam Controller battery over USB / its wireless dongle.
//!
//! Untested on real hardware. Based on the report layout the Linux `hid-steam` driver
//! documents for the original Steam Controller: 64-byte vendor reports starting
//! `01 00 <type>`, where type 0x04 ("status") carries the battery percentage at byte 14
//! and type 0x03 ("wireless") says whether the controller is connected (byte 4: 1 = off,
//! 2 = on). Newer Valve controllers may use another layout: run `--probe-valve` to record
//! what the device sends. Controllers paired over Bluetooth LE with a battery service are
//! already covered by the Bluetooth add-in.

use std::time::{Duration, Instant};

use hidapi::{HidApi, HidDevice};

use super::{Kind, Provider, Reading, State};

const VALVE: u16 = 0x28DE;
/// Built-in controllers that are not separate devices (Steam Deck).
const SKIP_PIDS: &[u16] = &[0x1205];
/// How long to listen for status reports during a live read.
const LISTEN: Duration = Duration::from_millis(1500);

const TYPE_WIRELESS: u8 = 0x03;
const TYPE_STATUS: u8 = 0x04;

#[derive(Default)]
pub struct Valve {
    api: Option<HidApi>,
    /// Readings from the last live read, repeated in between.
    last: Vec<Reading>,
}

/// One vendor collection of a Valve device (a dongle has one per controller slot).
struct Channel {
    name: String,
    dev: HidDevice,
    state: Option<Option<State>>, // None = nothing heard yet; Some(None) = reported off
}

/// Parses a report; returns Some(new state) if it says something about the battery.
fn parse(buf: &[u8]) -> Option<Option<State>> {
    // Windows keeps a leading report-ID byte (0) on some devices: accept both layouts.
    let d = if buf.len() > 15 && buf[0] == 0 && buf[1] == 1 { &buf[1..] } else { buf };
    if d.len() < 15 || d[0] != 1 || d[1] != 0 {
        return None;
    }
    match d[2] {
        TYPE_STATUS if d[14] <= 100 => Some(Some(State { level: d[14], charging: false })),
        TYPE_WIRELESS if d[4] == 1 => Some(None),
        _ => None,
    }
}

fn open_channels(api: &mut HidApi) -> Vec<Channel> {
    if api.reset_devices().is_err() || api.add_devices(VALVE, 0).is_err() {
        return Vec::new();
    }
    let infos: Vec<_> = api
        .device_list()
        // add_devices' VID filter isn't reliable: check the vendor ourselves.
        .filter(|d| d.vendor_id() == VALVE && d.usage_page() >= 0xFF00 && !SKIP_PIDS.contains(&d.product_id()))
        .cloned()
        .collect();
    let mut out: Vec<Channel> = Vec::new();
    for info in infos {
        let Ok(dev) = info.open_device(api) else { continue };
        let base = info.product_string().filter(|s| !s.trim().is_empty()).unwrap_or("Valve controller").trim().to_string();
        let same = out.iter().filter(|c| c.name == base || c.name.starts_with(&format!("{base} "))).count();
        let name = if same == 0 { base } else { format!("{base} {}", same + 1) };
        out.push(Channel { name, dev, state: None });
    }
    out
}

impl Provider for Valve {
    fn poll(&mut self, live: bool) -> Vec<Reading> {
        if !live {
            return self.last.clone();
        }
        if self.api.is_none() {
            self.api = HidApi::new().ok();
        }
        let Some(api) = self.api.as_mut() else { return Vec::new() };
        let mut channels = open_channels(api);
        if channels.is_empty() {
            self.last.clear();
            return Vec::new();
        }
        // Listen on all channels at once until each has reported or time runs out.
        let end = Instant::now() + LISTEN;
        let mut buf = [0u8; 65];
        while Instant::now() < end && channels.iter().any(|c| c.state.is_none()) {
            for c in channels.iter_mut().filter(|c| c.state.is_none()) {
                while let Ok(n) = c.dev.read_timeout(&mut buf, 5) {
                    if n == 0 {
                        break;
                    }
                    if let Some(st) = parse(&buf[..n]) {
                        c.state = Some(st);
                        break;
                    }
                }
            }
        }
        // Channels that reported nothing keep their previous value; empty dongle slots
        // (never reported anything) are left out.
        let previous = std::mem::take(&mut self.last);
        self.last = channels
            .into_iter()
            .filter_map(|c| {
                let state = match c.state {
                    Some(st) => st,
                    None => previous.iter().find(|r| r.name == c.name)?.state,
                };
                Some(Reading { kind: Kind::Gamepad, name: c.name, state })
            })
            .collect();
        self.last.clone()
    }
}

/// `--probe-valve`: lists Valve HID collections and records a few seconds of their
/// reports, for adding support for controllers whose format isn't known yet.
pub fn probe() -> String {
    probe_vendor(VALVE)
}

/// `--probe-hid <VID>`: the same for any vendor.
pub fn probe_vendor(vid: u16) -> String {
    use std::fmt::Write;
    let mut out = format!("Battery Tray: HID probe for vendor {vid:04X}\n\n");
    HidApi::disable_device_discovery();
    let Ok(mut api) = HidApi::new() else { return out + "hidapi failed to initialise\n" };
    if api.add_devices(vid, 0).is_err() {
        return out + "enumeration failed\n";
    }
    let infos: Vec<_> = api.device_list().filter(|d| d.vendor_id() == vid).cloned().collect();
    if infos.is_empty() {
        return out + &format!("No HID devices with vendor ID {vid:04X} found. Is the device plugged in and on?\n");
    }
    let mut devs = Vec::new();
    for (i, d) in infos.iter().enumerate() {
        let _ = writeln!(
            out,
            "[{i}] PID {:04X} interface {} usage page {:04X} usage {:04X} product {:?} release {:04X}",
            d.product_id(),
            d.interface_number(),
            d.usage_page(),
            d.usage(),
            d.product_string().unwrap_or(""),
            d.release_number(),
        );
        if let Ok(dev) = d.open_device(&api) {
            devs.push((i, dev));
        }
    }
    out += "\nReports (first 32 bytes; at most 6 per collection and report type, over 6 s):\n";
    let end = Instant::now() + Duration::from_secs(6);
    let mut seen: Vec<(usize, u8, u8, u32)> = Vec::new();
    let mut buf = [0u8; 65];
    while Instant::now() < end {
        for (i, dev) in &devs {
            while let Ok(n) = dev.read_timeout(&mut buf, 5) {
                if n == 0 {
                    break;
                }
                let key = (*i, buf[0], buf.get(2).copied().unwrap_or(0));
                let count = match seen.iter_mut().find(|s| (s.0, s.1, s.2) == key) {
                    Some(s) => {
                        s.3 += 1;
                        s.3
                    }
                    None => {
                        seen.push((key.0, key.1, key.2, 1));
                        1
                    }
                };
                if count <= 6 {
                    let hex: Vec<String> = buf[..n.min(32)].iter().map(|b| format!("{b:02X}")).collect();
                    let _ = writeln!(out, "[{i}] {n:>2} bytes: {}", hex.join(" "));
                }
            }
        }
    }
    if seen.is_empty() {
        out += "(no reports; try moving a stick or pressing a button during the probe)\n";
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(kind: u8, f: impl FnOnce(&mut [u8; 64])) -> [u8; 64] {
        let mut r = [0u8; 64];
        r[0] = 1;
        r[2] = kind;
        f(&mut r);
        r
    }

    #[test]
    fn status_report_gives_battery() {
        let r = report(TYPE_STATUS, |r| r[14] = 73);
        assert_eq!(parse(&r), Some(Some(State { level: 73, charging: false })));
        // Same with a leading report-ID byte.
        let mut with_id = vec![0u8];
        with_id.extend_from_slice(&r);
        assert_eq!(parse(&with_id), Some(Some(State { level: 73, charging: false })));
    }

    #[test]
    fn wireless_disconnect_means_off() {
        assert_eq!(parse(&report(TYPE_WIRELESS, |r| r[4] = 1)), Some(None));
        assert_eq!(parse(&report(TYPE_WIRELESS, |r| r[4] = 2)), None);
    }

    #[test]
    fn other_reports_are_ignored() {
        assert_eq!(parse(&report(0x01, |_| {})), None); // input state
        assert_eq!(parse(&report(TYPE_STATUS, |r| r[14] = 200)), None); // implausible
        assert_eq!(parse(&[0xFF, 0x03, 0x46]), None);
    }
}
