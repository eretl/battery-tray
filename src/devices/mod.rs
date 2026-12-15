//! Battery readers, as add-ins.
//!
//! Each add-in is a [`Provider`] that returns readings for the devices it knows about.
//! HID devices only need a [`hid::HidSpec`] (USB IDs plus a `read` function) added to
//! [`HID_DEVICES`]; anything else (another protocol, a varying list of devices) implements
//! [`Provider`] and is added to [`providers`]. See DEVELOPMENT.md → "Adding a device".

mod bluetooth;
mod hid;
mod hidcall;
#[cfg(test)]
pub use hid::merge_by_name;
mod logitech;
mod steelseries;
mod valve;


#[derive(Clone, Copy, PartialEq, Debug)]
pub struct State {
    pub level: u8,
    pub charging: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Mouse,
    Headset,
    Gamepad,
    Keyboard,
    Bluetooth,
}

impl Kind {
    /// Guesses the kind from a device name (for devices that only report a name).
    pub fn from_name(name: &str) -> Kind {
        let n = name.to_lowercase();
        let has = |w: &[&str]| w.iter().any(|x| n.contains(x));
        if has(&["controller", "gamepad", "xbox", "dualsense", "steam"]) {
            Kind::Gamepad
        } else if has(&["headset", "headphone", "buds", "airpods", "arctis", "earbuds"]) {
            Kind::Headset
        } else if has(&["mouse", "mx "]) {
            Kind::Mouse
        } else if has(&["keyboard", "keys"]) {
            Kind::Keyboard
        } else {
            Kind::Bluetooth
        }
    }
}

#[derive(Clone, Debug)]
pub struct Reading {
    pub kind: Kind,
    pub name: String,
    pub state: Option<State>,
}

/// A source of battery readings.
pub trait Provider: Send {
    /// Reads its devices' state. `live`: may wake wireless devices for a fresh value
    /// (true at most about once a minute, or after a device change / manual refresh).
    fn poll(&mut self, live: bool) -> Vec<Reading>;
}

/// HID devices read by the [`hid::Hid`] add-in, in the order they are listed.
pub const HID_DEVICES: &[hid::HidSpec] = &[
    logitech::G305,
    logitech::PRO_X_2,
    steelseries::ARCTIS_NOVA_7X_GEN2,
    steelseries::AEROX_3_WIRELESS_DONGLE,
    steelseries::AEROX_3_WIRELESS_CABLE,
    steelseries::AEROX_3_WIRELESS_DRAGON_LORE_DONGLE,
    steelseries::AEROX_3_WIRELESS_DRAGON_LORE_CABLE,
];

/// All add-ins, in the order their devices are listed.
pub fn providers() -> Vec<Box<dyn Provider>> {
    vec![
        Box::new(hid::Hid::new(HID_DEVICES)),
        Box::new(logitech::Lightspeed::new()),
        Box::new(valve::Valve::default()), // experimental
        Box::new(bluetooth::Bluetooth::default()),
    ]
}

/// Polls every add-in, all at once (each on its own thread), so a device that is slow to
/// answer (an asleep mouse waits out its timeout) doesn't hold up the others. Readings
/// keep the add-ins' order.
pub fn poll_all(providers: &mut [Box<dyn Provider>], live: bool) -> Vec<Reading> {
    let results: Vec<Vec<Reading>> = std::thread::scope(|s| {
        let running: Vec<_> = providers.iter_mut().map(|p| s.spawn(move || p.poll(live))).collect();
        running.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    results.into_iter().flatten().map(|r| Reading { name: clean_name(&r.name), ..r }).collect()
}

/// A device name safe to show and to store. Names come from the devices themselves (a
/// Bluetooth device can call itself anything), and they are keys in tab- and
/// line-separated files and registry lists (history, pinned, alert levels): control
/// characters (tabs, line breaks, NUL…) become spaces, runs of spaces one space, and the
/// length is capped.
pub fn clean_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().map(|c| if c.is_control() { ' ' } else { c }) {
        if !(c == ' ' && (out.is_empty() || out.ends_with(' '))) {
            out.push(c);
        }
    }
    let mut out = out.trim_end().chars().take(100).collect::<String>();
    if out.is_empty() {
        out = "?".into();
    }
    out
}

