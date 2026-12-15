# Device icons

The tray icon of each kind of device, as SVG files. They are built into the exe; you
don't need this folder to run the app.

| File | Used for |
|---|---|
| `mouse.svg` | Mice |
| `headset.svg` | Headsets |
| `gamepad.svg` | Game controllers |
| `keyboard.svg` | Keyboards |
| `battery.svg` | Other devices (Bluetooth), and the tray icon when nothing is connected |

## Your own icons

Make a folder called `icons` next to `BatteryTray.exe` and put SVG files in it:

- `<kind>.svg` (for example `mouse.svg`) replaces that kind's icon.
- `<device name>.svg` (for example `Arctis Nova 7X Gen 2.svg`, the name as the flyout
  shows it; `\ / : * ? " < > |` become `_`) is used for that one device.

Restart the app to load changed files. A file that can't be read or parsed is ignored,
and the built-in icon is used.

## Format

The icons are monochrome: every shape is drawn in the taskbar's text colour (white or
black, following the taskbar's theme), so colours in the file only matter inside masks.
Draw on a square `viewBox` (the built-in icons use `0 0 16 16`); the icon is scaled to
16, 20, 24 or 32 pixels, depending on the display scale.

The app reads a small part of SVG, enough for icons made in Inkscape or by hand:

- Elements: `svg`, `g`, `defs`, `mask`, `rect` (with `rx`/`ry`), `circle`, `ellipse`,
  `line`, `polyline`, `polygon` and `path` (all commands, arcs included).
- Attributes: `fill`, `fill-rule`, `stroke`, `stroke-width`, `opacity`, `mask`,
  `display="none"`, and the same properties in a `style` attribute.
- Not supported: transforms, text, gradients, images, clip paths, CSS stylesheets. Convert
  text and transformed objects to plain paths before saving (in Inkscape: *Path → Object
  to Path*, then *Save as → Plain SVG*).

Battery Tray also reads these markers:

| Marker | Meaning |
|---|---|
| `<rect id="number" …>` (in `defs`) | The box the battery percentage is written into. Without it no number is shown. |
| `<rect id="number-charging" …>` (in `defs`) | The box while charging, if it differs. |
| `class="idle"` | Drawn only when the device isn't charging. |
| `class="charging"` | Drawn only while it charges (usually a ⚡ that replaces part of the outline). These parts pulse slowly in the tray. |
| `class="number"` | Drawn only in the **Number** tray style. |
| `class="ring"` | Drawn only inside the **Ring** style's ring, where the icon is about 10 px: a filled silhouette with cut-out details reads better there than an outline. Without `ring` elements, the outline is used. |
| `class="inset"` on a black `rect` in a mask | The inner edge of an outline, drawn one line width inside the shape. The app redraws it with the line width rounded to whole pixels, so outlines stay sharp at every size. |
| `class="outset"` on a black `rect` in a mask | A gap one line width around something, like the ring around the charging badge; also rounded to whole pixels. |
| `data-line` on `svg` | That line width, in `viewBox` units (default 1). |
| `data-glyph` on `svg` | The Segoe Fluent Icons code point shown in the flyout for this device (for example `E962`, a mouse). |

The outlines are made with a mask: the shape is filled, and the mask removes the shape
again shrunk by one line width. Look at `gamepad.svg`: three rounded rectangles are
filled and outlined together, so where they overlap there is no line.
