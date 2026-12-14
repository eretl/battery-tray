//! Battery readers, as add-ins.
//!
//! Each add-in is a [`Provider`] that returns readings for the devices it knows about.
//! HID devices only need a [`hid::HidSpec`] (USB IDs plus a `read` function) added to
//! [`HID_DEVICES`]; anything else (another protocol, a varying list of devices) implements
//! [`Provider`] and is added to [`providers`]. See README → "Adding a device".

mod bluetooth;
mod hid;
mod logitech;
mod steelseries;
mod valve;

pub use valve::{probe as probe_valve, probe_vendor};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct State {
    pub level: u8,
    pub charging: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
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
    steelseries::ARCTIS_NOVA_7X_GEN2,
];

/// All add-ins, in the order their devices are listed.
pub fn providers() -> Vec<Box<dyn Provider>> {
    vec![
        Box::new(hid::Hid::new(HID_DEVICES)),
        Box::new(valve::Valve::default()), // experimental
        Box::new(bluetooth::Bluetooth::default()),
    ]
}

/// Polls every add-in.
pub fn poll_all(providers: &mut [Box<dyn Provider>], live: bool) -> Vec<Reading> {
    providers.iter_mut().flat_map(|p| p.poll(live)).collect()
}

