# Battery Tray

A small Windows 11 tray app that shows the battery level of wireless mice, headsets and
Bluetooth devices: a single standalone `.exe` (about 650 KB) with no runtime to install,
available as a portable zip or a setup.

<p>
  <img src="docs/flyout.png" alt="Battery flyout listing a mouse, a headset and a game controller" width="370">
  <img src="docs/settings.png" alt="Settings page with Start with Windows and per-device toggles" width="370">
</p>

## Features

- **Tray icons in the Windows 11 style**: a device outline with the percentage inside,
  tinted with your accent colour. The number turns yellow at 20% and red at 10%, and a
  lightning bolt shows while the device is charging.
- **Pin devices to the taskbar**: click a device in the flyout to give it its own tray
  icon. With nothing pinned, one icon shows the device with the lowest battery.
- **Flyout** in the style of Windows' own taskbar flyouts (acrylic background, Fluent
  icons, light/dark mode and accent colour), with keyboard navigation. Menus (the tray
  icon's right-click menu and drop-downs) use the same Windows 11 style.
- **Time left and history**: each device shows an estimate such as "About 9 h left" or
  "Full in 40 min", worked out from how fast its level has been changing. The chevron on a
  device opens a details page with a 24-hour battery graph.
- **Settings** (gear button):
  - Start with Windows.
  - Low-battery notification level per device (off, or 10–50%; default 20%), with a
    second, critical notification at half that level.
  - Hide devices you don't care about.
- **Screen readers**: every control in the flyout and menus has a name, role and state
  for Narrator, NVDA and JAWS, and can be operated from them.
- **Updates quickly**: every 15 seconds, and about 1.5 seconds after a device connects or
  disconnects.
- **Languages**: English, Czech, Chinese (Simplified), Spanish, French and German, chosen
  from the Windows display language. Translations are plain text files in [`lang/`](lang)
  (see [Translations](#translations)).

## Supported devices

| Device | How it is read |
| --- | --- |
| Logitech G305 (LIGHTSPEED receiver) | HID++ 2.0 battery feature |
| SteelSeries Arctis Nova 7X Gen 2 | Headset status report over its USB dongle |
| Bluetooth devices that report battery (e.g. Xbox Wireless Controller) | Bluetooth LE Battery Service, falling back to the level Windows reports |
| Valve Steam Controller (USB or wireless dongle) — **experimental, untested** | Status report as documented by the Linux `hid-steam` driver |

Bluetooth devices that report a battery level to Windows appear automatically. Other USB
devices need a small add-in (see below).

Some receivers don't report battery to any app. One example is Logitech's basic "Wireless
Receiver" (PID C542) used by M185-class mice. It has no Logitech vendor interface, so
these mice can't be shown.

## Adding a device

Battery readers are add-ins in [`src/devices/`](src/devices):

| File | What it does |
| --- | --- |
| `mod.rs` | The `Provider` trait, and the list of add-ins and HID devices. |
| `hid.rs` | Generic HID add-in: finds and opens each device in `HID_DEVICES`. |
| `logitech.rs` | Logitech HID++ 2.0 (`hidpp20_battery`) and the G305 entry. |
| `steelseries.rs` | SteelSeries Arctis status report and the Arctis Nova 7X Gen 2 entry. |
| `bluetooth.rs` | All paired Bluetooth devices that report a battery level. |
| `valve.rs` | Experimental: Valve controllers (VID 28DE), read from their status reports. |

**A HID device** (most USB dongles) only needs a `HidSpec` and a read function. For
example, another Logitech mouse on a LIGHTSPEED receiver:

```rust
// src/devices/logitech.rs
pub const G502_LIGHTSPEED: HidSpec = HidSpec {
    name: "Logitech G502 Lightspeed", // shown in the flyout; keep it stable (pins use it)
    kind: Kind::Mouse,                // picks the tray and flyout icon
    vid: 0x046D,
    pid: 0xC539,                      // the receiver's product ID
    interface: 2,                     // HID++ long-report collection
    usage_page: 0xFF00,
    usage: 0x02,
    read: |dev| hidpp20_battery(dev, 1),
};
```

Then add it to `HID_DEVICES` in `src/devices/mod.rs`. The `read` function gets the opened
HID collection and returns `Some(State { level, charging })`, or `None` when the device is
off. To find the IDs, run `battery-tray.exe --probe-hid 046D` (with the vendor ID). It
writes `hid-probe.txt` listing the vendor's HID collections and a few seconds of their
reports. Device Manager also shows the IDs (Details → Hardware Ids).

**Valve controllers**: the add-in is untested. If yours doesn't show up, run
`battery-tray.exe --probe-valve` with the controller on, move a stick during the
6-second probe, and share the `valve-probe.txt` it writes.

**Anything else** (another protocol, or a list of devices that changes) implements
`Provider` and is added to `providers()` in `src/devices/mod.rs`:

```rust
pub trait Provider: Send {
    /// `live`: may wake wireless devices for a fresh value (about once a minute).
    fn poll(&mut self, live: bool) -> Vec<Reading>;
}
```

Use `cargo run --release -- --print` to check the readings.

## Install

From the [latest release](../../releases/latest), download either:

- **`BatteryTray-<version>-setup.exe`**: installs for your user only (no administrator
  rights), adds a Start menu entry, and can start Battery Tray with Windows.
  Uninstall from **Settings → Apps**.
- **`BatteryTray-<version>-portable.zip`**: extract it anywhere and run
  `BatteryTray.exe`. To start it automatically, turn on **Start with Windows** in its
  settings.

Windows 11 puts new tray icons in the overflow area (^). To keep one on the taskbar, turn
it on under **Settings → Personalization → Taskbar → Other system tray icons**. Windows
remembers this per device.

## Build

Needs [Rust](https://rustup.rs) with the MSVC toolchain on Windows.

```powershell
cargo build --release
```

The exe is written to `target\release\battery-tray.exe`. The C runtime is linked
statically (see `.cargo/config.toml`), so the exe runs on its own.

Command-line options, mostly for development:

| Option | Effect |
| --- | --- |
| `--print` | Print the battery readings and exit. |
| `--probe-hid <VID>` | Write `hid-probe.txt`: the vendor's HID collections and sample reports. |
| `--probe-valve` | The same for Valve devices, written to `valve-probe.txt`. |
| `--flyout`, `--keyboard`, `--settings` | Open the flyout (with keyboard focus, or on the settings page) at startup. |
| `--tray-menu` | Open the tray icon's right-click menu at startup. |
| `--test-alert` | Pretend the first device is at 9% to show a low-battery notification. |
| `--render-test <dir>` | Write the tray icons as raw RGBA files to `<dir>`. |
| `--render-app-icon <dir>` | Write the app icon sizes used to build `assets/app.ico`. |

Environment variables: `BATTERY_TRAY_LANG` (a language code such as `cs` or `de-AT`)
overrides the language. `BATTERY_TRAY_MAX_ROWS` changes how many devices show before
the list scrolls (default 3).

The setup is built with [Inno Setup 6](https://jrsoftware.org/isinfo.php):

```powershell
iscc /DAppVersion=1.0.0 installer\BatteryTray.iss
```

## Translations

Each language is a text file in [`lang/`](lang), named by language code (`cs.lang`,
`de.lang`, …), with one `key = value` line per string; `#` starts a comment. The files
are built into the exe. To add or fix a language without rebuilding, put a `lang` folder
next to `BatteryTray.exe` with your file in it. A file there replaces the built-in
language of the same name, and keys it leaves out fall back to English. The language
follows the Windows display language: `pt-BR` is tried first as `pt-BR.lang`, then as
`pt.lang`.

## Releases

Pushing a tag such as `v1.0.0` makes the GitHub Actions workflow run the tests, build
the portable zip and the setup, and attach both to a GitHub release. Every push and pull
request is also built, and both are kept as workflow artifacts. The version comes from
`Cargo.toml`.

```powershell
git tag v1.0.0
git push origin v1.0.0
```

## Settings storage

Settings are stored in `HKEY_CURRENT_USER\Software\BatteryTray` (`Pinned`, `Hidden`,
`AlertLevels`). Start with Windows uses the `BatteryTray` value under
`HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`.

Battery history is kept for 7 days in `%LOCALAPPDATA%\BatteryTray\history.tsv` (one line
per sample: time, device, level, charging). Uninstalling keeps the settings and the
history. Delete them by hand to remove everything.
