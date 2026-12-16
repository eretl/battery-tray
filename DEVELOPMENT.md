# Developing Battery Tray

Battery Tray is a single Rust exe (about 670 KB) for Windows. It uses the Win32 API
directly through `windows-sys`, `hidapi` for USB devices and `ab_glyph` for text, and
draws its own UI. It has no other runtime dependencies. For what the app does, see the
[README](README.md).

## Build

Needs [Rust](https://rustup.rs) with the MSVC toolchain on Windows.

```powershell
cargo build --release
cargo test --release
```

`cargo test --release` runs the test suite: alert and tray behaviour, every flyout view
rendered offscreen in every language, scale and theme (text inside the window, no
overlaps, contrast, click target size), language file completeness, and performance
budgets (release builds only). See the wiki's
[Testing](https://github.com/eretl/battery-tray/wiki/Testing) page. Every change updates
the tests with it.

The exe is written to `target\release\battery-tray.exe`. The C runtime is linked
statically (see `.cargo/config.toml`), so the exe runs on its own. `build.rs` embeds the
icon (`assets/app.ico`) and version information from `Cargo.toml`.

The setup is built with [Inno Setup 6](https://jrsoftware.org/isinfo.php):

```powershell
iscc /DAppVersion=1.0.0 installer\BatteryTray.iss
```

## Source layout

| Path | What it is |
| --- | --- |
| `src/main.rs` | Message loop, tray icons, flyout window, settings, alerts, polling thread. |
| `src/ui.rs` | Software renderer (canvas, fonts, tray and app icons) and the flyout, settings, details and menu layouts. |
| `src/icons.rs` | Loads and draws the device icons from SVG files. |
| `src/menu.rs` | Windows 11 style popup menus (tray menu, alert-level drop-down). |
| `src/tray.rs` | `Shell_NotifyIcon` wrapper. |
| `src/toast.rs` | Windows notifications (toasts): app ID, Start menu shortcut for portable copies, buttons. |
| `src/a11y.rs` | Hand-written MSAA `IAccessible` for screen readers (bridged to UI Automation by Windows). |
| `src/history.rs` | Battery history file and the time-left estimate. |
| `src/updater.rs` | Manual update check and install from GitHub releases. |
| `src/i18n.rs` | Loads the language files. |
| `src/devices/` | Battery reader add-ins (see below). |
| `icons/` | Device icons as SVG files, built into the exe (format: `icons/README.md`). |
| `lang/` | Translations. |
| `installer/` | Inno Setup script. |
| `assets/` | App icon and the script that builds it. |
| `tools/hid-probe/` | Separate tool for finding out how a device reports its battery. |
| `src/dev.rs` | Developer options, only in `--features dev` builds. |

## Adding a device

Battery readers are add-ins in [`src/devices/`](src/devices):

| File | What it does |
| --- | --- |
| `mod.rs` | The `Provider` trait, and the list of add-ins and HID devices. |
| `hid.rs` | Generic HID add-in: finds and opens each device in `HID_DEVICES`. |
| `hidcall.rs` | hidapi's context, enumeration and opening by path, one call at a time (see below). |
| `logitech.rs` | Logitech HID++ 2.0 (`hidpp20_battery`: battery features 0x1000, 0x1004, 0x1001), the G305 entry and the `Lightspeed` add-in for other LIGHTSPEED receivers; the PRO X 2 LIGHTSPEED headset's vendor protocol. |
| `steelseries.rs` | SteelSeries Arctis status report and the Arctis Nova 7X Gen 2 entry; Aerox 3 Wireless battery command (dongle, cable, editions). |
| `bluetooth.rs` | All paired Bluetooth devices that report a battery level. |
| `valve.rs` | Valve controllers (VID 28DE), read from the reports they send: the Steam Controller (2026) and its Puck; the original Steam Controller (experimental). |

**A HID device** (most USB dongles) only needs a `HidSpec` and a read function. For
example, a mouse with its own receiver (Logitech LIGHTSPEED receivers in `RECEIVERS`
are already read by the `Lightspeed` add-in):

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
off.

**Anything else** (another protocol, or a list of devices that changes) implements
`Provider` and is added to `providers()` in `src/devices/mod.rs`:

```rust
pub trait Provider: Send {
    /// `live`: may wake wireless devices for a fresh value (about once a minute).
    fn poll(&mut self, live: bool) -> Vec<Reading>;
}
```

Add-ins are polled at the same time, each on its own thread. A HID add-in creates its
`HidApi`, enumerates and opens devices only through `devices::hidcall` (`api`, `list`,
`open`), never with `HidApi::new`, `add_devices` or `open_path` directly. hidapi keeps
one error message for the whole process, which those calls replace: two threads doing
it at once corrupt the heap and crash the app. A test fails if an add-in calls them
directly. Reading and writing an open device is safe from any thread.

**Finding a device's details.** Use [`tools/hid-probe`](tools/hid-probe/README.md):
it lists HID devices and their collections (vendor and product ID, interface, usage
page, usage), records their reports, and can send a command and show the answer. A
device that has no vendor-specific collection (usage page FF00 or above) usually can't
report its battery. Logitech's basic C542 "Wireless Receiver" is an example.

**Valve controllers.** `valve.rs` decodes the Steam Controller (2026)'s battery report
(checked with a controller on its Puck, layout as in SDL's `SDL_hidapi_steam_triton.c`)
and the original Steam Controller's status report as documented by the Linux
`hid-steam` driver (not tested with hardware). If a controller doesn't show up, run
`hid-probe 28DE` with it on and move a stick during the recording.

Use `cargo run --release --features dev -- --print` to check the readings.

## Translations

Each language is a text file in [`lang/`](lang), named by language code (`cs.lang`,
`de.lang`, …), with one `key = value` line per string. `#` starts a comment, and `{}`
is replaced with a value (a time, version or duration). `en.lang` lists every key.

- **To add a language to the app**: add `lang/<code>.lang`, then add it to `BUILTIN` in
  `src/i18n.rs`. The files are built into the exe.
- **To try a translation without rebuilding**: put a `lang` folder next to
  `BatteryTray.exe` with your file in it (the portable zip already has one). A file there
  replaces the built-in language of the same name.
- **To add a string**: add the key to the `strings!` list in `src/i18n.rs` and to every
  language file. Keys missing from a file fall back to English.

The language follows the Windows display language: `pt-BR` is tried first as
`pt-BR.lang`, then as `pt.lang`. Set `BATTERY_TRAY_LANG` to test another one.

## Command-line options

The app itself has one option, `--updated`, which the updater uses: wait for the
previous copy to exit before starting.

Everything else is for development and only exists in a build with the `dev` feature
(`src/dev.rs`); release builds don't contain it:

```powershell
cargo build --release --features dev
```

| Option | Effect |
| --- | --- |
| `--print` | Print the battery readings, with how long each add-in took, then the time of a whole poll; exit. |
| `--check-update` | Check GitHub for a newer release, print the result and exit. |
| `--flyout`, `--keyboard`, `--settings` | Open the flyout (with keyboard focus, or on the settings page) at startup. |
| `--tray-menu` | Open the tray icon's right-click menu at startup. |
| `--test-alert` | Pretend the first device is at 9% to show a low-battery notification. |
| `--test-toast [keep]` | Show a sample notification and report whether Windows accepted it; removed again unless `keep`. |
| `--render-test <dir>` | Write the tray icons (both styles, steady and at the dimmest point of the charging pulse) as raw RGBA files to `<dir>`. |
| `--render-flyout <dir> [scale]` | Draw the main, settings and details views with the current readings as raw BGRA files (`<view>_<w>x<h>.bgra`), without a window. The README screenshots are made this way. |
| `--render-app-icon <dir>` | Write the app icon sizes used to build `assets/app.ico`. |

| Environment variable | Effect |
| --- | --- |
| `BATTERY_TRAY_LANG` | Language code (`cs`, `de-AT`, …) instead of the Windows language. Works in every build. |
| `BATTERY_TRAY_MAX_ROWS` | `dev` builds: devices shown before the list scrolls (default 3). |
| `BATTERY_TRAY_UPDATE_REPO` | `dev` builds: `owner/name` of the GitHub repository to check for updates. |
| `BATTERY_TRAY_DEBUG` | `dev` builds: log notifications, shortcuts and Bluetooth readings to stderr. |

## How updates work

The update check is manual: the **Check for updates** button on the Settings page asks
`api.github.com/repos/<repository>/releases/latest`. The repository comes from
`repository` in `Cargo.toml`. A release whose tag is a higher version than
`CARGO_PKG_VERSION` is offered as an update:

- **Installed copies** (Inno Setup's `unins000.exe` is next to the exe) download the
  release's `*-setup.exe` and run it with `/SILENT /UPDATE=1`. The app quits, and the
  setup starts the new version when it finishes.
- **Portable copies** download the release's `BatteryTray.exe`. The running exe is renamed
  to `BatteryTray.exe.old`, the new one is put in its place and started with `--updated`,
  and the next start deletes the `.old` file.

So every release needs the setup and the bare `BatteryTray.exe` attached. The workflow
does that.

## Releases

Every push and pull request runs the GitHub Actions workflow
([`.github/workflows/release.yml`](.github/workflows/release.yml)). It builds, runs the
tests, and keeps these as workflow artifacts:

- `BatteryTray-<version>-portable.zip`: exe, README and the `lang` folder
- `BatteryTray-<version>-setup.exe`
- `BatteryTray.exe`
- `hid-probe.exe`

It also checks that the `dev` build compiles. To publish a release, raise `version` in `Cargo.toml`, commit, and push a matching tag.
The workflow attaches these files to a GitHub release:

```powershell
git tag v1.1.0
git push origin v1.1.0
```

## Settings and data

| What | Where |
| --- | --- |
| Pinned and hidden devices | `HKCU\Software\BatteryTray`, values `Pinned` and `Hidden` (names, one per line) |
| Alert levels | `HKCU\Software\BatteryTray`, value `AlertLevels`: `name<TAB>level` lines, 0 = off; devices left out use 20% |
| Fully-charged notification | `HKCU\Software\BatteryTray`, value `FullAlerts` (names, one per line) |
| Notification identity | `HKCU\Software\Classes\AppUserModelId\BatteryTray` (name, icon `%LOCALAPPDATA%\BatteryTray\app.png`). Windows only shows notifications of an app ID that a Start menu shortcut carries: the installer's shortcut has it, a portable copy creates `Battery Tray.lnk` itself (or `Battery Tray (portable).lnk` next to an installed copy's), marked by a `.portable` file. |
| Tray icon style | `HKCU\Software\BatteryTray`, value `TrayStyles` (`name<TAB>number` or `name<TAB>ring` per device); `TrayStyle` (from before it was per device) is the default |
| Start with Windows | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `BatteryTray` |
| Battery history | `%LOCALAPPDATA%\BatteryTray\history.tsv`: `time<TAB>device<TAB>level<TAB>charging`, 7 days |
