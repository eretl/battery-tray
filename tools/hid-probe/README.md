# hid-probe

A small command-line tool for adding a new device to Battery Tray. It lists HID devices,
records what they send, and can send a device a command and show its answer. Most
battery-powered USB dongles (mice, headsets, controllers) are HID devices.

It's separate from Battery Tray and doesn't change any settings. Reading is harmless;
`--send` writes to the device (see [Sending a command](#sending-a-command)).

## Get it

- **Download**: `hid-probe.exe` is attached to every
  [release](https://github.com/eretl/battery-tray/releases/latest).
- **Build**: from the repository root,

  ```powershell
  cargo build --release --manifest-path tools/hid-probe/Cargo.toml
  ```

  The exe is `tools/hid-probe/target/release/hid-probe.exe`.

## Use it

Every run prints its result and saves it to `hid-probe.txt` in the current folder
(`--out <file>` picks another name). Attach that file when you ask for a new device in an
[issue](https://github.com/eretl/battery-tray/issues).

### 1. Find your device

```powershell
hid-probe
```

(Double-clicking the exe does the same and keeps the window open.) It lists every HID
device by vendor and product ID, with its collections, then every other USB device and
the paired Bluetooth devices (below). First the HID devices:

```
1038:229E  SteelSeries Arctis Nova 7X Gen 2
    interface  3  usage page FFC0 usage 0001  <- vendor-specific
    interface  4  usage page 000C usage 0001
    interface  5  usage page FF00 usage 0001  <- vendor-specific
046D:C542  Logitech Wireless Receiver
    interface  0  usage page 0001 usage 0000
    interface  0  usage page 0001 usage 0002
```

A **vendor-specific** collection (usage page FF00 or higher) is where a device talks to
its maker's software, and that's where the battery level usually is. A device with only
standard collections (keyboard, mouse, consumer controls), like the C542 receiver above,
usually can't report its battery to the PC.

Then every USB device Windows has, with its product name and device class. A device
marked `HID` has collections in the list above. One without them (a webcam, or a dongle
with its own driver) can't be probed further, but its IDs still help in an issue:

```
046D:0892  HD Pro Webcam C920  [USB]
046D:C53F  USB Receiver (LIGHTSPEED Receiver)  [USB]  <- HID: collections above
```

Last, the paired Bluetooth devices, with the battery level Windows knows. Those with a
level already show in Battery Tray. They're listed while Bluetooth is off too, with the
last level Windows knew:

```
Xbox Wireless Controller  (LE)  connected  battery 82%
JBL Flip Essential 2  (Classic)  not connected  no battery level from Windows
```

Unplug the device and run it again if you're not sure which entry is yours. Device
Manager also shows the IDs: the device's Properties → Details → Hardware Ids
(`VID_1038&PID_229E`).

### 2. Record what it sends

```powershell
hid-probe 1038:229E
```

It numbers the device's collections and records their input reports for 10 seconds
(`--seconds 30` for longer). Many devices send their battery level by themselves, so
**during the recording**: use the device, switch it off and on, plug in or unplug the
charging cable.

```
Collections:
[0] 1038:229E interface  3  usage page FFC0 usage 0001  "SteelSeries" "Arctis Nova 7X Gen 2"  <- vendor-specific
[1] 1038:229E interface  4  usage page 000C usage 0001  "SteelSeries" "Arctis Nova 7X Gen 2"
[2] 1038:229E interface  5  usage page FF00 usage 0001  "SteelSeries" "Arctis Nova 7X Gen 2"  <- vendor-specific

Input reports over 10 s (first 6 of each kind, up to 64 bytes):
[0]  64 bytes: B0 03 63 01 64 00 00 …

Counts:
[0] report B0, byte 2 = 63: 1
```

Each line is one report from collection `[N]`, in hexadecimal. The first byte is the
report ID. Look for a byte that matches the battery level the maker's software shows
(`63` hex = 99 %), or one that changes when you plug in the charger.

Collections marked "can't open: in use by Windows" are keyboards and mice, which Windows
keeps to itself; they never carry the battery level anyway.

### Sending a command

Some devices only answer when asked. If the device's protocol is known (from its maker,
another open-source project, or a USB capture of the maker's software), send the
question and see the answer:

```powershell
hid-probe 1038:229E --send 0 00 B0
```

This writes the bytes `00 B0` (report ID 00, command B0) to collection `[0]`, then records
the replies. Windows needs a collection's exact report length, so shorter commands are
padded with `00` until a length works. Bytes can be written `00 B0` or `00B0`.

**Only send commands you know.** Unknown commands can change device settings or, on some
devices, start a firmware update mode.

To read a feature report (another way some devices give their state):

```powershell
hid-probe 1038:229E --feature 0 06
```

## From a probe to Battery Tray

With the vendor ID, product ID, the collection (interface, usage page, usage) and the
report that holds the battery level, the device becomes a `HidSpec` entry in Battery
Tray. See [Adding a device](../../DEVELOPMENT.md#adding-a-device) in DEVELOPMENT.md.

Examples from the devices Battery Tray supports:

| Device | Collection | How the battery is read |
| --- | --- | --- |
| Arctis Nova 7X Gen 2 (`1038:229E`) | interface 3, page FFC0 | Send `00 B0`; the reply is `B0 ?? <level> <status>`, status 1 = charging, 3 = on battery, 0 = off. |
| Logitech G305 (`046D:C53F`) | interface 2, page FF00, usage 02 | HID++ 2.0: look up the Battery Level Status feature (`1000`) with `11 01 00 0A 10 00`, then ask that feature for the level. |
