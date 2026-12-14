# Battery Tray

A small Windows 11 tray app that shows the battery level of wireless mice, headsets and
Bluetooth devices: a single standalone `.exe` (about 500 KB) with no installer and no
runtime to install.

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
  icons, light/dark mode and accent colour), with keyboard navigation.
- **Settings** (gear button):
  - Start with Windows.
  - Low-battery notifications per device, at 20% and 10%.
  - Hide devices you don't care about.
- **Updates quickly**: every 15 seconds, and about 1.5 seconds after a device connects or
  disconnects.
- **Languages**: English, Czech, Chinese (Simplified), Spanish, French and German, chosen
  from the Windows display language.

## Supported devices

| Device | How it is read |
| --- | --- |
| Logitech G305 (LIGHTSPEED receiver) | HID++ 2.0 battery feature |
| SteelSeries Arctis Nova 7X Gen 2 | Headset status report over its USB dongle |
| Bluetooth devices that report battery (e.g. Xbox Wireless Controller) | Bluetooth LE Battery Service, falling back to the level Windows reports |

Other Logitech LIGHTSPEED devices and Bluetooth devices will probably work; other
SteelSeries headsets need their own report format.

## Install

1. Download `BatteryTray.exe` from the [latest release](../../releases/latest).
2. Run it. To start it automatically, turn on **Start with Windows** in its settings.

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
| `--flyout`, `--keyboard`, `--settings` | Open the flyout (with keyboard focus, or on the settings page) at startup. |
| `--test-alert` | Pretend the first device is at 9% to show a low-battery notification. |
| `--render-test <dir>` | Write the tray icons as raw RGBA files to `<dir>`. |

Setting `BATTERY_TRAY_LANG` to `en`, `cs`, `zh`, `es`, `fr` or `de` overrides the language.

## Releases

Pushing a tag such as `v1.0.0` makes the GitHub Actions workflow build the exe and attach
it to a GitHub release. Every push and pull request is also built, and the exe is kept as
a workflow artifact.

```powershell
git tag v1.0.0
git push origin v1.0.0
```

## Settings storage

Settings are stored in `HKEY_CURRENT_USER\Software\BatteryTray` (`Pinned`, `Hidden`,
`NoAlerts`). Start with Windows uses the `BatteryTray` value under
`HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`.
