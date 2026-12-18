# Battery Tray

See the battery level of your wireless mouse, headset and game controller right in the
Windows 11 taskbar, in the same style as Windows' own icons.

<p>
  <img src="docs/flyout.png" alt="Battery flyout listing a mouse, a headset and a game controller with their levels" width="270">
  <img src="docs/details.png" alt="Device details with the battery level, time left and a graph of today's battery" width="270">
  <img src="docs/settings.png" alt="Settings page with per-device visibility and notifications, tray icon style, Start with Windows and updates" width="270">
</p>

## Download

Get it from the [latest release](../../releases/latest):

- **`BatteryTray-<version>-setup.exe`**: installs Battery Tray for your user account (no
  administrator rights needed), adds it to the Start menu, and can start it with
  Windows. Uninstall it from **Settings → Apps → Installed apps**.
- **`BatteryTray-<version>-portable.zip`**: nothing to install. Extract the zip anywhere
  (for example a USB stick) and run `BatteryTray.exe`.

Battery Tray needs Windows 10 version 1809 or later and looks best on Windows 11.

Windows SmartScreen may warn you the first time, because the app isn't signed. Choose
**More info → Run anyway**.

## Supported devices

| Device | Notes |
| --- | --- |
| Logitech G305 | On its LIGHTSPEED receiver |
| Other Logitech LIGHTSPEED mice and keyboards (for example PRO X Superlight 2, G502 X, G309, G Pro Wireless) | On their LIGHTSPEED receiver; named by what the device reports. **New**, not yet tested with these devices |
| Logitech PRO X 2 LIGHTSPEED headset | On its LIGHTSPEED receiver; shows when it is charging. **New**, not yet tested with a real headset |
| SteelSeries Arctis Nova 7X Gen 2 | On its USB dongle; shows when it is charging |
| SteelSeries Aerox 3 Wireless (also the FaZe Clan and CS2 Dragon Lore editions) | On its 2.4 GHz dongle or the USB cable, in steps of 5 %; shows when it is charging. **New**, not yet tested with a real mouse; Bluetooth mode shows through Windows if it reports a level |
| Bluetooth devices that report their battery to Windows | Appear automatically, e.g. the Xbox Wireless Controller |
| Valve Steam Controller (2026) | On its Steam Controller Puck receiver or the USB cable; shows when it is charging. The level updates about once a minute |
| Valve Steam Controller (original, 2015) | **Experimental**, not yet tested with a real controller |

**My device isn't listed.** Many devices can be added. Open an
[issue](../../issues) with the device's name. If you can, run `hid-probe.exe` (attached
to every release, see [its instructions](tools/hid-probe/README.md)) and attach the
`hid-probe.txt` it saves. Developers will find what they need in
[DEVELOPMENT.md](DEVELOPMENT.md).

Some devices don't report their battery to any app, so Battery Tray can't show them
either. Logitech mice on the basic "Wireless Receiver" (for example the M185) are one
example.

## Using Battery Tray

**Tray icon.** Each icon shows a device outline with its battery percentage, in your
Windows accent colour. The number turns yellow at 20% and red at 10%, and a lightning
bolt means the device is charging. Windows puts new tray icons in the overflow menu (^).
To keep one on the taskbar, turn it on under **Settings → Personalization → Taskbar →
Other system tray icons**.
You can draw your own device icons as SVG files; see [icons/README.md](icons/README.md).

**Flyout.** Click the tray icon to see all your devices:

- **Pin a device**: click the pin beside its percentage (it shows when you point at the
  device) or the pin at the top of its battery view to give it its own tray icon. With nothing pinned, one icon
  shows the device with the lowest battery. When a pinned mouse, headset or keyboard
  disconnects, its icon stays, dimmed with a ✕; other devices' icons go away until they
  are back. Settings can change this per device.
- **Time left**: devices show an estimate such as "About 9 h left" or "Full in 40 min"
  once they've been in use for a while.
- **Battery history**: clicking a device opens its battery view with a graph of today; ‹ › step through the past week day by day. Switch to **7 days** to see the whole week, and click a day to see it on its own. Point at the graph to see the time and battery level at that moment. Charging shows in green, and times when the device was disconnected are greyed out.
- **Disconnected devices** stay listed as **Not connected**, with their last battery level greyed out.
- **Refresh** (↻) reads all devices again. Battery Tray also updates by itself every 15
  seconds and as soon as a device connects or disconnects.

**Right-click the tray icon** for Refresh, Settings and Quit.

**Settings** (the gear button):

- **Per device** (only devices that have reported a battery level on this PC are
  listed; ones you don't own never appear):
  - **Show**: turn off to hide a device you don't care about.
  - **Settings** (click to open; the ⚙ button on a device's details page opens it
    directly). Two groups:
    - *Notifications*
    - **Low battery**: the level that triggers a notification (off, or 10–50%; default
      20%). A second one comes at half that level. **Remind me in 30 min** on the
      notification snoozes it; it goes away by itself once the device is charging.
    - **When fully charged**: a notification when the device reaches 100% while
      charging, so you know when to unplug it. Off by default.
    - *Settings*
    - **Pin to tray**: gives the device its own tray icon, the same as its pin in the
      main view.
    - **Tray icon**: **Number** writes the percentage inside the device outline;
      **Ring** draws the device inside a ring that fills up with the battery level
      (yellow and red when low). Each device has its own; Number by default.
    - **Keep tray icon when disconnected**: a pinned device's tray icon stays, dimmed
      with a ✕, while the device is off or out of range. Turn it off to hide the icon
      until the device is back. On by default for mice, headsets and keyboards, off for
      controllers and other devices.
    - **Remove device**: forgets the device, its settings and its battery history,
      after you confirm. It comes back, with default settings, the next time it
      reports a battery level.
- While a device charges, its tray icon's ⚡ (or its ring) slowly pulses, unless
  animation effects are turned off in Windows (**Settings → Accessibility → Visual
  effects**).
- **Start with Windows.**
- **Updates**: shows your version. **Check for updates** looks for a newer release on
  GitHub, and **Update** installs it and restarts Battery Tray. It only checks when you
  press the button.

**Keyboard and screen readers.** Everything works with the keyboard: Tab or the arrow
keys move between controls, Enter or Space activates them, and Esc goes back or closes.
Narrator, NVDA and JAWS read every control.

**Language.** Battery Tray uses your Windows display language when it knows it: English,
Czech, Chinese (Simplified), Spanish, French or German. To add or correct a language,
see [Translations](DEVELOPMENT.md#translations).

**Power use.** Battery Tray runs in Windows' efficiency mode, stops checking devices
while your PC is locked or the screen is off (and checks right away when you're back),
and checks less often when **Energy saver** is on.

## Privacy

Battery Tray works offline. It connects to the internet only when you press **Check for
updates** or **Update**, and then only to GitHub. Your settings stay in the Windows
registry (`HKEY_CURRENT_USER\Software\BatteryTray`). Battery history stays on your PC
for 7 days in `%LOCALAPPDATA%\BatteryTray`.

## Uninstall

- **Installed**: **Settings → Apps → Installed apps → Battery Tray → Uninstall**.
- **Portable**: turn off **Start with Windows** in Battery Tray's settings if you turned
  it on, quit it (right-click the tray icon → Quit), then delete the folder.

Both keep your settings and history in case you reinstall. To remove them too, delete the
`HKEY_CURRENT_USER\Software\BatteryTray` registry key and the
`%LOCALAPPDATA%\BatteryTray` folder.
