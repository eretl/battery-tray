//! Device icons, loaded from SVG files (`icons/<name>.svg`) instead of being drawn in code.
//!
//! The files in the repository's `icons` folder are built into the exe. An `icons` folder
//! next to the exe can replace them, or add an icon for one device: `<device name>.svg`
//! is looked up before `<kind>.svg`. See `icons/README.md` for the format.
//!
//! The icons are monochrome: every fill and stroke is drawn in the taskbar's text colour,
//! so only shapes matter. A small SVG subset is supported: `svg` (viewBox), `g`, `defs`,
//! `mask` (luminance), `rect` (rx/ry), `circle`, `ellipse`, `line`, `polyline`,
//! `polygon`, `path` (all commands), with `fill`, `fill-rule`, `stroke`, `stroke-width`,
//! `opacity` and `mask`. Elements with the class `idle` or `charging` are only drawn in
//! that state; `class="number"` elements only in the number style and `class="ring"` ones
//! only inside the ring style's ring (a simpler, filled drawing); rectangles with the class `inset` (the inner edge of an outline) or
//! `outset` (a gap around a badge) are snapped to whole pixels; the rectangles with the ids `number` and `number-charging` (in `defs`) are where
//! the battery percentage goes; `data-glyph` on the `svg` element is the Segoe Fluent
//! Icons code point used in the flyout.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::devices::Kind;

const BUILTIN: &[(&str, &str)] = &[
    ("mouse", include_str!("../icons/mouse.svg")),
    ("headset", include_str!("../icons/headset.svg")),
    ("gamepad", include_str!("../icons/gamepad.svg")),
    ("keyboard", include_str!("../icons/keyboard.svg")),
    ("battery", include_str!("../icons/battery.svg")),
];

/// File name (without `.svg`) of a kind's icon. `None`: the automatic tray icon when no
/// device is connected.
pub fn kind_file(kind: Option<Kind>) -> &'static str {
    match kind {
        Some(Kind::Mouse) => "mouse",
        Some(Kind::Headset) => "headset",
        Some(Kind::Gamepad) => "gamepad",
        Some(Kind::Keyboard) => "keyboard",
        Some(Kind::Bluetooth) | None => "battery",
    }
}

/// A parsed icon.
pub struct Icon {
    root: Node,
    /// viewBox: min x, min y, width, height.
    view: [f32; 4],
    number: Option<[f32; 4]>,
    number_charging: Option<[f32; 4]>,
    pub glyph: Option<char>,
    /// Has `class="ring"` elements: a simpler drawing for inside the ring.
    has_ring: bool,
}

/// The icon for a device: `icons/<name>.svg` next to the exe, then the kind's file next to
/// the exe, then the built-in kind file.
pub fn get(kind: Option<Kind>, name: Option<&str>) -> Arc<Icon> {
    // Resolved lookups, by kind then device name: found again without allocating (this
    // runs for every device row of every frame).
    static RESOLVED: OnceLock<Mutex<HashMap<Option<Kind>, HashMap<String, Arc<Icon>>>>> = OnceLock::new();
    let resolved = RESOLVED.get_or_init(Default::default);
    if let Some(icon) = resolved.lock().unwrap_or_else(|e| e.into_inner()).get(&kind).and_then(|m| m.get(name.unwrap_or(""))) {
        return icon.clone();
    }
    let icon = resolve(kind, name);
    let mut r = resolved.lock().unwrap_or_else(|e| e.into_inner());
    r.entry(kind).or_default().insert(name.unwrap_or("").to_string(), icon.clone());
    icon
}

/// Finds the icon file for a device (by name, then kind, then built in), parsing each file
/// once.
fn resolve(kind: Option<Kind>, name: Option<&str>) -> Arc<Icon> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<Icon>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let load = |file: &str, builtin: bool| -> Option<Arc<Icon>> {
        let key = format!("{}{file}", if builtin { "*" } else { "" });
        let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
        c.entry(key)
            .or_insert_with(|| {
                let text = if builtin {
                    BUILTIN.iter().find(|(n, _)| *n == file).map(|(_, t)| t.to_string())
                } else {
                    let dir = std::env::current_exe().ok()?.parent()?.join("icons");
                    std::fs::read_to_string(dir.join(format!("{file}.svg"))).ok()
                };
                text.and_then(|t| Icon::parse(&t)).map(Arc::new)
            })
            .clone()
    };
    let kind_file = kind_file(kind);
    name.map(file_name)
        .and_then(|n| load(&n, false))
        .or_else(|| load(kind_file, false))
        .or_else(|| load(kind_file, true))
        .or_else(|| load("battery", true))
        .expect("built-in icons parse (tested)")
}

/// A device name as a file name: characters Windows doesn't allow become `_`.
pub fn file_name(name: &str) -> String {
    name.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { '_' } else { c }).collect()
}

impl Icon {
    pub fn parse(text: &str) -> Option<Icon> {
        let root = parse_xml(text)?;
        if root.name != "svg" {
            return None;
        }
        let view = root
            .attr("viewBox")
            .map(numbers)
            .filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0)
            .map(|v| [v[0], v[1], v[2], v[3]])
            .or_else(|| {
                let w = root.attr("width").and_then(|w| numbers(w).first().copied())?;
                let h = root.attr("height").and_then(|h| numbers(h).first().copied())?;
                Some([0.0, 0.0, w, h])
            })?;
        let rect = |id: &str| {
            let n = root.find_id(id)?;
            Some([n.num("x", 0.0), n.num("y", 0.0), n.num("width", 0.0), n.num("height", 0.0)])
        };
        let glyph = root.attr("data-glyph").and_then(|g| u32::from_str_radix(g.trim().trim_start_matches("U+"), 16).ok()).and_then(char::from_u32);
        fn any_class(n: &Node, c: &str) -> bool {
            n.attr("class").is_some_and(|v| v.split_whitespace().any(|t| t == c)) || n.children.iter().any(|k| any_class(k, c))
        }
        let has_ring = any_class(&root, "ring");
        Some(Icon { number: rect("number"), number_charging: rect("number-charging"), glyph, view, has_ring, root })
    }

    /// Where the percentage goes, in pixels of an `n`×`n` icon.
    pub fn number_box(&self, n: usize, charging: bool) -> Option<[f32; 4]> {
        let r = if charging { self.number_charging.or(self.number) } else { self.number }?;
        let (s, ox, oy) = self.transform(n);
        Some([(r[0] - ox) * s, (r[1] - oy) * s, r[2] * s, r[3] * s])
    }

    fn transform(&self, n: usize) -> (f32, f32, f32) {
        (n as f32 / self.view[2].max(self.view[3]), self.view[0], self.view[1])
    }

    /// Coverage (0..=1) of the icon's shapes, row by row, on an `n`×`n` grid.
    #[cfg(test)]
    pub fn render(&self, n: usize, charging: bool) -> Vec<f32> {
        self.draw(n, charging, false, false)
    }

    /// Like `render`, with the charging-only parts (`class="charging"`: the ⚡, and the
    /// cuts made for it) shown at `amount` (0..=1), for the charging pulse.
    /// `ring`: the drawing for inside the ring (`class="ring"` instead of `class="number"`
    /// elements, if the icon has any).
    pub fn render_pulse(&self, n: usize, charging: bool, amount: f32, ring: bool) -> Vec<f32> {
        let full = self.draw(n, charging, false, ring);
        if !charging || amount >= 1.0 {
            return full;
        }
        let base = self.draw(n, charging, true, ring);
        base.iter().zip(&full).map(|(b, f)| b + (f - b) * amount.max(0.0)).collect()
    }

    fn draw(&self, n: usize, charging: bool, skip_charging: bool, ring: bool) -> Vec<f32> {
        let (s, ox, oy) = self.transform(n);
        let ring = ring && self.has_ring;
        let ctx = Ctx { n, s, ox, oy, charging, skip_charging, ring, root: &self.root, drawn: Default::default(), masks: Default::default() };
        ctx.node(&self.root, &Style::default(), false, 0).a
    }
}

// ------------------------------------------------------------------ XML ---

#[derive(Debug, Default)]
struct Node {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Node>,
}

impl Node {
    fn attr(&self, k: &str) -> Option<&str> {
        // `style="fill:none;stroke-width:2"` counts too, and wins (as in SVG).
        if let Some(style) = self.attrs.iter().find(|(n, _)| n == "style").map(|(_, v)| v.as_str()) {
            for decl in style.split(';') {
                if let Some((n, v)) = decl.split_once(':') {
                    if n.trim() == k {
                        return Some(v.trim());
                    }
                }
            }
        }
        self.attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }
    fn num(&self, k: &str, default: f32) -> f32 {
        self.attr(k).and_then(|v| numbers(v).first().copied()).unwrap_or(default)
    }
    fn find_id(&self, id: &str) -> Option<&Node> {
        if self.attr("id") == Some(id) {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find_id(id))
    }
}

/// Minimal XML: elements and attributes; text, comments, `<?…?>` and `<!…>` are skipped.
/// Deepest element nesting accepted in an icon file. Real icons use 3–4 levels; the limit
/// keeps a hostile file from overflowing the stack in the recursive walks (find_id,
/// drawing, drop).
const MAX_DEPTH: usize = 32;
/// Most elements drawn for one icon, masks counted each time they are used: a mask can
/// contain an element using that same mask, which would otherwise recurse forever.
const MAX_DRAWN: u32 = 4096;

fn parse_xml(text: &str) -> Option<Node> {
    let mut stack: Vec<Node> = vec![Node::default()];
    let mut rest = text;
    while let Some(lt) = rest.find('<') {
        rest = &rest[lt..];
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = &r[r.find("-->")? + 3..];
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") {
            rest = &rest[rest.find('>')? + 1..];
            continue;
        }
        let end = tag_end(rest)?;
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            let node = stack.pop()?;
            if node.name != name.trim() {
                return None;
            }
            stack.last_mut()?.children.push(node);
            continue;
        }
        let self_closing = tag.ends_with('/');
        let tag = tag.trim_end_matches('/');
        let name_end = tag.find(|c: char| c.is_whitespace()).unwrap_or(tag.len());
        let mut node = Node { name: tag[..name_end].to_string(), ..Default::default() };
        let mut a = &tag[name_end..];
        loop {
            a = a.trim_start();
            let Some(eq) = a.find('=') else { break };
            let key = a[..eq].trim().to_string();
            let v = a[eq + 1..].trim_start();
            let q = v.chars().next()?;
            if q != '"' && q != '\'' {
                return None;
            }
            let close = v[1..].find(q)? + 1;
            node.attrs.push((key, unescape(&v[1..close])));
            a = &v[close + 1..];
        }
        if self_closing {
            stack.last_mut()?.children.push(node);
        } else {
            if stack.len() > MAX_DEPTH {
                return None;
            }
            stack.push(node);
        }
    }
    if stack.len() != 1 {
        return None;
    }
    stack.pop()?.children.into_iter().next()
}

/// Index of the `>` closing a tag, skipping quoted attribute values.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// All numbers in a string ("0 0 16 16", "1.5.5", "-1e-2,3").
fn numbers(s: &str) -> Vec<f32> {
    let mut p = PathLexer { s: s.as_bytes(), i: 0 };
    let mut out = Vec::new();
    while let Some(v) = p.number() {
        out.push(v);
    }
    out
}

// ------------------------------------------------------------- geometry ---

type Pt = (f32, f32);

/// Outlines of one element, in icon pixels: closed contours to fill, open or closed
/// polylines to stroke.
#[derive(Default)]
struct Shape {
    subpaths: Vec<(Vec<Pt>, bool)>, // points, closed
}

struct PathLexer<'a> {
    s: &'a [u8],
    i: usize,
}

impl PathLexer<'_> {
    fn skip(&mut self) {
        while self.i < self.s.len() && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',') {
            self.i += 1;
        }
    }
    fn number(&mut self) -> Option<f32> {
        self.skip();
        let start = self.i;
        let s = self.s;
        let mut i = self.i;
        if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
            i += 1;
        }
        let mut digits = false;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
            digits = true;
        }
        if i < s.len() && s[i] == b'.' {
            i += 1;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
                digits = true;
            }
        }
        if !digits {
            return None;
        }
        if i < s.len() && (s[i] == b'e' || s[i] == b'E') {
            let mut j = i + 1;
            if j < s.len() && (s[j] == b'+' || s[j] == b'-') {
                j += 1;
            }
            if j < s.len() && s[j].is_ascii_digit() {
                while j < s.len() && s[j].is_ascii_digit() {
                    j += 1;
                }
                i = j;
            }
        }
        self.i = i;
        std::str::from_utf8(&s[start..i]).ok()?.parse().ok()
    }
    /// Arc flags are single digits that may be written without separators ("a1 1 0 011 1").
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c == b'0' || c == b'1' {
            self.i += 1;
            Some(c == b'1')
        } else {
            None
        }
    }
    fn command(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() && c != b'e' && c != b'E' {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }
}

const CURVE_STEPS: usize = 16;

/// SVG path data to subpaths (in user units).
fn path(d: &str) -> Vec<(Vec<Pt>, bool)> {
    let mut lx = PathLexer { s: d.as_bytes(), i: 0 };
    let mut out: Vec<(Vec<Pt>, bool)> = Vec::new();
    let mut cur: Vec<Pt> = Vec::new();
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let mut start = (0.0, 0.0);
    let mut last_ctrl: Option<(u8, Pt)> = None; // for S/T reflection
    let mut cmd = 0u8;
    let flush = |cur: &mut Vec<Pt>, out: &mut Vec<(Vec<Pt>, bool)>, closed: bool| {
        if cur.len() > 1 {
            out.push((std::mem::take(cur), closed));
        } else {
            cur.clear();
        }
    };
    loop {
        if let Some(c) = lx.command() {
            cmd = c;
        } else if cmd == 0 || lx.i >= lx.s.len() {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        let (bx, by) = if rel { (x, y) } else { (0.0, 0.0) };
        let before = lx.i;
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let (Some(nx), Some(ny)) = (lx.number(), lx.number()) else { break };
                flush(&mut cur, &mut out, false);
                (x, y) = (bx + nx, by + ny);
                start = (x, y);
                cur.push((x, y));
                cmd = if rel { b'l' } else { b'L' }; // further pairs are lines
                last_ctrl = None;
            }
            b'L' => {
                let (Some(nx), Some(ny)) = (lx.number(), lx.number()) else { break };
                (x, y) = (bx + nx, by + ny);
                cur.push((x, y));
                last_ctrl = None;
            }
            b'H' => {
                let Some(nx) = lx.number() else { break };
                x = bx + nx;
                cur.push((x, y));
                last_ctrl = None;
            }
            b'V' => {
                let Some(ny) = lx.number() else { break };
                y = by + ny;
                cur.push((x, y));
                last_ctrl = None;
            }
            b'Z' => {
                if !cur.is_empty() {
                    flush(&mut cur, &mut out, true);
                }
                (x, y) = start;
                cur.push((x, y));
                last_ctrl = None;
                cmd = 0; // Z takes no numbers; a following number is an error
                if lx.command().map(|c| { lx.i -= 1; c }).is_none() {
                    break;
                }
                continue;
            }
            b'C' | b'S' => {
                let c1 = if cmd.to_ascii_uppercase() == b'C' {
                    let (Some(a), Some(b)) = (lx.number(), lx.number()) else { break };
                    (bx + a, by + b)
                } else {
                    match last_ctrl {
                        Some((b'C', (px, py))) => (2.0 * x - px, 2.0 * y - py),
                        _ => (x, y),
                    }
                };
                let (Some(a), Some(b), Some(c), Some(d)) = (lx.number(), lx.number(), lx.number(), lx.number()) else { break };
                let (c2, p) = ((bx + a, by + b), (bx + c, by + d));
                let p0 = (x, y);
                for k in 1..=CURVE_STEPS {
                    let t = k as f32 / CURVE_STEPS as f32;
                    let u = 1.0 - t;
                    let f = |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
                    cur.push((f(p0.0, c1.0, c2.0, p.0), f(p0.1, c1.1, c2.1, p.1)));
                }
                (x, y) = p;
                last_ctrl = Some((b'C', c2));
            }
            b'Q' | b'T' => {
                let c1 = if cmd.to_ascii_uppercase() == b'Q' {
                    let (Some(a), Some(b)) = (lx.number(), lx.number()) else { break };
                    (bx + a, by + b)
                } else {
                    match last_ctrl {
                        Some((b'Q', (px, py))) => (2.0 * x - px, 2.0 * y - py),
                        _ => (x, y),
                    }
                };
                let (Some(c), Some(d)) = (lx.number(), lx.number()) else { break };
                let p = (bx + c, by + d);
                let p0 = (x, y);
                for k in 1..=CURVE_STEPS {
                    let t = k as f32 / CURVE_STEPS as f32;
                    let u = 1.0 - t;
                    let f = |a: f32, b: f32, c: f32| u * u * a + 2.0 * u * t * b + t * t * c;
                    cur.push((f(p0.0, c1.0, p.0), f(p0.1, c1.1, p.1)));
                }
                (x, y) = p;
                last_ctrl = Some((b'Q', c1));
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rot)) = (lx.number(), lx.number(), lx.number()) else { break };
                let (Some(large), Some(sweep)) = (lx.flag(), lx.flag()) else { break };
                let (Some(a), Some(b)) = (lx.number(), lx.number()) else { break };
                let p = (bx + a, by + b);
                arc(&mut cur, (x, y), p, rx.abs(), ry.abs(), rot, large, sweep);
                (x, y) = p;
                last_ctrl = None;
            }
            _ => break,
        }
        if lx.i == before {
            break; // no progress: malformed data
        }
    }
    flush(&mut cur, &mut out, false);
    out
}

/// Elliptical arc from `p0` to `p1` (SVG endpoint parameterisation), appended to `pts`.
#[allow(clippy::too_many_arguments)]
fn arc(pts: &mut Vec<Pt>, p0: Pt, p1: Pt, mut rx: f32, mut ry: f32, rot_deg: f32, large: bool, sweep: bool) {
    if rx == 0.0 || ry == 0.0 || p0 == p1 {
        pts.push(p1);
        return;
    }
    let phi = rot_deg.to_radians();
    let (sin, cos) = phi.sin_cos();
    let (dx, dy) = ((p0.0 - p1.0) / 2.0, (p0.1 - p1.1) / 2.0);
    let x1 = cos * dx + sin * dy;
    let y1 = -sin * dx + cos * dy;
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1.0 {
        let k = lambda.sqrt();
        rx *= k;
        ry *= k;
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut co = (num / den).max(0.0).sqrt();
    if large == sweep {
        co = -co;
    }
    let cxp = co * rx * y1 / ry;
    let cyp = -co * ry * x1 / rx;
    let cx = cos * cxp - sin * cyp + (p0.0 + p1.0) / 2.0;
    let cy = sin * cxp + cos * cyp + (p0.1 + p1.1) / 2.0;
    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    let t1 = angle(1.0, 0.0, (x1 - cxp) / rx, (y1 - cyp) / ry);
    let mut dt = angle((x1 - cxp) / rx, (y1 - cyp) / ry, (-x1 - cxp) / rx, (-y1 - cyp) / ry);
    if !sweep && dt > 0.0 {
        dt -= std::f32::consts::TAU;
    } else if sweep && dt < 0.0 {
        dt += std::f32::consts::TAU;
    }
    let steps = ((dt.abs() / std::f32::consts::FRAC_PI_2) * 8.0).ceil().max(1.0) as usize;
    for k in 1..=steps {
        let t = t1 + dt * k as f32 / steps as f32;
        let (s, c) = t.sin_cos();
        pts.push((cx + rx * c * cos - ry * s * sin, cy + rx * c * sin + ry * s * cos));
    }
}

/// Ellipse (or circle) as a closed contour.
fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<Pt> {
    (0..64).map(|k| {
        let t = k as f32 / 64.0 * std::f32::consts::TAU;
        (cx + rx * t.cos(), cy + ry * t.sin())
    })
    .collect()
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) -> Vec<Pt> {
    let (rx, ry) = (rx.min(w / 2.0).max(0.0), ry.min(h / 2.0).max(0.0));
    if rx == 0.0 || ry == 0.0 {
        return vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    }
    let mut v = Vec::new();
    let corners = [(x + w - rx, y + ry, -90.0f32), (x + w - rx, y + h - ry, 0.0), (x + rx, y + h - ry, 90.0), (x + rx, y + ry, 180.0)];
    for (cx, cy, a0) in corners {
        for i in 0..=8 {
            let a = (a0 + 90.0 * i as f32 / 8.0).to_radians();
            v.push((cx + rx * a.cos(), cy + ry * a.sin()));
        }
    }
    v
}

/// An element's geometry in user units.
fn geometry(n: &Node) -> Shape {
    let mut s = Shape::default();
    let f = |k: &str| n.num(k, 0.0);
    let pts = |k: &str| -> Vec<Pt> {
        let v = n.attr(k).map(numbers).unwrap_or_default();
        v.chunks_exact(2).map(|p| (p[0], p[1])).collect()
    };
    match n.name.as_str() {
        "rect" => {
            let (w, h) = (f("width"), f("height"));
            if w > 0.0 && h > 0.0 {
                let rx = n.attr("rx").map(|_| f("rx"));
                let ry = n.attr("ry").map(|_| f("ry"));
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
                s.subpaths.push((rounded_rect(f("x"), f("y"), w, h, rx, ry), true));
            }
        }
        "circle" => s.subpaths.push((ellipse(f("cx"), f("cy"), f("r"), f("r")), true)),
        "ellipse" => s.subpaths.push((ellipse(f("cx"), f("cy"), f("rx"), f("ry")), true)),
        "line" => s.subpaths.push((vec![(f("x1"), f("y1")), (f("x2"), f("y2"))], false)),
        "polyline" => s.subpaths.push((pts("points"), false)),
        "polygon" => s.subpaths.push((pts("points"), true)),
        "path" => s.subpaths = n.attr("d").map(path).unwrap_or_default(),
        _ => {}
    }
    s
}

// ------------------------------------------------------------ rendering ---

/// Inherited presentation attributes.
#[derive(Clone)]
struct Style {
    fill: Paint,
    stroke: Paint,
    stroke_width: f32,
    evenodd: bool,
}

/// A paint, as its luminance (masks use it; normal drawing only checks it's not none).
#[derive(Clone, Copy, PartialEq)]
enum Paint {
    None,
    Lum(f32),
}

impl Default for Style {
    fn default() -> Self {
        Style { fill: Paint::Lum(0.0), stroke: Paint::None, stroke_width: 1.0, evenodd: false }
    }
}

fn paint(v: &str) -> Option<Paint> {
    let v = v.trim().to_ascii_lowercase();
    let rgb = match v.as_str() {
        "none" | "transparent" => return Some(Paint::None),
        "currentcolor" | "white" => (255, 255, 255),
        "black" => (0, 0, 0),
        _ => {
            let h = v.strip_prefix('#')?;
            let d = |s: &str| u8::from_str_radix(s, 16).ok();
            match h.len() {
                3 => (d(&h[0..1])? * 17, d(&h[1..2])? * 17, d(&h[2..3])? * 17),
                6 => (d(&h[0..2])?, d(&h[2..4])?, d(&h[4..6])?),
                _ => return None,
            }
        }
    };
    let l = (0.2126 * rgb.0 as f32 + 0.7152 * rgb.1 as f32 + 0.0722 * rgb.2 as f32) / 255.0;
    Some(Paint::Lum(l))
}

/// Premultiplied luminance and alpha per pixel. For drawing, only `a` matters.
struct Layer {
    v: Vec<f32>,
    a: Vec<f32>,
}

impl Layer {
    fn new(n: usize) -> Self {
        Layer { v: vec![0.0; n * n], a: vec![0.0; n * n] }
    }
    /// Source-over of `src` onto `self`.
    fn over(&mut self, src: &Layer) {
        for i in 0..self.a.len() {
            let k = 1.0 - src.a[i];
            self.v[i] = src.v[i] + self.v[i] * k;
            self.a[i] = src.a[i] + self.a[i] * k;
        }
    }
    fn scale(&mut self, by: &[f32]) {
        for i in 0..self.a.len() {
            self.v[i] *= by[i];
            self.a[i] *= by[i];
        }
    }
}

struct Ctx<'a> {
    n: usize,
    s: f32,
    ox: f32,
    oy: f32,
    charging: bool,
    /// Leave out `class="charging"` elements even while charging (`render_pulse`).
    skip_charging: bool,
    /// Draw `class="ring"` elements and leave out `class="number"` ones (else the reverse).
    ring: bool,
    root: &'a Node,
    /// Elements drawn so far (see `MAX_DRAWN`).
    drawn: std::cell::Cell<u32>,
    /// Masks being drawn: a mask used again inside itself is skipped.
    masks: std::cell::RefCell<Vec<String>>,
}

impl Ctx<'_> {
    /// Renders `node` and its children. `in_mask`: inside a `<mask>`, where colours count.
    /// `depth`: how many elements (masks included) deep this one is drawn.
    fn node(&self, node: &Node, parent: &Style, in_mask: bool, depth: u32) -> Layer {
        let mut out = Layer::new(self.n);
        self.drawn.set(self.drawn.get() + 1);
        if depth as usize > 2 * MAX_DEPTH || self.drawn.get() > MAX_DRAWN {
            return out; // a mask that uses itself, or an absurdly large file
        }
        let class = |c: &str| node.attr("class").is_some_and(|v| v.split_whitespace().any(|t| t == c));
        if (class("idle") && self.charging)
            || (class("charging") && (!self.charging || self.skip_charging))
            || (class("ring") && !self.ring)
            || (class("number") && self.ring)
        {
            return out;
        }
        if node.attr("display") == Some("none") || node.attr("visibility") == Some("hidden") {
            return out;
        }
        let mut st = parent.clone();
        if let Some(p) = node.attr("fill").and_then(paint) {
            st.fill = p;
        }
        if let Some(p) = node.attr("stroke").and_then(paint) {
            st.stroke = p;
        }
        if let Some(w) = node.attr("stroke-width").and_then(|w| numbers(w).first().copied()) {
            st.stroke_width = w;
        }
        if let Some(r) = node.attr("fill-rule") {
            st.evenodd = r.trim() == "evenodd";
        }
        match node.name.as_str() {
            "svg" | "g" | "a" => {
                for c in &node.children {
                    let l = self.node(c, &st, in_mask, depth + 1);
                    out.over(&l);
                }
            }
            // Masks are drawn only where referenced (below).
            "mask" | "defs" | "title" | "desc" | "metadata" | "style" | "symbol" | "clipPath" | "linearGradient" | "radialGradient" => {}
            _ => {
                let shape = match (class("inset"), class("outset")) {
                    (true, _) => self.snapped(node, -1.0),
                    (_, true) => self.snapped(node, 1.0),
                    _ => geometry(node),
                };
                let fill = st.fill;
                let stroke = st.stroke;
                if let Paint::Lum(l) = fill {
                    let cov = self.cover(&shape, st.evenodd);
                    out = Layer { v: cov.iter().map(|a| a * if in_mask { l } else { 1.0 }).collect(), a: cov };
                }
                if let Paint::Lum(l) = stroke {
                    let half = st.stroke_width / 2.0;
                    let cov = self.cover_stroke(&shape, half);
                    let layer = Layer { v: cov.iter().map(|a| a * if in_mask { l } else { 1.0 }).collect(), a: cov };
                    out.over(&layer);
                }
            }
        }
        if let Some(o) = node.attr("opacity").and_then(|o| numbers(o).first().copied()) {
            out.scale(&vec![o.clamp(0.0, 1.0); self.n * self.n]);
        }
        if let Some(id) = node.attr("mask").and_then(|m| m.trim().strip_prefix("url(#")).and_then(|m| m.strip_suffix(')')) {
            let cycle = self.masks.borrow().iter().any(|m| m == id);
            if let Some(m) = self.root.find_id(id).filter(|m| m.name == "mask" && !cycle && depth < MAX_DEPTH as u32) {
                // Luminance mask: white keeps, black removes.
                self.masks.borrow_mut().push(id.to_string());
                let mut mask = Layer::new(self.n);
                for c in &m.children {
                    mask.over(&self.node(c, &Style::default(), true, depth + 1));
                }
                self.masks.borrow_mut().pop();
                out.scale(&mask.v);
            }
        }
        out
    }

    /// A `class="inset"` rectangle is, in the file, a shape shrunk by one line width
    /// (`data-line` on the `svg` element, default 1 unit) to make an outline; `outset` is
    /// one grown by a line width (a gap around a badge). Here that line width is redone in
    /// whole pixels, so outlines stay sharp at every size (1 unit = 1.5 px at 24 px).
    /// `dir`: -1 inset, +1 outset.
    fn snapped(&self, node: &Node, dir: f32) -> Shape {
        let line = self.root.num("data-line", 1.0);
        let f = |k: &str| node.num(k, 0.0);
        let rx = node.attr("rx").or(node.attr("ry")).map(|_| f("rx").max(f("ry"))).unwrap_or(0.0);
        let px = (line * self.s).round().max(1.0) / self.s; // whole pixels, in units
        let grow = (px - line) * dir;
        let (w, h) = (f("width") + 2.0 * grow, f("height") + 2.0 * grow);
        let mut s = Shape::default();
        if node.name == "rect" && w > 0.0 && h > 0.0 {
            let r = if rx > 0.0 { (rx + grow).max(0.0) } else { 0.0 };
            s.subpaths.push((rounded_rect(f("x") - grow, f("y") - grow, w, h, r, r), true));
        }
        s
    }

    /// Icon-pixel position of a user-unit point.
    fn px(&self, (x, y): Pt) -> Pt {
        ((x - self.ox) * self.s, (y - self.oy) * self.s)
    }

    /// Coverage of the filled subpaths (4×4 samples per pixel). Open subpaths are filled as
    /// if closed, as SVG does.
    fn cover(&self, shape: &Shape, evenodd: bool) -> Vec<f32> {
        let contours: Vec<Vec<Pt>> = shape.subpaths.iter().map(|(p, _)| p.iter().map(|&q| self.px(q)).collect()).collect();
        let refs: Vec<&[Pt]> = contours.iter().map(Vec::as_slice).collect();
        crate::ui::scan_coverage(&refs, evenodd, 0, 0, self.n, self.n)
    }

    /// Coverage of the stroked subpaths: within `half` (user units) of a segment.
    fn cover_stroke(&self, shape: &Shape, half: f32) -> Vec<f32> {
        let half = half * self.s;
        let mut segs: Vec<(Pt, Pt)> = Vec::new();
        for (pts, closed) in &shape.subpaths {
            let p: Vec<Pt> = pts.iter().map(|&q| self.px(q)).collect();
            for w in p.windows(2) {
                segs.push((w[0], w[1]));
            }
            if *closed && p.len() > 2 {
                segs.push((p[p.len() - 1], p[0]));
            }
        }
        let contours: Vec<Vec<Pt>> = segs.iter().map(|&(a, b)| vec![(a.0 - half, a.1 - half), (b.0 + half, b.1 + half)]).collect();
        self.sample(&contours, |p| segs.iter().any(|&(a, b)| dist2(p, a, b) <= half * half))
    }

    fn sample(&self, bounds: &[Vec<Pt>], inside: impl Fn(Pt) -> bool) -> Vec<f32> {
        let n = self.n;
        let mut cov = vec![0.0; n * n];
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in bounds.iter().flatten() {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        if x0 > x1 {
            return cov;
        }
        let xa = (x0.floor().max(0.0)) as usize;
        let xb = (x1.ceil().min(n as f32).max(0.0)) as usize;
        let ya = (y0.floor().max(0.0)) as usize;
        let yb = (y1.ceil().min(n as f32).max(0.0)) as usize;
        for py in ya..yb {
            for px in xa..xb {
                let mut k = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        if inside((px as f32 + (sx as f32 + 0.5) / 4.0, py as f32 + (sy as f32 + 0.5) / 4.0)) {
                            k += 1;
                        }
                    }
                }
                cov[py * n + px] = k as f32 / 16.0;
            }
        }
        cov
    }
}

fn dist2(p: Pt, a: Pt, b: Pt) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx * dx + dy * dy;
    let t = if len > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len).clamp(0.0, 1.0) } else { 0.0 };
    let (qx, qy) = (a.0 + t * dx - p.0, a.1 + t * dy - p.1);
    qx * qx + qy * qy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_icons_parse_and_draw() {
        for (name, text) in BUILTIN {
            let icon = Icon::parse(text).unwrap_or_else(|| panic!("{name}.svg doesn't parse"));
            assert!(icon.glyph.is_some(), "{name}.svg has no data-glyph");
            for n in [16, 20, 24, 32] {
                for charging in [false, true] {
                    let cov = icon.render(n, charging);
                    assert!(cov.iter().sum::<f32>() > n as f32, "{name}.svg draws nothing at {n}px");
                    let b = icon.number_box(n, charging).unwrap_or_else(|| panic!("{name}.svg has no number box"));
                    assert!(b[2] > 0.0 && b[3] > 0.0);
                }
            }
            assert_ne!(icon.render(16, false), icon.render(16, true), "{name}.svg looks the same while charging");
            assert!(icon.has_ring, "{name}.svg has no ring drawing");
            assert_ne!(icon.render_pulse(10, false, 1.0, true), icon.render(10, false), "{name}.svg ring drawing not used");
            assert_ne!(icon.render_pulse(16, true, 0.0, false), icon.render(16, true), "{name}.svg doesn't pulse");
        }
    }

    /// Parsing every built-in icon happens at startup (first use); keep it cheap.
    #[cfg(not(debug_assertions))]
    #[test]
    fn builtin_icons_parse_fast() {
        let each = (0..10)
            .map(|_| {
                let t = std::time::Instant::now();
                for (_, src) in BUILTIN {
                    std::hint::black_box(Icon::parse(src));
                }
                t.elapsed()
            })
            .min()
            .unwrap();
        assert!(each < std::time::Duration::from_millis(5), "all icons took {each:?}");
    }

    #[test]
    fn hostile_files_cannot_crash_the_app() {
        // A mask containing an element that uses the same mask: would recurse forever.
        let cycle = r##"<svg viewBox="0 0 24 24" data-glyph="E700"><mask id="m"><rect width="24" height="24" fill="#fff" mask="url(#m)"/></mask><rect width="24" height="24" mask="url(#m)"/></svg>"##;
        let icon = Icon::parse(cycle).expect("parses");
        // The inner use of the mask is skipped, so the mask is the plain white rectangle.
        let px = icon.render(24, false);
        assert!(px.iter().sum::<f32>() > 0.0);
        let start = std::time::Instant::now();
        for _ in 0..100 {
            let _ = icon.render(24, false);
        }
        assert!(start.elapsed().as_millis() < 2000, "a self-referencing mask is drawn once, not to the depth limit");
        // Nesting deeper than any icon needs is refused, not walked recursively.
        let deep = format!(r#"<svg viewBox="0 0 24 24">{}<rect width="1" height="1"/>{}</svg>"#, "<g>".repeat(100_000), "</g>".repeat(100_000));
        assert!(Icon::parse(&deep).is_none());
        let fine = format!(r#"<svg viewBox="0 0 24 24">{}<rect width="9" height="9"/>{}</svg>"#, "<g>".repeat(10), "</g>".repeat(10));
        assert!(Icon::parse(&fine).is_some_and(|i| i.render(24, false).iter().sum::<f32>() > 0.0));
    }

    #[test]
    fn path_commands() {
        // Square via absolute and relative commands, closed.
        let p = path("M0 0 H10 v10 L0,10 z");
        assert_eq!(p.len(), 1);
        assert!(p[0].1);
        assert_eq!(p[0].0, vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]);
        // Implicit lineto after moveto, packed numbers.
        let p = path("m1.5.5 1-1");
        assert_eq!(p[0].0, vec![(1.5, 0.5), (2.5, -0.5)]);
        // Arc with packed flags ends at its end point.
        let p = path("M0 5a5 5 0 105 5");
        let last = *p[0].0.last().unwrap();
        assert!((last.0 - 5.0).abs() < 1e-3 && (last.1 - 10.0).abs() < 1e-3);
    }

    #[test]
    fn mask_cuts_and_states() {
        let svg = r##"<svg viewBox="0 0 4 4" data-glyph="E962">
            <defs><mask id="m"><rect width="4" height="4" fill="white"/><rect x="1" y="1" width="2" height="2" fill="#000"/></mask>
            <rect id="number" x="1" y="1" width="2" height="2"/></defs>
            <rect width="4" height="4" mask="url(#m)"/>
            <g class="charging"><rect x="1" y="1" width="1" height="1"/></g>
        </svg>"##;
        let icon = Icon::parse(svg).unwrap();
        let idle = icon.render(4, false);
        assert_eq!(idle[0], 1.0); // ring kept
        assert_eq!(idle[5], 0.0); // centre cut out
        assert_eq!(icon.render(4, true)[5], 1.0); // charging group drawn
        assert_eq!(icon.glyph, Some('\u{E962}'));
        assert_eq!(icon.number_box(8, false), Some([2.0, 2.0, 4.0, 4.0]));
    }

    #[test]
    fn device_file_names() {
        assert_eq!(file_name("Arctis Nova 7X Gen 2"), "Arctis Nova 7X Gen 2");
        assert_eq!(file_name("A/B: C?"), "A_B_ C_");
    }
}
