//! Valve add-in: Steam Controller battery over USB or its wireless receiver.
//!
//! Two report layouts, both only listened to (nothing is sent to the device):
//!
//! - **Steam Controller (2026)** and its Puck receiver (PIDs 1302–1305), checked on
//!   hardware. Report `43` every ~3.5 s: byte 1 the charge state (1 on battery,
//!   2 charging, 4 charged; 0 and 3 are in-between states and skipped), byte 2 the level
//!   in percent, then voltages. Reports `79` and `46` give the wireless state (byte 1:
//!   1 = disconnected, 2 = connected); `42`, `45` and `47` are input. The Puck has one
//!   controller slot per interface, 2 to 5. Layout as in SDL's
//!   `SDL_hidapi_steam_triton.c`.
//! - **The original Steam Controller** (untested on hardware), as the Linux `hid-steam`
//!   driver documents it: 64-byte reports starting `01 00 <type>`, where type 0x04
//!   ("status") carries the level at byte 14 and type 0x03 ("wireless") says whether the
//!   controller is connected (byte 4: 1 = off, 2 = on).
//!
//! Run `tools/hid-probe 28DE` to record what another Valve device sends. Controllers
//! paired over Bluetooth LE with a battery service are already covered by the Bluetooth
//! add-in.

use std::time::{Duration, Instant};

use hidapi::{DeviceInfo, HidApi, HidDevice};

use super::{Kind, Provider, Reading, State, hidcall};

const VALVE: u16 = 0x28DE;
/// Built-in controllers that are not separate devices (Steam Deck).
const SKIP_PIDS: &[u16] = &[0x1205];
/// Steam Controller (2026): wired, Bluetooth, and its two receivers.
const TRITON_PIDS: &[u16] = &[0x1302, 0x1303, 0x1304, 0x1305];
/// The receivers, with a controller slot on each of interfaces 2–5.
const PUCK_PIDS: &[u16] = &[0x1304, 0x1305];
/// Reports read from one channel before moving on to the next.
const READS_PER_ROUND: usize = 32;
/// How long to listen for a battery report during a live read: the new controller
/// sends one every ~3.5 s.
const LISTEN: Duration = Duration::from_millis(4000);
/// A channel that sends nothing at all this long is an empty receiver slot (a controller
/// sends input all the time): no need to wait for it.
const QUIET: Duration = Duration::from_millis(300);

const TYPE_WIRELESS: u8 = 0x03;
const TYPE_STATUS: u8 = 0x04;
const TYPE_INPUT: u8 = 0x01;

const TRITON_STATE: [u8; 3] = [0x42, 0x45, 0x47];
const TRITON_BATTERY: u8 = 0x43;
const TRITON_WIRELESS: [u8; 2] = [0x79, 0x46];

#[derive(Default)]
pub struct Valve {
    api: Option<HidApi>,
    /// Readings from the last live read, repeated in between.
    last: Vec<Reading>,
}

/// One vendor collection of a Valve device (a receiver has one per controller slot).
struct Channel {
    name: String,
    dev: HidDevice,
    state: Option<Option<State>>, // None = nothing heard yet; Some(None) = reported off
    /// Has sent something: a controller is there.
    alive: bool,
    /// Was connected at the last live read: listen the full time before deciding it is
    /// gone (a quiet slot alone isn't proof).
    known: bool,
}

/// What a report says.
#[derive(Debug, PartialEq)]
enum Report {
    /// The battery (Some) or that the controller is off or disconnected (None).
    Battery(Option<State>),
    /// Input or anything else from a connected controller.
    Alive,
    Other,
}

fn parse(buf: &[u8]) -> Report {
    // Steam Controller (2026): numbered reports.
    match buf.first() {
        Some(&TRITON_BATTERY) if buf.len() >= 15 => {
            let level = buf[2];
            return match buf[1] {
                1 | 2 | 4 if level <= 100 => Report::Battery(Some(State { level, charging: buf[1] == 2 })),
                _ => Report::Alive,
            };
        }
        Some(id) if TRITON_WIRELESS.contains(id) && buf.len() >= 2 => {
            return if buf[1] == 1 { Report::Battery(None) } else { Report::Alive };
        }
        Some(id) if TRITON_STATE.contains(id) => return Report::Alive,
        _ => {}
    }
    // The original: Windows keeps a leading report-ID byte (0) on some devices.
    let d = if buf.len() > 15 && buf[0] == 0 && buf[1] == 1 { &buf[1..] } else { buf };
    if d.len() < 15 || d[0] != 1 || d[1] != 0 {
        return Report::Other;
    }
    match d[2] {
        TYPE_STATUS if d[14] <= 100 => Report::Battery(Some(State { level: d[14], charging: false })),
        TYPE_WIRELESS if d[4] == 1 => Report::Battery(None),
        TYPE_INPUT | TYPE_WIRELESS => Report::Alive,
        _ => Report::Other,
    }
}

/// What a channel shows after a live read (None: leave it out), from what it reported,
/// whether it sent anything at all, and what it showed before.
///
/// A controller that sends input but no battery report in time keeps its previous value.
/// A slot that sent nothing at all has no controller: it shows as disconnected if it had
/// one before (the receiver sends "disconnected" only once, usually while nobody is
/// listening), else it is an empty slot and left out.
fn outcome(reported: Option<Option<State>>, alive: bool, before: Option<Option<State>>) -> Option<Option<State>> {
    match reported {
        Some(st) => Some(st),
        None if alive => before,
        None => before.map(|_| None),
    }
}

/// The collections to listen on: vendor-defined ones, on a receiver only its controller
/// slots (interfaces 2–5).
fn wanted(d: &DeviceInfo) -> bool {
    d.vendor_id() == VALVE && listens_on(d.product_id(), d.interface_number(), d.usage_page())
}

fn listens_on(pid: u16, interface: i32, usage_page: u16) -> bool {
    usage_page >= 0xFF00 && !SKIP_PIDS.contains(&pid) && (!PUCK_PIDS.contains(&pid) || (2..=5).contains(&interface))
}

/// The name a device is listed under: "Steam Controller" for the new one and its
/// receivers (not "Steam Controller Puck"), else the device's own name.
fn base_name(pid: u16, product: Option<&str>) -> String {
    if TRITON_PIDS.contains(&pid) {
        return "Steam Controller".into();
    }
    product.filter(|s| !s.trim().is_empty()).unwrap_or("Valve controller").trim().to_string()
}

fn open_channels(api: &mut HidApi) -> Vec<Channel> {
    let Some(mut infos) = hidcall::list(api, VALVE, 0) else { return Vec::new() };
    // add_devices' VID filter isn't reliable: check the vendor ourselves.
    infos.retain(wanted);
    let mut out: Vec<Channel> = Vec::new();
    for info in infos {
        let Some(dev) = hidcall::open(api, info.path()) else { continue };
        let base = base_name(info.product_id(), info.product_string());
        let same = out.iter().filter(|c| c.name == base || c.name.starts_with(&format!("{base} "))).count();
        let name = if same == 0 { base } else { format!("{base} {}", same + 1) };
        out.push(Channel { name, dev, state: None, alive: false, known: false });
    }
    out
}

impl Provider for Valve {
    fn poll(&mut self, live: bool) -> Vec<Reading> {
        if !live {
            return self.last.clone();
        }
        if self.api.is_none() {
            self.api = hidcall::api();
        }
        let Some(api) = self.api.as_mut() else { return Vec::new() };
        let mut channels = open_channels(api);
        if channels.is_empty() {
            self.last.clear();
            return Vec::new();
        }
        for c in &mut channels {
            c.known = self.last.iter().any(|r| r.name == c.name && r.state.is_some());
        }
        // Listen on all channels at once until each has reported, time runs out, or (an
        // empty receiver slot) nothing came at all for a moment. A controller that was
        // connected gets the full time.
        let start = Instant::now();
        let end = start + LISTEN;
        let mut buf = [0u8; 65];
        let waiting = |c: &Channel| c.state.is_none() && (c.alive || c.known || start.elapsed() < QUIET);
        while Instant::now() < end && channels.iter().any(waiting) {
            for c in channels.iter_mut().filter(|c| c.state.is_none()) {
                // At most READS_PER_ROUND reports per channel per round, and never past
                // the deadline: a controller sends input all the time and can't hold
                // this loop.
                for _ in 0..READS_PER_ROUND {
                    let Ok(n) = c.dev.read_timeout(&mut buf, 5) else { break };
                    if n == 0 || Instant::now() >= end {
                        break;
                    }
                    match parse(&buf[..n]) {
                        Report::Battery(st) => {
                            c.state = Some(st);
                            break;
                        }
                        Report::Alive => c.alive = true,
                        Report::Other => {}
                    }
                }
            }
        }
        let previous = std::mem::take(&mut self.last);
        self.last = channels
            .into_iter()
            .filter_map(|c| {
                let before = previous.iter().find(|r| r.name == c.name).map(|r| r.state);
                let state = outcome(c.state, c.alive, before)?;
                Some(Reading { kind: Kind::Gamepad, name: c.name, state })
            })
            .collect();
        self.last.clone()
    }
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

    fn st(level: u8, charging: bool) -> Report {
        Report::Battery(Some(State { level, charging }))
    }

    #[test]
    fn status_report_gives_battery() {
        let r = report(TYPE_STATUS, |r| r[14] = 73);
        assert_eq!(parse(&r), st(73, false));
        // Same with a leading report-ID byte.
        let mut with_id = vec![0u8];
        with_id.extend_from_slice(&r);
        assert_eq!(parse(&with_id), st(73, false));
    }

    #[test]
    fn wireless_disconnect_means_off() {
        assert_eq!(parse(&report(TYPE_WIRELESS, |r| r[4] = 1)), Report::Battery(None));
        assert_eq!(parse(&report(TYPE_WIRELESS, |r| r[4] = 2)), Report::Alive);
    }

    #[test]
    fn other_reports_are_ignored() {
        assert_eq!(parse(&report(TYPE_INPUT, |_| {})), Report::Alive);
        assert_eq!(parse(&report(TYPE_STATUS, |r| r[14] = 200)), Report::Other); // implausible
        assert_eq!(parse(&[0xFF, 0x03, 0x46]), Report::Other);
        assert_eq!(parse(&[]), Report::Other);
    }

    /// Reports recorded from a Steam Controller (2026) on its Puck, charging at 64 %.
    const BATTERY: [u8; 54] = [
        0x43, 0x02, 0x40, 0x97, 0x0F, 0x8C, 0x0F, 0xC0, 0x12, 0x6F, 0x01, 0xD1, 0x01, 0x3E, 0x3D, 0x00, 0xB0, 0x03, 0, 0, 0, 0,
        0, 0, 0x7E, 0x14, 0xA6, 0x15, 0, 0, 0x54, 0x30, 0x66, 0x04, 0x28, 0x00, 0xA8, 0x10, 0xB6, 0x3F, 0x71, 0x00, 0xD3, 0xFF,
        0x0A, 0x00, 0x30, 0x7B, 0x37, 0x12, 0x4F, 0xFC, 0xA5, 0xE2,
    ];
    const INPUT: [u8; 16] = [0x42, 0x03, 0x00, 0x00, 0x20, 0x11, 0x00, 0x00, 0x00, 0x00, 0x72, 0xFC, 0x18, 0x03, 0xF0, 0x00];

    #[test]
    fn steam_controller_2026_battery() {
        assert_eq!(parse(&BATTERY), st(64, true));
        let with = |state: u8, level: u8| {
            let mut r = BATTERY;
            r[1] = state;
            r[2] = level;
            parse(&r)
        };
        assert_eq!(with(1, 80), st(80, false), "on battery");
        assert_eq!(with(4, 100), st(100, false), "charged");
        assert_eq!(with(0, 50), Report::Alive, "reset: no level");
        assert_eq!(with(3, 50), Report::Alive, "checking the charger: no level");
        assert_eq!(with(1, 101), Report::Alive, "implausible");
        assert_eq!(parse(&BATTERY[..14]), Report::Other, "too short");
    }

    #[test]
    fn steam_controller_2026_connection() {
        assert_eq!(parse(&INPUT), Report::Alive);
        assert_eq!(parse(&[0x45, 0, 0]), Report::Alive);
        assert_eq!(parse(&[0x79, 0x01]), Report::Battery(None), "disconnected");
        assert_eq!(parse(&[0x46, 0x01, 0]), Report::Battery(None), "disconnected");
        assert_eq!(parse(&[0x79, 0x02]), Report::Alive, "connected");
    }

    #[test]
    fn a_disconnected_controller_shows_as_disconnected() {
        let s = Some(State { level: 64, charging: false });
        assert_eq!(outcome(Some(s), true, None), Some(s), "reported");
        assert_eq!(outcome(Some(None), false, Some(s)), Some(None), "reported disconnected");
        assert_eq!(outcome(None, true, Some(s)), Some(s), "input, no battery report yet: keep");
        assert_eq!(outcome(None, true, None), None, "input, nothing known yet");
        assert_eq!(outcome(None, false, Some(s)), Some(None), "silent slot, was connected: gone");
        assert_eq!(outcome(None, false, Some(None)), Some(None), "stays disconnected");
        assert_eq!(outcome(None, false, None), None, "empty slot");
    }

    #[test]
    fn a_puck_is_heard_on_its_controller_slots() {
        for i in 2..=5 {
            assert!(listens_on(0x1304, i, 0xFF00), "slot on interface {i}");
        }
        assert!(!listens_on(0x1304, 6, 0xFF00), "interface 6 isn't a slot");
        assert!(!listens_on(0x1304, 2, 0x0001), "the mouse collection");
        assert!(listens_on(0x1142, 1, 0xFF00), "the original's receiver");
        assert!(!listens_on(0x1205, 2, 0xFF00), "Steam Deck");
    }

    #[test]
    fn the_new_controller_is_named_for_itself() {
        assert_eq!(base_name(0x1304, Some("Steam Controller Puck")), "Steam Controller");
        assert_eq!(base_name(0x1302, None), "Steam Controller");
        assert_eq!(base_name(0x1142, Some("Steam Controller ")), "Steam Controller");
        assert_eq!(base_name(0x1102, Some("")), "Valve controller");
    }
}
