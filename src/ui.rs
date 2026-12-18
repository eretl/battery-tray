//! Software renderer for the tray icon and the WinUI-style flyout:
//! antialiased rounded rectangles + text via Segoe UI Variable / Segoe Fluent Icons.

use std::sync::OnceLock;

use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont, VariableFont, GlyphId};

/// Fonts borrow memory-mapped font files (see `map_font`).
pub type FontVec = FontRef<'static>;

use crate::{Kind, Reading, State};


pub type Rgba = [f32; 4]; // straight (non-premultiplied) colour

pub const fn rgb(hex: u32, a: f32) -> Rgba {
    [
        ((hex >> 16) & 255) as f32 / 255.0,
        ((hex >> 8) & 255) as f32 / 255.0,
        (hex & 255) as f32 / 255.0,
        a,
    ]
}

// ---------------------------------------------------------------- fonts ---

pub struct Fonts {
    pub regular: FontVec,
    pub semibold: FontVec,
    pub icons: Option<FontVec>,
}

/// Maps a file from C:\\Windows\\Fonts read-only into memory for the life of the process.
/// Mapped pages are shared with other processes and only loaded when touched, so a font
/// costs far less memory than reading the whole file into the heap.
fn map_font(name: &str) -> Option<&'static [u8]> {
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Memory::*;
    let path: Vec<u16> = format!("C:\\Windows\\Fonts\\{name}").encode_utf16().chain([0]).collect();
    unsafe {
        let file = CreateFileW(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
        if file == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut size = 0i64;
        let ok = GetFileSizeEx(file, &mut size) != 0 && size > 0;
        let map = if ok { CreateFileMappingW(file, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null()) } else { std::ptr::null_mut() };
        CloseHandle(file);
        if map.is_null() {
            return None;
        }
        let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
        CloseHandle(map); // the view keeps the mapping alive
        if view.Value.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(view.Value as *const u8, size as usize))
    }
}

pub fn fonts() -> &'static Fonts {
    static F: OnceLock<Fonts> = OnceLock::new();
    F.get_or_init(|| {
        let load = |names: &[&str]| names.iter().find_map(|n| FontRef::try_from_slice(map_font(n)?).ok());
        // Regular and semibold share one mapping of the variable font.
        let mut regular = load(&["SegUIVar.ttf", "segoeui.ttf", "arial.ttf"]).expect("no UI font found");
        let mut semibold = if regular.set_variation(b"wght", 400.0) {
            let mut sb = regular.clone();
            sb.set_variation(b"wght", 600.0);
            sb
        } else {
            load(&["seguisb.ttf", "arialbd.ttf"]).unwrap_or_else(|| regular.clone())
        };
        regular.set_variation(b"opsz", 10.5);
        semibold.set_variation(b"opsz", 10.5);
        let icons = load(&["SegoeIcons.ttf", "segmdl2.ttf"]);
        Fonts { regular, semibold, icons }
    })
}

/// ab_glyph's PxScale is the ascent-descent height; convert from an em size in px.
fn scale_for(f: &FontVec, size: f32) -> PxScale {
    PxScale::from(size * f.height_unscaled() / f.units_per_em().unwrap_or(1000.0))
}

/// Microsoft YaHei, loaded on first use for characters Segoe UI lacks (Chinese).
fn cjk_font() -> Option<&'static FontVec> {
    static F: OnceLock<Option<FontVec>> = OnceLock::new();
    F.get_or_init(|| {
        FontRef::try_from_slice_and_index(map_font("msyh.ttc")?, 0).ok()
    })
    .as_ref()
}

/// The font to draw `ch` with: `f`, or the CJK fallback if `f` has no glyph for it.
fn face<'a>(f: &'a FontVec, ch: char) -> &'a FontVec {
    if f.glyph_id(ch).0 == 0 && !ch.is_ascii() {
        if let Some(c) = cjk_font().filter(|c| c.glyph_id(ch).0 != 0) {
            return c;
        }
    }
    f
}

/// Lays out `s`, calling `draw(font, glyph id, scale, pen x)` per character; returns the width.
fn layout(f: &FontVec, size: f32, s: &str, mut draw: impl FnMut(&FontVec, GlyphId, PxScale, f32)) -> f32 {
    let mut pen = 0.0;
    let mut prev: Option<(*const FontVec, GlyphId)> = None;
    for ch in s.chars() {
        let font = face(f, ch);
        let sf = font.as_scaled(scale_for(font, size));
        let id = sf.glyph_id(ch);
        if let Some((pf, pid)) = prev {
            if std::ptr::eq(pf, font) {
                pen += sf.kern(pid, id);
            }
        }
        draw(font, id, sf.scale(), pen);
        pen += sf.h_advance(id);
        prev = Some((font as *const FontVec, id));
    }
    pen
}

pub fn measure(f: &FontVec, size: f32, s: &str) -> f32 {
    layout(f, size, s, |_, _, _, _| {})
}

/// `s` shortened with "…" so it fits in `max_w`.
pub fn ellipsize(f: &FontVec, size: f32, s: &str, max_w: f32) -> String {
    if measure(f, size, s) <= max_w {
        return s.to_string();
    }
    let mut chars: Vec<char> = s.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let t: String = chars.iter().collect::<String>().trim_end().to_string() + "…";
        if measure(f, size, &t) <= max_w {
            return t;
        }
    }
    "…".into()
}

// --------------------------------------------------------------- canvas ---

/// Coverage (0..=1) of the pixels in the box (`bx`, `by`, `bw` × `bh`) by closed contours,
/// with 4×4 samples per pixel, by the even-odd or non-zero rule. Scanline: per sample row
/// the edge crossings are sorted and the samples between them counted, so the cost grows
/// with rows × edges instead of samples × edges.
pub fn scan_coverage(contours: &[&[(f32, f32)]], evenodd: bool, bx: i32, by: i32, bw: usize, bh: usize) -> Vec<f32> {
    let mut cov = vec![0.0f32; bw * bh];
    let mut xs: Vec<(f32, i32)> = Vec::new();
    let samples = (bw * 4) as i32;
    for row in 0..bh {
        for sy in 0..4 {
            let y = (by + row as i32) as f32 + (sy as f32 + 0.5) / 4.0;
            xs.clear();
            for c in contours {
                let n = c.len();
                if n < 3 {
                    continue;
                }
                let mut j = n - 1;
                for i in 0..n {
                    let (a, b) = (c[j], c[i]);
                    if (a.1 <= y) != (b.1 <= y) {
                        xs.push((a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1), if b.1 > a.1 { 1 } else { -1 }));
                    }
                    j = i;
                }
            }
            if xs.len() < 2 {
                continue;
            }
            xs.sort_unstable_by(|p, q| p.0.total_cmp(&q.0));
            let mut wind = 0;
            for k in 0..xs.len() - 1 {
                wind = if evenodd { wind ^ 1 } else { wind + xs[k].1 };
                if wind == 0 {
                    continue;
                }
                // Samples whose centre lies in [xs[k], xs[k + 1]).
                let s0 = (((xs[k].0 - bx as f32) * 4.0 - 0.5).ceil() as i32).max(0);
                let s1 = (((xs[k + 1].0 - bx as f32) * 4.0 - 0.5).ceil() as i32).min(samples);
                for sx in s0..s1 {
                    cov[row * bw + (sx / 4) as usize] += 1.0 / 16.0;
                }
            }
        }
    }
    cov
}

/// Straight colour `top` laid over straight colour `under`, as one straight colour.
pub fn over(top: Rgba, under: Rgba) -> Rgba {
    let a = top[3] + under[3] * (1.0 - top[3]);
    if a <= 0.0 {
        return [0.0; 4];
    }
    let mix = |i: usize| (top[i] * top[3] + under[i] * under[3] * (1.0 - top[3])) / a;
    [mix(0), mix(1), mix(2), a]
}

/// A stored pixel as premultiplied 0..=1 floats.
#[inline]
fn unpack(p: [u8; 4]) -> [f32; 4] {
    const K: f32 = 1.0 / 255.0;
    [p[0] as f32 * K, p[1] as f32 * K, p[2] as f32 * K, p[3] as f32 * K]
}

/// Premultiplied 0..=1 floats as a stored pixel (rounded; `as u8` saturates).
#[inline]
fn pack(p: [f32; 4]) -> [u8; 4] {
    [(p[0] * 255.0 + 0.5) as u8, (p[1] * 255.0 + 0.5) as u8, (p[2] * 255.0 + 0.5) as u8, (p[3] * 255.0 + 0.5) as u8]
}

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    /// Premultiplied RGBA, 8 bits per channel (4 bytes a pixel, as Windows' bitmaps:
    /// a 200 % flyout frame is ~4 MB, not 16 MB as with floats). Maths is done in f32.
    px: Vec<[u8; 4]>,
    /// Tests: every piece of text drawn, for layout and contrast checks.
    #[cfg(test)]
    pub runs: Vec<TextRun>,
    /// Tests: record text without drawing it (to sample what is behind it).
    #[cfg(test)]
    pub hide_text: bool,
}

/// A piece of text (or a Fluent icon glyph) drawn on a canvas, recorded in test builds.
#[cfg(test)]
#[derive(Clone, Debug)]
pub struct TextRun {
    pub text: String,
    /// x, y (top of the em box), width, font size; physical px.
    pub rect: [f32; 4],
    pub color: Rgba,
    /// A Segoe Fluent Icons glyph, not text.
    pub icon: bool,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self {
        Canvas {
            w,
            h,
            px: vec![[0; 4]; w * h],
            #[cfg(test)]
            runs: Vec::new(),
            #[cfg(test)]
            hide_text: false,
        }
    }

    /// Tests: the straight colour at (x, y) composited over `under`.
    #[cfg(test)]
    pub fn pixel_over(&self, x: usize, y: usize, under: Rgba) -> Rgba {
        let p = unpack(self.px[y.min(self.h - 1) * self.w + x.min(self.w - 1)]);
        let k = 1.0 - p[3];
        [p[0] + under[0] * k, p[1] + under[1] * k, p[2] + under[2] * k, 1.0]
    }

    /// Draws rows `sy..sy + h` of `src` (same width) over this canvas at row `dy`.
    pub fn composite(&mut self, src: &Canvas, sy: i32, dy: i32, h: i32) {
        // Tests: keep the text runs whose middle is in the visible band.
        #[cfg(test)]
        for r in &src.runs {
            let y = r.rect[1] - sy as f32 + dy as f32;
            let mid = y + r.rect[3] / 2.0;
            if mid >= dy as f32 && mid < (dy + h) as f32 {
                self.runs.push(TextRun { rect: [r.rect[0], y, r.rect[2], r.rect[3]], ..r.clone() });
            }
        }
        for row in 0..h {
            let (s_y, d_y) = (sy + row, dy + row);
            if s_y < 0 || d_y < 0 || s_y >= src.h as i32 || d_y >= self.h as i32 {
                continue;
            }
            let w = self.w.min(src.w);
            let (so, d_o) = (s_y as usize * src.w, d_y as usize * self.w);
            for x in 0..w {
                let sp = src.px[so + x];
                match sp[3] {
                    0 => continue,
                    255 => self.px[d_o + x] = sp,
                    a => {
                        // Premultiplied "over" in integers: d = s + d * (255 - a) / 255.
                        let k = 255 - a as u32;
                        let dp = &mut self.px[d_o + x];
                        for i in 0..4 {
                            dp[i] = (sp[i] as u32 + (dp[i] as u32 * k + 127) / 255).min(255) as u8;
                        }
                    }
                }
            }
        }
    }

    fn blend(&mut self, x: i32, y: i32, c: Rgba, cov: f32) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let a = c[3] * cov.clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let p = &mut self.px[y as usize * self.w + x as usize];
        let d = unpack(*p);
        let k = 1.0 - a;
        *p = pack([c[0] * a + d[0] * k, c[1] * a + d[1] * k, c[2] * a + d[2] * k, a + d[3] * k]);
    }

    fn erase(&mut self, x: i32, y: i32, cov: f32) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let k = 1.0 - cov.clamp(0.0, 1.0);
        for v in &mut self.px[y as usize * self.w + x as usize] {
            *v = (*v as f32 * k + 0.5) as u8;
        }
    }

    /// Antialiased polygon (4x4 supersampled, even-odd). `erase` cuts a hole instead.
    pub fn poly(&mut self, pts: &[(f32, f32)], c: Rgba, erase: bool) {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in pts {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let bx = (x0.floor() as i32).max(0);
        let by = (y0.floor() as i32).max(0);
        let bw = ((x1.ceil() as i32).min(self.w as i32) - bx).max(0) as usize;
        let bh = ((y1.ceil() as i32).min(self.h as i32) - by).max(0) as usize;
        if bw == 0 || bh == 0 {
            return;
        }
        let cov = scan_coverage(&[pts], true, bx, by, bw, bh);
        for (k, &v) in cov.iter().enumerate() {
            if v > 0.0 {
                let (px, py) = (bx + (k % bw) as i32, by + (k / bw) as i32);
                if erase { self.erase(px, py, v) } else { self.blend(px, py, c, v) }
            }
        }
    }

    /// Filled lightning bolt in the box (x, y, w, h); `pad` > 0 cuts a hole that much larger.
    pub fn bolt(&mut self, x: f32, y: f32, w: f32, h: f32, c: Rgba, pad: f32) {
        const B: [(f32, f32); 6] = [(0.70, 0.0), (0.03, 0.60), (0.42, 0.60), (0.30, 1.0), (0.97, 0.38), (0.58, 0.38)];
        let at = |p: f32, (bx, by): (f32, f32)| {
            let (cx, cy) = (x + w / 2.0, y + h / 2.0);
            let (sx, sy) = ((w + 2.0 * p) / w, (h + 2.0 * p) / h);
            (cx + (x + bx * w - cx) * sx, cy + (y + by * h - cy) * sy)
        };
        if pad > 0.0 {
            let hole: Vec<_> = B.iter().map(|&q| at(pad, q)).collect();
            self.poly(&hole, c, true);
        }
        let pts: Vec<_> = B.iter().map(|&q| at(0.0, q)).collect();
        self.poly(&pts, c, false);
    }

    /// A ✕ centred on (cx, cy): two bars `size` long (tip to tip) and `thick` wide, as
    /// one polygon. `pad` > 0 first cuts a hole that much larger around it.
    pub fn cross(&mut self, cx: f32, cy: f32, size: f32, thick: f32, c: Rgba, pad: f32) {
        let shape = |grow: f32| -> Vec<(f32, f32)> {
            let (l, h) = (size / 2.0 + grow, thick / 2.0 + grow);
            // A plus sign, turned 45°.
            let plus = [(h, l), (h, h), (l, h), (l, -h), (h, -h), (h, -l), (-h, -l), (-h, -h), (-l, -h), (-l, h), (-h, h), (-h, l)];
            let k = std::f32::consts::FRAC_1_SQRT_2;
            plus.iter().map(|&(x, y)| (cx + (x - y) * k, cy + (x + y) * k)).collect()
        };
        if pad > 0.0 {
            self.poly(&shape(pad), c, true);
        }
        self.poly(&shape(0.0), c, false);
    }

    /// Part of an annulus (outer radius `ro`, inner `ri`) from 12 o'clock clockwise, `frac`
    /// of the full circle, with round ends unless it is closed.
    pub fn arc(&mut self, cx: f32, cy: f32, ro: f32, ri: f32, frac: f32, c: Rgba) {
        let frac = frac.clamp(0.0, 1.0);
        if frac <= 0.0 {
            return;
        }
        let steps = ((frac * 96.0).ceil() as usize).max(2);
        let at = |r: f32, k: usize| {
            let a = (frac * k as f32 / steps as f32 * 360.0 - 90.0).to_radians();
            (cx + r * a.cos(), cy + r * a.sin())
        };
        let mut pts: Vec<(f32, f32)> = (0..=steps).map(|k| at(ro, k)).collect();
        pts.extend((0..=steps).rev().map(|k| at(ri, k)));
        self.poly(&pts, c, false);
        if frac < 1.0 {
            let (t, rm) = (ro - ri, (ro + ri) / 2.0);
            for k in [0, steps] {
                let (x, y) = at(rm, k);
                // The cap's inner half overlaps the arc; draw only beyond the ends.
                let a = (frac * k as f32 / steps as f32 * 360.0 - 90.0).to_radians();
                let (dx, dy) = (-a.sin(), a.cos()); // direction of travel
                let sign = if k == 0 { -1.0 } else { 1.0 };
                let half: Vec<(f32, f32)> = (0..=16)
                    .map(|j| {
                        let b = (j as f32 / 16.0 - 0.5) * std::f32::consts::PI;
                        let (nx, ny) = (a.cos(), a.sin()); // outward normal
                        let (u, v) = (b.cos() * t / 2.0 * sign, b.sin() * t / 2.0);
                        (x + dx * u + nx * v, y + dy * u + ny * v)
                    })
                    .collect();
                self.poly(&half, c, false);
            }
        }
    }

    /// Antialiased rounded-rectangle stroke of thickness `t`, drawn inside the box.
    pub fn ring(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, c: Rgba) {
        let r = r.min(w / 2.0).min(h / 2.0);
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0 - r, h / 2.0 - r);
        // Inside the band (deeper than t + 1.5 px from the edge) nothing is drawn: rows in
        // the straight part skip that middle span instead of visiting every pixel of the box.
        let inner = w / 2.0 - t - 1.5;
        for py in ((y.floor() as i32).max(0))..((y + h).ceil() as i32).min(self.h as i32) {
            let qy = (py as f32 + 0.5 - cy).abs() - hh;
            let (xa, xb) = ((x.floor() as i32).max(0), ((x + w).ceil() as i32).min(self.w as i32));
            // Deep inside: in the straight rows (qy <= 0) everything nearer the middle than
            // `inner`; in the rounded rows only the part between the corners (|qx| <= 0).
            let half = if qy <= 0.0 { inner } else { hw };
            let (sa, sb) = if qy < r - t - 1.5 && half > 0.0 {
                (((cx - half - 0.5).ceil() as i32).clamp(xa, xb), ((cx + half - 0.5).floor() as i32 + 1).clamp(xa, xb))
            } else {
                (xb, xb)
            };
            for px in (xa..sa).chain(sb.max(sa)..xb) {
                let qx = (px as f32 + 0.5 - cx).abs() - hw;
                let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
                let cov = (0.5 - d).clamp(0.0, 1.0) * (0.5 + d + t).clamp(0.0, 1.0);
                self.blend(px, py, c, cov);
            }
        }
    }

    pub fn fill(&mut self, c: Rgba) {
        let w = self.w as f32;
        let h = self.h as f32;
        self.rect(0.0, 0.0, w, h, 0.0, c);
    }

    /// Antialiased rounded rectangle (signed-distance coverage).
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgba) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = r.min(w / 2.0).min(h / 2.0);
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0 - r, h / 2.0 - r);
        let sdf = |px: i32, qy: f32| {
            let qx = (px as f32 + 0.5 - cx).abs() - hw;
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            outside + qx.max(qy).min(0.0) - r
        };
        let xa = (x.floor() as i32).max(0);
        let xb = ((x + w).ceil() as i32).min(self.w as i32);
        // Pixels at least 1 px inside the straight part horizontally have a coverage that
        // depends only on the row (qx <= -1): one value for the whole middle span.
        let ma = ((cx - hw + 0.5).ceil() as i32).max(xa);
        let mb = ((cx + hw - 1.5).floor() as i32 + 1).min(xb);
        for py in ((y.floor() as i32).max(0))..((y + h).ceil() as i32).min(self.h as i32) {
            let qy = (py as f32 + 0.5 - cy).abs() - hh;
            let (ea, eb) = if ma < mb { (ma, mb) } else { (xb, xb) };
            for px in (xa..ea).chain(eb..xb) {
                // Edge coverage, also clipped to the (possibly fractional) box itself.
                self.blend(px, py, c, (0.5 - sdf(px, qy)).clamp(0.0, 1.0));
            }
            if ma < mb {
                self.blend_span(py, ma, mb, c, (0.5 - (qy - r)).clamp(0.0, 1.0));
            }
        }
    }

    /// Blends `c` at coverage `cov` over pixels `x0..x1` of row `y` (all inside the canvas).
    fn blend_span(&mut self, y: i32, x0: i32, x1: i32, c: Rgba, cov: f32) {
        let a = c[3] * cov;
        if a <= 0.0 {
            return;
        }
        let row = y as usize * self.w;
        let span = &mut self.px[row + x0 as usize..row + x1 as usize];
        if a >= 1.0 {
            span.fill(pack([c[0], c[1], c[2], 1.0]));
            return;
        }
        // Integer "over": the source term once, then d * (1 - a) in 8.8 fixed point.
        let src = pack([c[0] * a, c[1] * a, c[2] * a, a]).map(u32::from);
        let k = ((1.0 - a) * 256.0 + 0.5) as u32;
        // Over flat bytes (each channel the same formula) so the loop vectorises.
        let pat: [u32; 16] = std::array::from_fn(|i| src[i % 4]);
        let mut chunks = span.as_flattened_mut().chunks_exact_mut(16);
        for ch in &mut chunks {
            for i in 0..16 {
                ch[i] = (pat[i] + ((ch[i] as u32 * k + 128) >> 8)).min(255) as u8;
            }
        }
        for (i, v) in chunks.into_remainder().iter_mut().enumerate() {
            *v = (pat[i] + ((*v as u32 * k + 128) >> 8)).min(255) as u8;
        }
    }

    /// Draws text with its baseline at `baseline`; returns the advance width.
    pub fn text(&mut self, f: &FontVec, size: f32, x: f32, baseline: f32, s: &str, c: Rgba) -> f32 {
        #[cfg(test)]
        {
            let icon = !s.is_empty() && s.chars().all(|ch| ('\u{E000}'..='\u{F8FF}').contains(&ch));
            let w = measure(f, size, s);
            let top = baseline - if icon { size } else { 0.75 * size };
            self.runs.push(TextRun { text: s.to_string(), rect: [x, top, w, size], color: c, icon });
            if self.hide_text {
                return w;
            }
        }
        layout(f, size, s, |font, id, scale, pen| {
            let g = id.with_scale_and_position(scale, point(x + pen, baseline));
            if let Some(og) = font.outline_glyph(g) {
                let b = og.px_bounds();
                let (bx, by) = (b.min.x as i32, b.min.y as i32);
                og.draw(|gx, gy, cov| self.blend(bx + gx as i32, by + gy as i32, c, cov));
            }
        })
    }

    pub fn text_right(&mut self, f: &FontVec, size: f32, right: f32, baseline: f32, s: &str, c: Rgba) {
        let w = measure(f, size, s);
        self.text(f, size, right - w, baseline, s, c);
    }

    /// One Segoe Fluent Icons glyph, centred on (cx, cy).
    pub fn glyph(&mut self, ch: char, size: f32, cx: f32, cy: f32, c: Rgba) {
        if let Some(f) = &fonts().icons {
            // Fluent icon glyphs occupy the em square, baseline at its bottom.
            let w = measure(f, size, &ch.to_string());
            self.text(f, size, cx - w / 2.0, cy + size / 2.0, &ch.to_string(), c);
        }
    }

    /// Premultiplied BGRA, as a 32-bit DIB for DWM wants it.
    pub fn to_bgra_premul(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.px.len() * 4];
        for (o, p) in out.chunks_exact_mut(4).zip(&self.px) {
            o.copy_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
        out
    }

    /// Straight RGBA, for tray icons.
    pub fn to_rgba(&self) -> Vec<u8> {
        let q = |v: u8, a: u8| ((v as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8;
        self.px
            .iter()
            .flat_map(|&[r, g, b, a]| if a == 0 { [0, 0, 0, 0] } else { [q(r, a), q(g, a), q(b, a), a] })
            .collect()
    }
}

// ---------------------------------------------------------------- theme ---

/// Colours from the WinUI 3 / Fluent theme resources.
pub struct Theme {
    pub text: Rgba,
    pub text2: Rgba,
    pub text3: Rgba,
    pub fallback_bg: Rgba,
    /// Drawn over the acrylic backdrop (alpha 0 = plain acrylic).
    pub tint: Rgba,
    pub card: Rgba,
    pub card_stroke: Rgba,
    pub footer: Rgba,
    pub divider: Rgba,
    pub track: Rgba,
    pub hover: Rgba,
    pub press: Rgba,
    pub accent: Rgba,
    /// Content on accent fills (toggle knob): WinUI TextOnAccentFillColorPrimary.
    pub on_accent: Rgba,
    pub focus_outer: Rgba,
    pub focus_inner: Rgba,
    pub caution: Rgba,
    pub critical: Rgba,
    /// Charging stretches of the history graph: WinUI SystemFillColorSuccess.
    pub success: Rgba,
}

/// `accent` must already be the theme-appropriate shade (see `read_theme` in main.rs).
pub fn theme(dark: bool, accent: u32) -> Theme {
    let acc = rgb(accent, 1.0);
    if dark {
        Theme {
            text: rgb(0xFFFFFF, 1.0),
            text2: rgb(0xFFFFFF, 0.786),
            text3: rgb(0xFFFFFF, 0.544),
            fallback_bg: rgb(0x2C2C2C, 1.0),
            tint: rgb(0x000000, 0.0),
            card: rgb(0xFFFFFF, 0.0512),
            card_stroke: rgb(0x000000, 0.10),
            footer: rgb(0x000000, 0.18),
            divider: rgb(0xFFFFFF, 0.0837),
            track: rgb(0xFFFFFF, 0.544),
            hover: rgb(0xFFFFFF, 0.0605),
            press: rgb(0xFFFFFF, 0.0419),
            accent: acc,
            on_accent: rgb(0x000000, 1.0),
            focus_outer: rgb(0xFFFFFF, 1.0),
            focus_inner: rgb(0x000000, 0.7),
            caution: rgb(0xFCE100, 1.0),
            critical: rgb(0xFF99A4, 1.0),
            success: rgb(0x6CCB5F, 1.0),
        }
    } else {
        Theme {
            text: rgb(0x000000, 0.896),
            text2: rgb(0x000000, 0.606),
            text3: rgb(0x000000, 0.446),
            fallback_bg: rgb(0xF9F9F9, 1.0),
            tint: rgb(0x000000, 0.0),
            card: rgb(0xFFFFFF, 0.70),
            card_stroke: rgb(0x000000, 0.0578),
            footer: rgb(0x000000, 0.035),
            divider: rgb(0x000000, 0.0803),
            track: rgb(0x000000, 0.446),
            hover: rgb(0x000000, 0.0373),
            press: rgb(0x000000, 0.0241),
            accent: acc,
            on_accent: rgb(0xFFFFFF, 1.0),
            focus_outer: rgb(0x000000, 0.896),
            focus_inner: rgb(0xFFFFFF, 1.0),
            caution: rgb(0x9D5D00, 1.0),
            critical: rgb(0xC42B1C, 1.0),
            success: rgb(0x0F7B0F, 1.0),
        }
    }
}

/// Windows accent colour, except when the battery is low.
/// WCAG contrast ratio between two opaque colours.
pub fn contrast(a: Rgba, b: Rgba) -> f32 {
    let lum = |c: Rgba| {
        let f = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
    };
    let (la, lb) = (lum(a), lum(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

pub fn level_color(t: &Theme, s: &State) -> Rgba {
    if s.charging || s.level > 20 {
        t.accent
    } else if s.level > 10 {
        t.caution
    } else {
        t.critical
    }
}

// ------------------------------------------------------------ tray icon ---

/// The flyout's icon for a device: the `data-glyph` of its SVG icon (a Segoe Fluent
/// Icons code point).
pub fn device_glyph(r: &Reading) -> char {
    crate::icons::get(Some(r.kind), Some(&r.name)).glyph.unwrap_or('\u{E702}')
}

impl Canvas {
    /// Cuts text out of whatever is already drawn (knock-out).
    fn text_erase(&mut self, f: &FontVec, size: f32, x: f32, baseline: f32, s: &str) {
        let sf = f.as_scaled(scale_for(f, size));
        let mut pen = x;
        let mut prev = None;
        for ch in s.chars() {
            let id = sf.glyph_id(ch);
            if let Some(p) = prev {
                pen += sf.kern(p, id);
            }
            let g = id.with_scale_and_position(sf.scale(), point(pen, baseline));
            pen += sf.h_advance(id);
            prev = Some(id);
            if let Some(og) = f.outline_glyph(g) {
                let b = og.px_bounds();
                let (bx, by) = (b.min.x as i32, b.min.y as i32);
                og.draw(|gx, gy, cov| self.erase(bx + gx as i32, by + gy as i32, cov));
            }
        }
    }

    /// Fits `txt` into the box (x, y, w, h) and either draws it in `c` or cuts it out.
    fn fit_text(&mut self, txt: &str, x: f32, y: f32, w: f32, h: f32, c: Option<Rgba>) {
        let f = &fonts().semibold;
        // Digit height ≈ 0.70 em; size as if there were at least two digits.
        let mut em = h / 0.70;
        let sizing = if txt.chars().count() < 2 { "00" } else { txt };
        let tw = measure(f, em, sizing);
        if tw > w {
            em *= w / tw;
        }
        let tw = measure(f, em, txt);
        let tx = (x + (w - tw) / 2.0).round();
        let baseline = (y + (h + 0.70 * em) / 2.0).round();
        match c {
            Some(c) => {
                self.text(f, em, tx, baseline, txt, c);
            }
            None => self.text_erase(f, em, tx, baseline, txt),
        }
    }
}

/// How tray icons show the battery level (Settings → Tray icon).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TrayStyle {
    /// The device outline with the percentage written inside.
    #[default]
    Number,
    /// The device outline inside a ring that fills up with the battery level.
    Ring,
}

/// Tray icon in the Windows 11 style: a monochrome outline of the device in the
/// taskbar's text colour, from the device's SVG icon (`icons.rs`), with the battery level
/// either written inside it in Segoe UI Variable or shown as a ring around it (`style`).
/// Low battery colours the number or the ring (yellow ≤ 20 %, red ≤ 10 %). `name`: the
/// device, for a device-specific icon file. `pulse` (0..=1, 1 = steady) is the phase of
/// the charging pulse: it fades the ⚡ (number style) or the ring's filled part.
#[allow(clippy::too_many_arguments)]
pub fn tray_icon(n: usize, kind: Option<Kind>, name: Option<&str>, state: Option<State>, style: TrayStyle, pulse: f32, t: &Theme) -> Vec<u8> {
    draw_tray_icon(n, kind, name, state, style, pulse, t, false)
}

/// Tray icon of a pinned device that is not connected: the device dimmed, with a ✕ where
/// the number goes (number style) or as a badge in the corner (ring style).
pub fn tray_icon_offline(n: usize, kind: Option<Kind>, name: Option<&str>, style: TrayStyle, t: &Theme) -> Vec<u8> {
    draw_tray_icon(n, kind, name, None, style, 1.0, t, true)
}

/// How strongly an offline device's outline is drawn (its ✕ is at full strength).
const OFFLINE_DIM: f32 = 0.4;

#[allow(clippy::too_many_arguments)]
fn draw_tray_icon(n: usize, kind: Option<Kind>, name: Option<&str>, state: Option<State>, style: TrayStyle, pulse: f32, t: &Theme, offline: bool) -> Vec<u8> {
    let mut c = Canvas::new(n, n);
    let ink = match (offline, state) {
        (true, _) => [t.text[0], t.text[1], t.text[2], t.text[3] * OFFLINE_DIM],
        (false, Some(_)) => t.text,
        (false, None) => t.text2,
    };
    let nf = n as f32;
    // Bars of whole-ish pixels: 2 px at 16–20 px, 3 at 24–32.
    let cross_thick = (nf * 0.1).round().max(2.0);
    let level_col = match state {
        Some(s) if !s.charging && s.level <= 20 => level_color(t, &s),
        _ => ink,
    };
    let charging = state.is_some_and(|s| s.charging);
    let icon = crate::icons::get(kind, name);
    let pulse = if charging { pulse.clamp(0.0, 1.0) } else { 1.0 };
    let draw = |c: &mut Canvas, size: usize, off: i32, amount: f32, ring: bool| {
        for (i, cov) in icon.render_pulse(size, charging, amount, ring).into_iter().enumerate() {
            if cov > 0.0 {
                c.blend(off + (i % size) as i32, off + (i / size) as i32, ink, cov);
            }
        }
    };

    match style {
        TrayStyle::Number => {
            draw(&mut c, n, 0, 0.2 + 0.8 * pulse, false);
            let txt = state.map(|s| s.level.to_string()).unwrap_or_else(|| "–".into());
            match (offline, icon.number_box(n, charging)) {
                (true, Some([x, y, w, h])) => {
                    let size = w.min(h).min(nf * 0.5).max(nf * 0.3);
                    c.cross(x + w / 2.0, y + h / 2.0, size, cross_thick, t.text, 0.0);
                }
                (true, None) => c.cross(nf / 2.0, nf / 2.0, nf * 0.5, cross_thick, t.text, 0.0),
                (false, Some([x, y, w, h])) => c.fit_text(&txt, x, y, w, h, Some(level_col)),
                (false, None) => {}
            }
        }
        TrayStyle::Ring => {
            // Whole-pixel ring: 2 px at 16–20 px, 3 at 24, 4 at 32; a 1–2 px gap; the
            // device outline (without its number) in the middle.
            let th = (nf * 0.11).round().max(2.0);
            let gap = (nf / 16.0).round().max(1.0);
            let (cx, cy, ro) = (nf / 2.0, nf / 2.0, nf / 2.0);
            let track = [ink[0], ink[1], ink[2], ink[3] * 0.3];
            c.arc(cx, cy, ro, ro - th, 1.0, track);
            if let Some(s) = state {
                let col = [level_col[0], level_col[1], level_col[2], level_col[3] * (0.4 + 0.6 * pulse)];
                c.arc(cx, cy, ro, ro - th, s.level.min(100) as f32 / 100.0, col);
            }
            let inner = n.saturating_sub(2 * (th + gap) as usize).max(1);
            draw(&mut c, inner, (n - inner) as i32 / 2, 1.0, true);
            if offline {
                // Badge in the bottom-right corner, cut free of the ring under it.
                let size = (nf * 0.42).round();
                let at = nf - size / 2.0 - nf / 32.0;
                c.cross(at, at, size, cross_thick, t.text, (nf / 16.0).max(1.0));
            }
        }
    }
    c.to_rgba()
}

/// The application icon (Explorer, Task Manager, notifications): a green battery with a
/// lightning bolt, drawn on an `n`×`n` canvas.
pub fn app_icon(n: usize) -> Vec<u8> {
    let mut c = Canvas::new(n, n);
    let u = n as f32 / 32.0;
    // Battery lying on its side: body + terminal nub.
    let (bx, by, bw, bh) = (1.5 * u, 7.0 * u, 26.0 * u, 18.0 * u);
    let r = 4.0 * u;
    let edge = (1.0 * u).max(1.0);
    c.rect(bx + bw - 0.5 * u, 12.0 * u, 3.5 * u, 8.0 * u, 1.5 * u, rgb(0x5C6670, 1.0)); // nub
    c.rect(bx, by, bw, bh, r, rgb(0x0E5A2A, 1.0)); // outline, visible on light backgrounds
    c.rect(bx + edge, by + edge, bw - 2.0 * edge, bh - 2.0 * edge, r - edge, rgb(0x2FB45A, 1.0));
    // Lighter top half for a little depth.
    c.rect(bx + edge, by + edge, bw - 2.0 * edge, (bh - 2.0 * edge) * 0.5, r - edge, rgb(0x5FD47F, 0.55));
    c.bolt(9.0 * u, 8.5 * u, 11.0 * u, 15.0 * u, rgb(0xFFFFFF, 1.0), 0.0);
    c.to_rgba()
}

// --------------------------------------------------------------- flyout ---

pub const FLYOUT_W: f32 = 360.0;
const HEADER_H: f32 = 52.0;
const ROW_H: f32 = 72.0;
const ROW_GAP: f32 = 4.0;
const FOOTER_H: f32 = 56.0;
const STARTUP_H: f32 = 52.0;
const SUBHEAD_H: f32 = 36.0;
const DEVICE_HEAD_H: f32 = 52.0;
/// Rows of a device card below its header (Notifications, and when expanded its two rows).
const SUBROW_H: f32 = 48.0;
const DEVICE_H: f32 = DEVICE_HEAD_H + SUBROW_H;
/// Height of a group heading inside an open device card (Notifications, Device).
const GROUP_H: f32 = 36.0;
const EXPAND_H: f32 = 6.0 * SUBROW_H + 2.0 * GROUP_H;

/// Devices shown before a list scrolls. In `dev` builds `BATTERY_TRAY_MAX_ROWS` overrides
/// it, to test scrolling.
pub fn max_rows() -> usize {
    #[cfg(feature = "dev")]
    {
        static N: OnceLock<usize> = OnceLock::new();
        *N.get_or_init(|| {
            std::env::var("BATTERY_TRAY_MAX_ROWS").ok().and_then(|v| v.parse().ok()).filter(|&n| n >= 1).unwrap_or(3)
        })
    }
    #[cfg(not(feature = "dev"))]
    3
}

/// Height of a list of `n` items of `item` height, separated by ROW_GAP.
fn list_h(n: usize, item: f32) -> f32 {
    let n = n as f32;
    n * item + (n - 1.0).max(0.0) * ROW_GAP
}

/// Logical height of the main view with `rows` visible devices.
pub fn main_height(rows: usize) -> f32 {
    HEADER_H + list_h(rows.clamp(1, max_rows()), ROW_H) + 12.0 + FOOTER_H
}

/// Logical height of the details view.
pub fn details_height() -> f32 {
    HEADER_H + SUMMARY_H + 8.0 + CHART_H + 12.0
}

const SUMMARY_H: f32 = 72.0;
const CHART_H: f32 = 188.0;

/// Logical height of the settings view listing `devices` devices.
/// `expanded`: a device's notification options are open.
pub fn settings_height(devices: usize, expanded: bool) -> f32 {
    HEADER_H + SUBHEAD_H + settings_list_view(devices, expanded) + 24.0 + STARTUP_H + ABOUT_H + 12.0
}

/// Visible height of the settings device list: up to max_rows cards, plus room for the
/// one expanded card's options.
fn settings_list_view(devices: usize, expanded: bool) -> f32 {
    let full = list_h(devices, DEVICE_H) + if expanded { EXPAND_H } else { 0.0 };
    (list_h(devices.min(max_rows()), DEVICE_H) + if expanded { EXPAND_H } else { 0.0 }).min(full)
}

/// Scroll offset that shows all of device `i`'s card once expanded, starting from `scroll`.
pub fn settings_scroll_to(i: usize, devices: usize, scroll: f32) -> f32 {
    let top = i as f32 * (DEVICE_H + ROW_GAP);
    let bottom = top + DEVICE_H + EXPAND_H;
    scroll.max(bottom - settings_list_view(devices, true)).min(top).max(0.0)
}

const ABOUT_H: f32 = 64.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Main,
    Settings,
    /// Battery details and history of `readings[i]`.
    Details(usize),
}

/// What a click (or Enter/Space on the focused target) does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Pin/unpin `readings[i]` to the taskbar.
    Pin(usize),
    /// Settings: the Pin to tray switch of `readings[i]` (same as clicking it in the main view).
    PinSwitch(usize),
    Refresh,
    OpenSettings,
    /// From the details of `readings[i]`: Settings with that device's card open.
    DeviceSettings(usize),
    Back,
    Startup,
    /// Choose the tray icon style of `readings[i]` (opens a menu).
    TrayStyle(usize),
    /// Choose the low-battery alert level for `readings[i]` (opens a menu).
    Alerts(usize),
    /// Open or close the notification options of `readings[i]`.
    Expand(usize),
    /// Toggle the fully-charged notification of `readings[i]`.
    FullCharge(usize),
    /// Toggle whether `readings[i]` is shown.
    Show(usize),
    /// Toggle whether the pinned tray icon of `readings[i]` stays while it is disconnected.
    KeepOffline(usize),
    /// Forget `readings[i]`: its settings and history (asks first, in a menu).
    Remove(usize),
    /// Open the details view of `readings[i]`.
    Details(usize),
    /// Check for updates, or install the update found.
    Update,
    /// Details: show this day (a column of the week chart, ‹ ›) in the history chart.
    Span(Span),
    /// Details: the history chart's Day / 7 days switch (true: the week; false: today).
    Week(bool),
}

/// What the details view's history chart shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Span {
    /// One calendar day, 0:00 to 24:00: 0 = today (where details open), 1 = yesterday, …
    /// (`FlyoutModel::days`).
    Day(u8),
    /// The last 7 calendar days, today included.
    Week,
}

impl Default for Span {
    fn default() -> Self {
        Span::Day(0)
    }
}

/// A local calendar day for the history chart.
#[derive(Clone, Debug, PartialEq)]
pub struct Day {
    /// Unix seconds of its local midnight, and of the next (23 or 25 h later on a daylight
    /// saving change).
    pub start: u64,
    pub end: u64,
    /// Weekday, short ("Mon"), under its column in the week chart.
    pub short: String,
    /// Weekday and date ("Mon, December 14"), or "Today", above the day chart.
    pub long: String,
}

/// Days shown in the week chart.
pub const WEEK_DAYS: usize = 7;

/// A clickable/focusable element, in physical px.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub rect: [f32; 4],
    pub radius: f32,
    pub action: Action,
    /// Visible vertical band (top, bottom) for targets inside a scrolling list.
    pub clip: [f32; 2],
}

impl Target {
    /// Whether (x, y) hits the visible part of the target.
    pub fn hit(&self, x: f32, y: f32) -> bool {
        let b = self.rect;
        x >= b[0] && x < b[0] + b[2] && y >= b[1].max(self.clip[0]) && y < (b[1] + b[3]).min(self.clip[1])
    }
}

pub struct FlyoutModel<'a> {
    pub view: View,
    /// All devices; the main view skips hidden ones.
    pub readings: &'a [Reading],
    pub status: &'a str,
    pub pinned: &'a [String],
    pub hidden: &'a [String],
    /// Alert level per device name (0 = off); devices not listed use the default.
    pub alert_levels: &'a [(String, u8)],
    pub default_alert: u8,
    /// Devices with the fully-charged notification on.
    pub full_alerts: &'a [String],
    /// Per-device "Keep tray icon when disconnected" choices (see `keeps_offline_icon`).
    pub offline_icons: &'a [(String, bool)],
    /// Device whose notification options are open (settings).
    pub expanded: Option<usize>,
    pub startup: bool,
    /// Tray icon style of devices without their own (the style saved before it was per
    /// device, else Number).
    pub tray_style: TrayStyle,
    /// Per-device tray icon styles (Settings → device → Tray icon).
    pub tray_styles: &'a [(String, TrayStyle)],
    /// Indices into the returned targets (from the previous paint).
    pub hover: Option<usize>,
    pub pressed: Option<usize>,
    /// Keyboard focus, only when it should be drawn.
    pub focus: Option<usize>,
    /// The mouse, physical px, while it is over the flyout: over the history chart it
    /// shows the time and level at that point.
    pub pointer: Option<(f32, f32)>,
    /// Scroll offset of the device list, logical px.
    pub scroll: f32,
    /// Time-left text per reading ("About 9 h left").
    pub estimates: &'a [Option<String>],
    /// Last recorded level per reading: a disconnected device shows it, greyed.
    pub last_levels: &'a [Option<u8>],
    /// History of the device in the details view.
    pub history: &'a [crate::history::Sample],
    /// What the history chart shows.
    pub span: Span,
    /// Local days, today first, `WEEK_DAYS` of them (with none, as when the clock can't
    /// say, the chart is empty and has no controls).
    pub days: &'a [Day],
    /// Current time, Unix seconds.
    pub now: u64,
    pub update: &'a crate::updater::Status,
}

pub struct FlyoutOut {
    pub targets: Vec<Target>,
    /// Largest useful scroll offset of the device list, logical px (0 = no scrolling).
    pub max_scroll: f32,
    /// The list's visible band (top, bottom) in physical px.
    pub list_band: [f32; 2],
    /// Where the mouse shows a reading of the history chart (x, y, w, h), physical px.
    pub chart: Option<[f32; 4]>,
}

/// Collects targets in paint order and tells the caller whether each is hovered/pressed.
struct Targets<'a> {
    list: Vec<Target>,
    hover: Option<usize>,
    pressed: Option<usize>,
    /// While drawing a scrolled list: (offset added to y, visible band).
    scrolled: Option<(f32, [f32; 2])>,
    _m: std::marker::PhantomData<&'a ()>,
    /// See `FlyoutOut::chart`.
    chart: Option<[f32; 4]>,
}

impl Targets<'_> {
    /// Registers a target drawn at `rect` (list-canvas coordinates inside a list).
    fn push(&mut self, mut rect: [f32; 4], radius: f32, action: Action) -> (bool, bool) {
        let mut clip = [f32::MIN, f32::MAX];
        if let Some((dy, band)) = self.scrolled {
            rect[1] += dy;
            clip = band;
        }
        let i = self.list.len();
        self.list.push(Target { rect, radius, action, clip });
        (self.hover == Some(i), self.pressed == Some(i))
    }
}

/// Draws a list of items (logical `heights`) through a scrolling viewport `view` high at
/// `y0` on `c`: `item(i, canvas, y, targets)` draws item `i` at `y` of a full-height list
/// canvas. Returns the max scroll and the viewport's band (physical px).
fn scroll_list(
    c: &mut Canvas,
    s: f32,
    t: &Theme,
    tg: &mut Targets,
    y0: f32,
    heights: &[f32],
    view: f32,
    scroll: f32,
    mut item: impl FnMut(usize, &mut Canvas, f32, &mut Targets),
) -> (f32, [f32; 2]) {
    let n = heights.len();
    let full = heights.iter().sum::<f32>() + (n as f32 - 1.0).max(0.0) * ROW_GAP;
    let max_scroll = (full - view).max(0.0);
    let off = (scroll.clamp(0.0, max_scroll) * s).round();
    let band = [y0, y0 + view * s];
    // Only the visible band is drawn: the list canvas is as tall as the band, items are
    // drawn shifted up by the scroll offset, and items wholly outside it go to a one-row
    // scratch canvas instead, which still registers their targets (keyboard focus and
    // screen readers see every item) but draws next to nothing. With many devices this
    // keeps a frame's time and memory to what is on screen.
    let band_h = (band[1] - band[0]).ceil().max(1.0) as usize;
    let mut lc = Canvas::new(c.w, band_h);
    let mut scratch = Canvas::new(c.w, 1);
    #[cfg(test)]
    {
        lc.hide_text = c.hide_text;
        scratch.hide_text = true;
    }
    tg.scrolled = Some((y0, band));
    let mut y = 0.0;
    for i in 0..n {
        let (top, bottom) = (y - off, y - off + heights[i] * s);
        let target = if bottom <= 0.0 || top >= band_h as f32 { &mut scratch } else { &mut lc };
        item(i, target, top, tg);
        y += (heights[i] + ROW_GAP) * s;
    }
    tg.scrolled = None;
    c.composite(&lc, 0, y0 as i32, band_h as i32);
    if max_scroll > 0.0 {
        // Thin WinUI-style scroll indicator at the right edge.
        let track = band[1] - band[0];
        let thumb = (track * view / full).max(16.0 * s);
        let ty = band[0] + (track - thumb) * (off / (max_scroll * s));
        c.rect(c.w as f32 - 6.0 * s, ty, 2.0 * s, thumb, s, t.text3);
    }
    (max_scroll, band)
}

/// Subtle hover/press fill for buttons (WinUI SubtleFillColor).
/// A pin: outline, or filled when pinned. Segoe Fluent's filled pin (E842) is only the
/// head, a blob at 14 px; WinUI layers the fill (E841) under the outline (E718), which
/// keeps the needle.
fn pin_glyph(c: &mut Canvas, size: f32, cx: f32, cy: f32, filled: bool, col: Rgba) {
    if filled {
        c.glyph('\u{E841}', size, cx, cy, col);
    }
    c.glyph('\u{E718}', size, cx, cy, col);
}

fn subtle(c: &mut Canvas, t: &Theme, r: [f32; 4], radius: f32, (hover, press): (bool, bool)) {
    if press {
        c.rect(r[0], r[1], r[2], r[3], radius, t.press);
    } else if hover {
        c.rect(r[0], r[1], r[2], r[3], radius, t.hover);
    }
}

fn card(c: &mut Canvas, t: &Theme, s: f32, [x, y, w, h]: [f32; 4], hover: bool) {
    // The 1 px stroke as a band, and the inside in one pass with the card colour already
    // laid over the stroke colour: the same picture as stroke-then-card, one pass fewer.
    c.ring(x, y, w, h, 8.0 * s, s, t.card_stroke);
    c.rect(x + s, y + s, w - 2.0 * s, h - 2.0 * s, 7.0 * s, over(t.card, t.card_stroke));
    if hover {
        c.rect(x + s, y + s, w - 2.0 * s, h - 2.0 * s, 7.0 * s, t.hover);
    }
}

/// WinUI ToggleSwitch: 40×20 pill; accent fill with the knob on the right when on.
fn toggle(c: &mut Canvas, t: &Theme, s: f32, x: f32, cy: f32, on: bool, hover: bool) {
    let (w, h) = (40.0 * s, 20.0 * s);
    let y = cy - h / 2.0;
    let knob = if hover { 14.0 } else { 12.0 } * s;
    if on {
        c.rect(x, y, w, h, h / 2.0, t.accent);
        let kx = x + w - 10.0 * s;
        c.rect(kx - knob / 2.0, cy - knob / 2.0, knob, knob, knob / 2.0, t.on_accent);
    } else {
        if hover {
            c.rect(x, y, w, h, h / 2.0, t.hover);
        }
        c.ring(x, y, w, h, h / 2.0, s, t.text2);
        let kx = x + 10.0 * s;
        c.rect(kx - knob / 2.0, cy - knob / 2.0, knob, knob, knob / 2.0, t.text2);
    }
}

/// Renders the flyout; returns its clickable targets in paint (= Tab) order.
pub fn render_flyout(c: &mut Canvas, s: f32, t: &Theme, acrylic: bool, m: &FlyoutModel) -> FlyoutOut {
    if !acrylic {
        c.fill(t.fallback_bg);
    } else if t.tint[3] > 0.0 {
        c.fill(t.tint);
    }
    let mut tg = Targets { list: Vec::new(), hover: m.hover, pressed: m.pressed, scrolled: None, _m: std::marker::PhantomData, chart: None };
    let (max_scroll, list_band) = match m.view {
        View::Main => render_main(c, s, t, m, &mut tg),
        View::Settings => render_settings(c, s, t, m, &mut tg),
        View::Details(i) => render_details(c, s, t, m, i, &mut tg),
    };
    // WinUI focus visual: 2 px outer + 1 px inner stroke around the control.
    if let Some(f) = m.focus.and_then(|i| tg.list.get(i)) {
        let ([x, y, w, h], r, g) = (f.rect, f.radius, 2.0 * s);
        c.ring(x - g, y - g, w + 2.0 * g, h + 2.0 * g, r + g, 2.0 * s, t.focus_outer);
        c.ring(x, y, w, h, r, s, t.focus_inner);
    }
    FlyoutOut { targets: tg.list, max_scroll, list_band, chart: tg.chart }
}

fn render_main(c: &mut Canvas, s: f32, t: &Theme, m: &FlyoutModel, tg: &mut Targets) -> (f32, [f32; 2]) {
    let fo = fonts();
    let tr = crate::i18n::tr();
    let w = c.w as f32;
    let h = c.h as f32;

    c.text(&fo.semibold, 14.0 * s, 16.0 * s, 32.0 * s, tr.battery, t.text);

    let y0 = HEADER_H * s;
    let x = 12.0 * s;
    let cw = w - 24.0 * s;
    let visible: Vec<usize> = (0..m.readings.len()).filter(|&i| !m.hidden.contains(&m.readings[i].name)).collect();
    let mut scroll = (0.0, [y0, y0]);
    if visible.is_empty() {
        card(c, t, s, [x, y0, cw, ROW_H * s], false);
        let msg = if m.readings.is_empty() { tr.reading } else { tr.no_devices };
        c.text(&fo.regular, 14.0 * s, x + 16.0 * s, y0 + 40.0 * s, msg, t.text2);
    } else {
        let heights = vec![ROW_H; visible.len()];
        let view = list_h(visible.len().min(max_rows()), ROW_H);
        scroll = scroll_list(c, s, t, tg, y0, &heights, view, m.scroll, |k, c, y, tg| {
            let i = visible[k];
            let r = &m.readings[i];
            let rh = ROW_H * s;
            // The card opens the device's details; its pin button pins it.
            let card_focus = m.focus == Some(tg.list.len());
            let (hovered, _) = tg.push([x, y, cw, rh], 8.0 * s, Action::Details(i));
            card(c, t, s, [x, y, cw, rh], hovered);

            let online = r.state.is_some();
            c.glyph(device_glyph(r), 20.0 * s, x + 28.0 * s, y + 30.0 * s, if online { t.text } else { t.text3 });

            let tx = x + 56.0 * s;
            let right = x + cw - 52.0 * s;
            let name = ellipsize(&fo.regular, 14.0 * s, &r.name, right - tx - 64.0 * s);
            c.text(&fo.regular, 14.0 * s, tx, y + 27.0 * s, &name, if online { t.text } else { t.text2 });

            let pinned = m.pinned.iter().any(|p| *p == r.name);
            let last = m.last_levels.get(i).copied().flatten();
            let pct_w = match (r.state, last) {
                (Some(st), _) => measure(&fo.semibold, 14.0 * s, &format!("{}%", st.level)),
                (None, Some(l)) => measure(&fo.regular, 14.0 * s, &format!("{l}%")),
                (None, None) => measure(&fo.regular, 14.0 * s, "—"),
            };
            // Pin button left of the percentage: the pin shows when pinned, or while the
            // card or the button is hovered or focused.
            let (px, py) = (right - pct_w - 14.0 * s, y + 22.0 * s);
            let pin = [px - 14.0 * s, py - 14.0 * s, 28.0 * s, 28.0 * s];
            let pin_focus = m.focus == Some(tg.list.len());
            let st = tg.push(pin, 4.0 * s, Action::Pin(i));
            subtle(c, t, pin, 4.0 * s, st);
            if pinned {
                pin_glyph(c, 14.0 * s, px, py, true, t.accent);
            } else if hovered || st.0 || st.1 || card_focus || pin_focus {
                c.glyph('\u{E718}', 14.0 * s, px, py, if st.0 || st.1 { t.text } else { t.text2 });
            }

            match r.state {
                Some(st) => {
                    c.text_right(&fo.semibold, 14.0 * s, right, y + 27.0 * s, &format!("{}%", st.level), t.text);
                    let mut sx = tx;
                    if st.charging {
                        c.bolt(sx, y + 35.0 * s, 7.0 * s, 11.0 * s, t.accent, 0.0);
                        sx += 12.0 * s;
                    }
                    let label = if st.charging {
                        tr.charging
                    } else if st.level <= 20 {
                        tr.low
                    } else {
                        tr.on_battery
                    };
                    let label = match m.estimates.get(i).and_then(|e| e.as_deref()) {
                        Some(e) => format!("{label} · {e}"),
                        None => label.to_string(),
                    };
                    let label = ellipsize(&fo.regular, 12.0 * s, &label, right - sx);
                    c.text(&fo.regular, 12.0 * s, sx, y + 45.0 * s, &label, t.text2);

                    // WinUI ProgressBar: 1 px track, 3 px rounded indicator.
                    let by = y + 56.0 * s;
                    let bw = right - tx;
                    c.rect(tx, by + s, bw, s, 0.5 * s, t.track);
                    let fw = (bw * st.level as f32 / 100.0).max(3.0 * s);
                    c.rect(tx, by, fw, 3.0 * s, 1.5 * s, level_color(t, &st));
                }
                None => {
                    // The last known level, greyed, with "Not connected" and a grey bar.
                    let pct = last.map_or("—".to_string(), |l| format!("{l}%"));
                    c.text_right(&fo.regular, 14.0 * s, right, y + 27.0 * s, &pct, t.text2);
                    c.text(&fo.regular, 12.0 * s, tx, y + 45.0 * s, tr.not_connected, t.text2);
                    if let Some(l) = last {
                        let by = y + 56.0 * s;
                        let bw = right - tx;
                        c.rect(tx, by + s, bw, s, 0.5 * s, t.track);
                        c.rect(tx, by, (bw * l as f32 / 100.0).max(3.0 * s), 3.0 * s, 1.5 * s, t.text3);
                    }
                }
            }

            // Chevron: the card leads to details (like a Settings card).
            c.glyph('\u{E76C}', 12.0 * s, x + cw - 26.0 * s, y + rh / 2.0, t.text2);
        });
    }

    // Footer: status text, then settings and refresh buttons.
    let fy = h - FOOTER_H * s;
    c.rect(0.0, fy, w, FOOTER_H * s, 0.0, t.footer);
    c.rect(0.0, fy, w, s.max(1.0), 0.0, t.divider);
    let bs = 36.0 * s;
    let by = fy + (FOOTER_H * s - bs) / 2.0;
    let refresh = [w - 12.0 * s - bs, by, bs, bs];
    let gear = [refresh[0] - 4.0 * s - bs, by, bs, bs];

    let max_w = gear[0] - 24.0 * s;
    let mut lines = m.status.lines();
    match (lines.next(), lines.next()) {
        (Some(a), Some(b)) => {
            c.text(&fo.regular, 12.0 * s, 16.0 * s, fy + 24.0 * s, &ellipsize(&fo.regular, 12.0 * s, a, max_w), t.text2);
            c.text(&fo.regular, 12.0 * s, 16.0 * s, fy + 41.0 * s, &ellipsize(&fo.regular, 12.0 * s, b, max_w), t.text2);
        }
        (Some(a), None) => {
            c.text(&fo.regular, 12.0 * s, 16.0 * s, fy + 32.0 * s, &ellipsize(&fo.regular, 12.0 * s, a, max_w), t.text2);
        }
        _ => {}
    }

    let st = tg.push(gear, 4.0 * s, Action::OpenSettings);
    subtle(c, t, gear, 4.0 * s, st);
    c.glyph('\u{E713}', 16.0 * s, gear[0] + bs / 2.0, gear[1] + bs / 2.0, t.text);
    let st = tg.push(refresh, 4.0 * s, Action::Refresh);
    subtle(c, t, refresh, 4.0 * s, st);
    c.glyph('\u{E72C}', 16.0 * s, refresh[0] + bs / 2.0, refresh[1] + bs / 2.0, t.text);
    scroll
}

/// A ComboBox showing only its value, right-aligned at `right` and centred on `cy`, as
/// wide as the widest of `values`. `on`: value in normal text (else dimmed). Returns its
/// left edge, for the label before it.
#[allow(clippy::too_many_arguments)]
fn combo_box(c: &mut Canvas, t: &Theme, s: f32, tg: &mut Targets, right: f32, cy: f32, values: &[&str], value: &str, on: bool, action: Action) -> f32 {
    let fo = fonts();
    let widest = values.iter().map(|v| measure(&fo.regular, 14.0 * s, v)).fold(0.0, f32::max);
    let combo_w = widest + 12.0 * s + 8.0 * s + 12.0 * s + 10.0 * s; // pad, gap, chevron, pad
    let combo = [right - combo_w, cy - 16.0 * s, combo_w, 32.0 * s];
    let (hover, press) = tg.push(combo, 4.0 * s, action);
    c.rect(combo[0], combo[1], combo[2], combo[3], 4.0 * s, t.card_stroke);
    let inner = [combo[0] + s, combo[1] + s, combo[2] - 2.0 * s, combo[3] - 2.0 * s];
    c.rect(inner[0], inner[1], inner[2], inner[3], 3.0 * s, t.card);
    subtle(c, t, inner, 3.0 * s, (hover, press));
    c.text(&fo.regular, 14.0 * s, combo[0] + 12.0 * s, cy + 5.0 * s, value, if on { t.text } else { t.text2 });
    c.glyph('\u{E70D}', 12.0 * s, combo[0] + combo[2] - 16.0 * s, cy, t.text2);
    combo[0]
}

fn render_settings(c: &mut Canvas, s: f32, t: &Theme, m: &FlyoutModel, tg: &mut Targets) -> (f32, [f32; 2]) {
    let fo = fonts();
    let tr = crate::i18n::tr();
    let w = c.w as f32;

    // Header: back button + title.
    let back = [8.0 * s, 8.0 * s, 36.0 * s, 36.0 * s];
    let st = tg.push(back, 4.0 * s, Action::Back);
    subtle(c, t, back, 4.0 * s, st);
    c.glyph('\u{E72B}', 16.0 * s, back[0] + 18.0 * s, back[1] + 18.0 * s, t.text);
    c.text(&fo.semibold, 14.0 * s, 52.0 * s, 32.0 * s, tr.settings, t.text);

    let x = 12.0 * s;
    let cw = w - 24.0 * s;
    let mut y = HEADER_H * s;

    // Devices
    c.text(&fo.semibold, 14.0 * s, x + 4.0 * s, y + 24.0 * s, tr.devices, t.text);
    y += SUBHEAD_H * s;
    let n = m.readings.len();
    let heights: Vec<f32> = (0..n).map(|i| DEVICE_H + if m.expanded == Some(i) { EXPAND_H } else { 0.0 }).collect();
    let view = settings_list_view(n, m.expanded.is_some_and(|e| e < n));
    let list = scroll_list(c, s, t, tg, y, &heights, view, m.scroll, |i, c, y, tg| {
        let r = &m.readings[i];
        card(c, t, s, [x, y, cw, heights[i] * s], false);
        let online = r.state.is_some();
        c.glyph(device_glyph(r), 16.0 * s, x + 26.0 * s, y + DEVICE_HEAD_H * s / 2.0, if online { t.text } else { t.text3 });

        let right = x + cw - 16.0 * s;

        // Header row: device, and on the right "Show" + toggle (one target).
        let head_cy = y + DEVICE_HEAD_H * s / 2.0;
        let show_w = measure(&fo.regular, 14.0 * s, tr.show).min(cw * 0.35);
        let show_area = [right - 40.0 * s - 12.0 * s - show_w - 8.0 * s, y + 8.0 * s, show_w + 8.0 * s + 12.0 * s + 40.0 * s + 8.0 * s, DEVICE_HEAD_H * s - 16.0 * s];
        let (hover, press) = tg.push(show_area, 4.0 * s, Action::Show(i));
        subtle(c, t, show_area, 4.0 * s, (hover, press));
        let label = ellipsize(&fo.regular, 14.0 * s, tr.show, show_w);
        c.text(&fo.regular, 14.0 * s, show_area[0] + 8.0 * s, head_cy + 5.0 * s, &label, t.text2);
        toggle(c, t, s, right - 40.0 * s, head_cy, !m.hidden.contains(&r.name), hover);
        let name = ellipsize(&fo.regular, 14.0 * s, &r.name, show_area[0] - x - 52.0 * s - 8.0 * s);
        c.text(&fo.regular, 14.0 * s, x + 52.0 * s, head_cy + 5.0 * s, &name, if online { t.text } else { t.text2 });

        // Notifications: an expander row; open, it shows the low-battery level and the
        // fully-charged switch as rows below it (Windows 11 Settings expander).
        let level = m.alert_levels.iter().find(|(n, _)| *n == r.name).map_or(m.default_alert, |&(_, l)| l);
        let full = m.full_alerts.contains(&r.name);
        let open = m.expanded == Some(i);
        let dy = y + DEVICE_HEAD_H * s;
        c.rect(x + s, dy, cw - 2.0 * s, s.max(1.0), 0.0, t.divider);
        let nrow = [x + s, dy + s, cw - 2.0 * s, SUBROW_H * s - 2.0 * s];
        // Closed, the row is the card's bottom: its fill follows the rounded corners.
        let radius = if open { 0.0 } else { 7.0 * s };
        let (hover, press) = tg.push(nrow, radius, Action::Expand(i));
        subtle(c, t, nrow, radius, (hover, press));
        let row_cy = dy + SUBROW_H * s / 2.0;
        c.glyph('\u{E713}', 16.0 * s, x + 26.0 * s, row_cy, t.text);
        c.glyph(if open { '\u{E70E}' } else { '\u{E70D}' }, 12.0 * s, right - 6.0 * s, row_cy, t.text2);
        let value = if level > 0 { format!("{level}%") } else { tr.off.to_string() };
        let label = ellipsize(&fo.regular, 14.0 * s, tr.device_options, right - 24.0 * s - x - 52.0 * s);
        c.text(&fo.regular, 14.0 * s, x + 52.0 * s, row_cy + 5.0 * s, &label, t.text);
        if !open {
            return;
        }

        // Two groups, each under a small heading: Notifications (low battery, fully
        // charged) and Device (tray icon when disconnected, remove).
        let heading = |c: &mut Canvas, dy: f32, text: &str| {
            c.rect(x + s, dy, cw - 2.0 * s, s.max(1.0), 0.0, t.divider);
            let label = ellipsize(&fo.semibold, 12.0 * s, text, right - x - 52.0 * s);
            c.text(&fo.semibold, 12.0 * s, x + 52.0 * s, dy + GROUP_H * s - 10.0 * s, &label, t.text2);
        };

        // Low battery: ComboBox with only the value.
        let dy = dy + SUBROW_H * s;
        heading(c, dy, tr.notifications);
        let dy = dy + GROUP_H * s;
        let row_cy = dy + SUBROW_H * s / 2.0;
        let left = combo_box(c, t, s, tg, right, row_cy, &[tr.off, "50%"], &value, level > 0, Action::Alerts(i));
        let label = ellipsize(&fo.regular, 14.0 * s, tr.low_battery, left - x - 52.0 * s - 8.0 * s);
        c.text(&fo.regular, 14.0 * s, x + 52.0 * s, row_cy + 5.0 * s, &label, t.text);

        // Rows inside a group have no lines between them; only the group headings do.

        // When fully charged: switch (label and switch are one target, like "Show").
        let dy = dy + SUBROW_H * s;
        let row_cy = dy + SUBROW_H * s / 2.0;
        let area = [x + 44.0 * s, dy + 8.0 * s, right + 8.0 * s - x - 44.0 * s, SUBROW_H * s - 16.0 * s];
        let (hover, press) = tg.push(area, 4.0 * s, Action::FullCharge(i));
        subtle(c, t, area, 4.0 * s, (hover, press));
        let label = ellipsize(&fo.regular, 14.0 * s, tr.when_full, right - 40.0 * s - 12.0 * s - x - 52.0 * s);
        c.text(&fo.regular, 14.0 * s, x + 52.0 * s, row_cy + 5.0 * s, &label, t.text);
        toggle(c, t, s, right - 40.0 * s, row_cy, full, hover);

        // Pin to tray: switch (its own tray icon).
        let dy = dy + SUBROW_H * s;
        heading(c, dy, tr.device_group);
        let dy = dy + GROUP_H * s;
        let row_cy = dy + SUBROW_H * s / 2.0;
        let area = [x + 44.0 * s, dy + 8.0 * s, right + 8.0 * s - x - 44.0 * s, SUBROW_H * s - 16.0 * s];
        let (hover, press) = tg.push(area, 4.0 * s, Action::PinSwitch(i));
        subtle(c, t, area, 4.0 * s, (hover, press));
        let label = ellipsize(&fo.regular, 14.0 * s, tr.pin_to_tray, right - 40.0 * s - 12.0 * s - x - 52.0 * s);
        c.text(&fo.regular, 14.0 * s, x + 52.0 * s, row_cy + 5.0 * s, &label, t.text);
        toggle(c, t, s, right - 40.0 * s, row_cy, m.pinned.contains(&r.name), hover);

        // Tray icon style of this device's icon: ComboBox (Number / Ring).
        let dy = dy + SUBROW_H * s;
        let row_cy = dy + SUBROW_H * s / 2.0;
        let style = crate::tray_style_of(&r.name, m.tray_style, m.tray_styles);
        let value = if style == TrayStyle::Ring { tr.style_ring } else { tr.style_number };
        let left = combo_box(c, t, s, tg, right, row_cy, &[tr.style_number, tr.style_ring], value, true, Action::TrayStyle(i));
        let label = ellipsize(&fo.regular, 14.0 * s, tr.tray_icon, left - x - 52.0 * s - 8.0 * s);
        c.text(&fo.regular, 14.0 * s, x + 52.0 * s, row_cy + 5.0 * s, &label, t.text);

        // Keep the pinned tray icon (dimmed, with a ✕) while disconnected: switch.
        let dy = dy + SUBROW_H * s;
        let row_cy = dy + SUBROW_H * s / 2.0;
        let area = [x + 44.0 * s, dy + 8.0 * s, right + 8.0 * s - x - 44.0 * s, SUBROW_H * s - 16.0 * s];
        let (hover, press) = tg.push(area, 4.0 * s, Action::KeepOffline(i));
        subtle(c, t, area, 4.0 * s, (hover, press));
        let label = ellipsize(&fo.regular, 14.0 * s, tr.keep_offline, right - 40.0 * s - 12.0 * s - x - 52.0 * s);
        c.text(&fo.regular, 14.0 * s, x + 52.0 * s, row_cy + 5.0 * s, &label, t.text);
        toggle(c, t, s, right - 40.0 * s, row_cy, crate::keeps_offline_icon(Some(r.kind), &r.name, m.offline_icons), hover);

        // Remove device: a row like a button; asks before forgetting (menu).
        let dy = dy + SUBROW_H * s;
        let row_cy = dy + SUBROW_H * s / 2.0;
        let area = [x + 44.0 * s, dy + 8.0 * s, right + 8.0 * s - x - 44.0 * s, SUBROW_H * s - 16.0 * s];
        let (hover, press) = tg.push(area, 4.0 * s, Action::Remove(i));
        subtle(c, t, area, 4.0 * s, (hover, press));
        let label = ellipsize(&fo.regular, 14.0 * s, tr.remove_device, right - 24.0 * s - x - 52.0 * s);
        c.text(&fo.regular, 14.0 * s, x + 52.0 * s, row_cy + 5.0 * s, &label, t.text);
        c.glyph('\u{E74D}', 16.0 * s, right - 8.0 * s, row_cy, t.text2);
    });

    // Bottom: app settings in a footer band below a full-width divider, set apart from the
    // device list like the main view's footer.
    let fy = list.1[1] + 12.0 * s;
    c.rect(0.0, fy, w, c.h as f32 - fy, 0.0, t.footer);
    c.rect(0.0, fy, w, s.max(1.0), 0.0, t.divider);
    let mut y = fy + 12.0 * s;


    let r = [x, y, cw, (STARTUP_H - 4.0) * s];
    let (hover, _) = tg.push(r, 8.0 * s, Action::Startup);
    card(c, t, s, r, hover);
    let cy = y + r[3] / 2.0;
    c.glyph('\u{E7E8}', 16.0 * s, x + 26.0 * s, cy, t.text);
    let tx = x + cw - 16.0 * s - 40.0 * s;
    let label = ellipsize(&fo.regular, 14.0 * s, tr.start_with_windows, tx - x - 64.0 * s);
    c.text(&fo.regular, 14.0 * s, x + 52.0 * s, cy + 5.0 * s, &label, t.text);
    toggle(c, t, s, tx, cy, m.startup, false);
    y += STARTUP_H * s;

    // Updates: one clickable card like a Windows Settings card. Title = what a click does
    // (or what was found), subtitle = version and status, trailing icon.
    use crate::updater::Status;
    let ah = ABOUT_H * s;
    let r = [x, y, cw, ah];
    let busy = matches!(m.update, Status::Checking | Status::Downloading);
    let (hover, press) = tg.push(r, 8.0 * s, Action::Update);
    card(c, t, s, r, hover && !busy);
    if press && !busy {
        c.rect(x + s, y + s, cw - 2.0 * s, ah - 2.0 * s, 7.0 * s, t.press);
    }
    let cy = y + ah / 2.0;
    c.glyph('\u{E946}', 16.0 * s, x + 26.0 * s, cy, t.text);
    let (title, title_col) = match m.update {
        Status::Available(r) => (tr.update_available.replace("{}", &r.version), t.accent),
        Status::Checking => (tr.checking.to_string(), t.text2),
        Status::Downloading => (tr.downloading.to_string(), t.text2),
        _ => (tr.check_updates.to_string(), t.text),
    };
    let version = tr.version.replace("{}", crate::updater::CURRENT);
    let (sub, sub_col) = match m.update {
        Status::UpToDate => (format!("{version} · {}", tr.up_to_date), t.text2),
        Status::Failed => (format!("{version} · {}", tr.check_failed), t.critical),
        Status::InstallFailed => (format!("{version} · {}", tr.update_failed), t.critical),
        Status::Available(_) => (format!("{version} · {}", tr.update), t.text2),
        _ => (version, t.text2),
    };
    // Trailing icon: sync (check), download in an accent circle (update available).
    let ix = x + cw - 32.0 * s;
    match m.update {
        Status::Available(_) => {
            c.rect(ix - 14.0 * s, cy - 14.0 * s, 28.0 * s, 28.0 * s, 14.0 * s, t.accent);
            c.glyph('\u{E896}', 14.0 * s, ix, cy, t.on_accent);
        }
        _ => c.glyph('\u{E895}', 14.0 * s, ix, cy, if busy { t.text3 } else { t.text2 }),
    }
    let tx = x + 52.0 * s;
    let max = ix - 20.0 * s - tx;
    c.text(&fo.regular, 14.0 * s, tx, cy - 3.0 * s, &ellipsize(&fo.regular, 14.0 * s, &title, max), title_col);
    c.text(&fo.regular, 12.0 * s, tx, cy + 15.0 * s, &ellipsize(&fo.regular, 12.0 * s, &sub, max), sub_col);
    list
}

// ----------------------------------------------------------------- menu ---

const MENU_PAD: f32 = 4.0;
const MENU_ITEM_H: f32 = 32.0;
const MENU_SEP_H: f32 = 9.0;

fn menu_text_x(items: &[crate::menu::Item]) -> f32 {
    // Icon / check column only when some item uses it.
    if items.iter().any(|i| i.glyph.is_some()) { 44.0 } else { 40.0 }
}

/// Logical size of a menu with these items.
pub fn menu_size(items: &[crate::menu::Item]) -> (f32, f32) {
    let fo = fonts();
    let text_w = items.iter().map(|i| measure(&fo.regular, 14.0, &i.label)).fold(0.0, f32::max);
    let h: f32 = items.iter().map(|i| if i.id == 0 { MENU_SEP_H } else { MENU_ITEM_H }).sum();
    ((menu_text_x(items) + text_w + 28.0).max(120.0), h + 2.0 * MENU_PAD)
}

/// Logical y of the centre of item `k`, from the menu's top.
pub fn menu_item_center(items: &[crate::menu::Item], k: usize) -> f32 {
    let before: f32 = items[..k].iter().map(|i| if i.id == 0 { MENU_SEP_H } else { MENU_ITEM_H }).sum();
    MENU_PAD + before + MENU_ITEM_H / 2.0
}

/// WinUI MenuFlyout: items with optional Fluent icon, a check mark on `checked`, hover
/// highlight. Returns each item's rect (physical px).
pub fn render_menu(
    c: &mut Canvas,
    s: f32,
    t: &Theme,
    acrylic: bool,
    items: &[crate::menu::Item],
    checked: Option<u32>,
    hover: Option<usize>,
) -> Vec<[f32; 4]> {
    if !acrylic {
        c.fill(t.fallback_bg);
    } else if t.tint[3] > 0.0 {
        c.fill(t.tint);
    }
    let fo = fonts();
    let w = c.w as f32;
    let tx = menu_text_x(items) * s;
    let mut y = MENU_PAD * s;
    let mut rows = Vec::new();
    for (k, it) in items.iter().enumerate() {
        if it.id == 0 {
            let h = MENU_SEP_H * s;
            rows.push([0.0, y, w, h]);
            c.rect(0.0, y + (h / 2.0).floor(), w, s.max(1.0), 0.0, t.divider);
            y += h;
            continue;
        }
        let h = MENU_ITEM_H * s;
        let r = [4.0 * s, y + 2.0 * s, w - 8.0 * s, h - 4.0 * s];
        rows.push([0.0, y, w, h]);
        if hover == Some(k) {
            c.rect(r[0], r[1], r[2], r[3], 4.0 * s, t.hover);
        }
        let cy = y + h / 2.0;
        if checked == Some(it.id) {
            // Selection indicator: accent pill (as in WinUI list selection) + check mark.
            c.rect(r[0], cy - 8.0 * s, 3.0 * s, 16.0 * s, 1.5 * s, t.accent);
            c.glyph('\u{E73E}', 12.0 * s, 22.0 * s, cy, t.text);
        } else if let Some(g) = it.glyph {
            c.glyph(g, 16.0 * s, 24.0 * s, cy, t.text);
        }
        let label = ellipsize(&fo.regular, 14.0 * s, &it.label, w - tx - 16.0 * s);
        c.text(&fo.regular, 14.0 * s, tx, cy + 5.0 * s, &label, t.text);
        y += h;
    }
    rows
}

/// A point of the history chart: a sample, or where the window cuts a line between two.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartPoint {
    pub t: u64,
    pub level: f32,
    pub charging: bool,
    /// Made by cutting at the window's edge, not a real sample.
    pub cut: bool,
}

/// The lines the chart draws for the time window `t0..=t1`: runs of samples without gaps
/// (`GAP`), a connected device's last run carried on to `now` (its current state), each
/// cut exactly at the window's edges (the level there interpolated). Runs of one point
/// are left out: they draw nothing.
pub fn chart_runs(history: &[crate::history::Sample], now: Option<crate::history::Sample>, t0: u64, t1: u64) -> Vec<Vec<ChartPoint>> {
    use crate::history::{GAP, Sample};
    let mut runs: Vec<Vec<Sample>> = Vec::new();
    // Only samples that can reach the window: one before it and one after it at most.
    let from = history.partition_point(|p| p.t < t0).saturating_sub(1);
    let to = (history.partition_point(|p| p.t <= t1) + 1).min(history.len());
    for (k, p) in history[from..to].iter().enumerate() {
        if k == 0 || p.t.saturating_sub(history[from + k - 1].t) > GAP {
            runs.push(Vec::new());
        }
        runs.last_mut().unwrap().push(*p);
    }
    if let (Some(now), true) = (now, to == history.len()) {
        if let Some(run) = runs.last_mut().filter(|run| run.last().is_some_and(|l| now.t >= l.t && now.t - l.t <= GAP)) {
            run.push(now);
        }
    }
    let at = |a: &Sample, b: &Sample, tm: u64| {
        let k = if b.t > a.t { (tm - a.t) as f32 / (b.t - a.t) as f32 } else { 0.0 };
        ChartPoint { t: tm, level: a.level as f32 + (b.level as f32 - a.level as f32) * k, charging: a.charging, cut: true }
    };
    runs.iter()
        .filter_map(|run| {
            let mut out = Vec::new();
            for (k, p) in run.iter().enumerate() {
                if k > 0 {
                    let a = &run[k - 1];
                    if a.t < t0 && p.t > t0 {
                        out.push(at(a, p, t0));
                    }
                }
                if (t0..=t1).contains(&p.t) {
                    out.push(ChartPoint { t: p.t, level: p.level as f32, charging: p.charging, cut: false });
                }
                if k > 0 {
                    let a = &run[k - 1];
                    if a.t < t1 && p.t > t1 {
                        out.push(at(a, p, t1));
                    }
                }
            }
            (out.len() > 1).then_some(out)
        })
        .collect()
}

/// The stretches of the window `t0..=t1` when the device was disconnected, as straight
/// lines from its level before to its level after: between samples more than `GAP` apart,
/// and from its last sample to `now_t` when it is disconnected (to its current level when
/// it came back after a gap). Cut at the window's edges like `chart_runs`.
pub fn chart_gaps(history: &[crate::history::Sample], now: Option<crate::history::Sample>, now_t: u64, t0: u64, t1: u64) -> Vec<[ChartPoint; 2]> {
    use crate::history::{GAP, Sample};
    let point = |p: &Sample| ChartPoint { t: p.t, level: p.level as f32, charging: false, cut: false };
    let mut gaps: Vec<[ChartPoint; 2]> = Vec::new();
    let from = history.partition_point(|p| p.t < t0).saturating_sub(1);
    let to = (history.partition_point(|p| p.t <= t1) + 1).min(history.len());
    for w in history[from..to].windows(2) {
        if w[1].t.saturating_sub(w[0].t) > GAP {
            gaps.push([point(&w[0]), point(&w[1])]);
        }
    }
    if let (Some(last), true) = (history.last(), to == history.len()) {
        match now {
            Some(n) if n.t > last.t + GAP => gaps.push([point(last), point(&n)]),
            None if now_t > last.t => gaps.push([point(last), ChartPoint { t: now_t, ..point(last) }]),
            _ => {}
        }
    }
    gaps.into_iter()
        .filter(|[a, b]| a.t < t1 && b.t > t0)
        .map(|[a, b]| {
            let at = |tm: u64| {
                let k = (tm - a.t) as f32 / (b.t - a.t).max(1) as f32;
                ChartPoint { t: tm, level: a.level + (b.level - a.level) * k, charging: false, cut: true }
            };
            [if a.t < t0 { at(t0) } else { a }, if b.t > t1 { at(t1) } else { b }]
        })
        .collect()
}

/// Thick polyline as quads with round joints.
fn polyline(c: &mut Canvas, pts: &[(f32, f32)], width: f32, col: Rgba) {
    let r = width / 2.0;
    for w in pts.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len = (dx * dx + dy * dy).sqrt().max(1e-3);
        let (nx, ny) = (-dy / len * r, dx / len * r);
        c.poly(&[(x0 + nx, y0 + ny), (x1 + nx, y1 + ny), (x1 - nx, y1 - ny), (x0 - nx, y0 - ny)], col, false);
    }
    for &(x, y) in pts {
        c.rect(x - r, y - r, width, width, r, col);
    }
}

fn render_details(c: &mut Canvas, s: f32, t: &Theme, m: &FlyoutModel, i: usize, tg: &mut Targets) -> (f32, [f32; 2]) {
    let fo = fonts();
    let tr = crate::i18n::tr();
    let w = c.w as f32;
    let Some(r) = m.readings.get(i) else { return (0.0, [0.0, 0.0]) };

    // Header: back button + device name.
    let back = [8.0 * s, 8.0 * s, 36.0 * s, 36.0 * s];
    let st = tg.push(back, 4.0 * s, Action::Back);
    subtle(c, t, back, 4.0 * s, st);
    c.glyph('\u{E72B}', 16.0 * s, back[0] + 18.0 * s, back[1] + 18.0 * s, t.text);
    // Pin to the taskbar, and settings for this device, top right.
    let pin = [w - 84.0 * s, 8.0 * s, 36.0 * s, 36.0 * s];
    let st = tg.push(pin, 4.0 * s, Action::Pin(i));
    subtle(c, t, pin, 4.0 * s, st);
    let pinned = m.pinned.iter().any(|p| *p == r.name);
    pin_glyph(c, 16.0 * s, pin[0] + 18.0 * s, pin[1] + 18.0 * s, pinned, if pinned { t.accent } else { t.text });
    let gear = [w - 44.0 * s, 8.0 * s, 36.0 * s, 36.0 * s];
    let st = tg.push(gear, 4.0 * s, Action::DeviceSettings(i));
    subtle(c, t, gear, 4.0 * s, st);
    c.glyph('\u{E713}', 16.0 * s, gear[0] + 18.0 * s, gear[1] + 18.0 * s, t.text);
    let title = ellipsize(&fo.semibold, 14.0 * s, &r.name, pin[0] - 8.0 * s - 52.0 * s);
    c.text(&fo.semibold, 14.0 * s, 52.0 * s, 32.0 * s, &title, t.text);

    let x = 12.0 * s;
    let cw = w - 24.0 * s;
    let mut y = HEADER_H * s;

    // Summary: icon, big percentage, state and estimate.
    let sh = SUMMARY_H * s;
    card(c, t, s, [x, y, cw, sh], false);
    let online = r.state.is_some();
    c.glyph(device_glyph(r), 24.0 * s, x + 32.0 * s, y + sh / 2.0, if online { t.text } else { t.text3 });
    let tx = x + 64.0 * s;
    match r.state {
        Some(st) => {
            let pct = format!("{}%", st.level);
            c.text(&fo.semibold, 28.0 * s, tx, y + 46.0 * s, &pct, t.text);
            let px = tx + measure(&fo.semibold, 28.0 * s, &pct) + 16.0 * s;
            let state = if st.charging { tr.charging } else if st.level <= 20 { tr.low } else { tr.on_battery };
            let est = m.estimates.get(i).and_then(|e| e.as_deref());
            let right = x + cw - 16.0 * s;
            let line1 = ellipsize(&fo.regular, 14.0 * s, state, right - px);
            if let Some(e) = est {
                c.text(&fo.regular, 14.0 * s, px, y + 32.0 * s, &line1, t.text);
                c.text(&fo.regular, 12.0 * s, px, y + 51.0 * s, &ellipsize(&fo.regular, 12.0 * s, e, right - px), t.text2);
            } else {
                c.text(&fo.regular, 14.0 * s, px, y + 41.0 * s, &line1, t.text);
            }
        }
        None => match m.last_levels.get(i).copied().flatten() {
            // The last known level, greyed, then "Not connected".
            Some(l) => {
                let pct = format!("{l}%");
                c.text(&fo.semibold, 28.0 * s, tx, y + 46.0 * s, &pct, t.text3);
                let px = tx + measure(&fo.semibold, 28.0 * s, &pct) + 16.0 * s;
                let line = ellipsize(&fo.regular, 14.0 * s, tr.not_connected, x + cw - 16.0 * s - px);
                c.text(&fo.regular, 14.0 * s, px, y + 41.0 * s, &line, t.text2);
            }
            None => {
                c.text(&fo.regular, 14.0 * s, tx, y + sh / 2.0 + 5.0 * s, tr.not_connected, t.text2);
            }
        },
    }
    y += sh + 8.0 * s;

    // History chart, 0–100 %, gridlines at 0/50/100, breaks at gaps. Header: one day
    // between ‹ › (older to the left), or the title for the week, and the Day / 7 days
    // switch.
    let chh = CHART_H * s;
    card(c, t, s, [x, y, cw, chh], false);
    let days = &m.days[..m.days.len().min(WEEK_DAYS)];
    if days.is_empty() {
        c.text(&fo.semibold, 14.0 * s, x + 16.0 * s, y + 28.0 * s, tr.history, t.text);
        let msg = ellipsize(&fo.regular, 12.0 * s, tr.no_history, cw - 32.0 * s);
        let mw = measure(&fo.regular, 12.0 * s, &msg);
        c.text(&fo.regular, 12.0 * s, x + (cw - mw) / 2.0, y + chh / 2.0 + 4.0 * s, &msg, t.text2);
        return (0.0, [0.0, 0.0]);
    }
    let span = match m.span {
        Span::Day(n) if n as usize >= days.len() => Span::Day(0),
        sp => sp,
    };
    let seg_h = 28.0 * s;
    let seg_y = y + 10.0 * s;
    let seg_labels = [(false, tr.range_day), (true, tr.range_week)];
    let seg_w = seg_labels.iter().map(|(_, l)| measure(&fo.regular, 12.0 * s, l)).fold(0.0, f32::max) + 14.0 * s;
    let seg_x = x + cw - 12.0 * s - 2.0 * seg_w;
    c.ring(seg_x, seg_y, 2.0 * seg_w, seg_h, 4.0 * s, s, t.card_stroke);
    for (k, &(week, label)) in seg_labels.iter().enumerate() {
        let r = [seg_x + k as f32 * seg_w, seg_y, seg_w, seg_h];
        let on = week == (span == Span::Week);
        let st = tg.push(r, 4.0 * s, Action::Week(week));
        if on {
            c.rect(r[0] + 2.0 * s, r[1] + 2.0 * s, r[2] - 4.0 * s, r[3] - 4.0 * s, 3.0 * s, t.accent);
        } else {
            subtle(c, t, [r[0] + 2.0 * s, r[1] + 2.0 * s, r[2] - 4.0 * s, r[3] - 4.0 * s], 3.0 * s, st);
        }
        let lw = measure(&fo.regular, 12.0 * s, label);
        c.text(&fo.regular, 12.0 * s, r[0] + (seg_w - lw) / 2.0, seg_y + seg_h / 2.0 + 4.0 * s, label, if on { t.on_accent } else { t.text });
    }
    if let Span::Day(n) = span {
        // A button that would leave the kept days isn't there.
        let n = n as usize;
        let b = 24.0 * s;
        let prev = [x + 8.0 * s, seg_y + 2.0 * s, b, b];
        let next_x = seg_x - 6.0 * s - b;
        if n + 1 < days.len() {
            let st = tg.push(prev, 4.0 * s, Action::Span(Span::Day(n as u8 + 1)));
            subtle(c, t, prev, 4.0 * s, st);
            c.glyph('\u{E76B}', 12.0 * s, prev[0] + b / 2.0, prev[1] + b / 2.0, t.text);
        }
        if n > 0 {
            let next = [next_x, seg_y + 2.0 * s, b, b];
            let st = tg.push(next, 4.0 * s, Action::Span(Span::Day(n as u8 - 1)));
            subtle(c, t, next, 4.0 * s, st);
            c.glyph('\u{E76C}', 12.0 * s, next[0] + b / 2.0, next[1] + b / 2.0, t.text);
        }
        let lx = prev[0] + b + 2.0 * s;
        let room = next_x - 2.0 * s - lx;
        let label = ellipsize(&fo.semibold, 14.0 * s, &days[n].long, room);
        let lw = measure(&fo.semibold, 14.0 * s, &label);
        c.text(&fo.semibold, 14.0 * s, lx + (room - lw).max(0.0) / 2.0, y + 28.0 * s, &label, t.text);
    } else {
        let title = ellipsize(&fo.semibold, 14.0 * s, tr.history, seg_x - 8.0 * s - (x + 16.0 * s));
        c.text(&fo.semibold, 14.0 * s, x + 16.0 * s, y + 28.0 * s, &title, t.text);
    }
    let label_w = measure(&fo.regular, 12.0 * s, "100%");
    let gx0 = x + 16.0 * s + label_w + 8.0 * s;
    let gx1 = x + cw - 16.0 * s;
    let gy0 = y + 48.0 * s;
    let gy1 = y + chh - 36.0 * s;
    for (lvl, label) in [(100.0, "100%"), (50.0, "50%"), (0.0, "0%")] {
        let gy = gy1 - (gy1 - gy0) * lvl / 100.0;
        c.rect(gx0, gy, gx1 - gx0, s.max(1.0), 0.0, t.divider);
        c.text_right(&fo.regular, 12.0 * s, gx0 - 8.0 * s, gy + 4.0 * s, label, t.text2);
    }
    let (t0, t1) = match span {
        Span::Week => (days[days.len() - 1].start, days[0].end),
        Span::Day(n) => (days[n as usize].start, days[n as usize].end),
    };
    let xat = |tm: u64| gx0 + (gx1 - gx0) * ((tm.saturating_sub(t0)) as f32 / (t1 - t0).max(1) as f32).clamp(0.0, 1.0);
    let ly = gy1 + 20.0 * s;
    match span {
        Span::Week => {
            // A column per day, oldest first, each one a button to that day's chart.
            for (n, d) in days.iter().enumerate().rev() {
                let (cx0, cx1) = (xat(d.start), xat(d.end));
                let col = [cx0, gy0 - 4.0 * s, cx1 - cx0, ly + 8.0 * s - (gy0 - 4.0 * s)];
                let st = tg.push(col, 4.0 * s, Action::Span(Span::Day(n as u8)));
                subtle(c, t, col, 4.0 * s, st);
                if n + 1 < days.len() {
                    c.rect(cx0, gy0, s.max(1.0), gy1 - gy0, 0.0, t.divider);
                }
                let label = ellipsize(&fo.regular, 12.0 * s, &d.short, cx1 - cx0 - 2.0 * s);
                let lw = measure(&fo.regular, 12.0 * s, &label);
                c.text(&fo.regular, 12.0 * s, (cx0 + cx1 - lw) / 2.0, ly, &label, if n == 0 { t.text } else { t.text2 });
            }
        }
        Span::Day(_) => {
            // Every 6 hours; the day may be 23 or 25 h long, so place them by time.
            for (k, label) in ["0:00", "6:00", "12:00", "18:00", "24:00"].iter().enumerate() {
                let lx = if k == 4 { gx1 } else { xat(t0 + k as u64 * 6 * 3600) };
                let lw = measure(&fo.regular, 12.0 * s, label);
                let lx = match k {
                    0 => lx,
                    4 => lx - lw,
                    _ => lx - lw / 2.0,
                };
                c.text(&fo.regular, 12.0 * s, lx, ly, label, t.text2);
                if (1..4).contains(&k) {
                    c.rect(xat(t0 + k as u64 * 6 * 3600), gy0, s.max(1.0), gy1 - gy0, 0.0, t.divider);
                }
            }
        }
    }

    let now_state = r.state.map(|st| crate::history::Sample { t: m.now, level: st.level, charging: st.charging });
    let runs = chart_runs(m.history, now_state, t0, t1);
    let gaps = chart_gaps(m.history, now_state, m.now, t0, t1);
    let pos = |p: &ChartPoint| (xat(p.t), gy1 - (gy1 - gy0) * p.level / 100.0);
    if runs.is_empty() && gaps.is_empty() {
        let msg = ellipsize(&fo.regular, 12.0 * s, tr.no_history, gx1 - gx0 - 16.0 * s);
        let mw = measure(&fo.regular, 12.0 * s, &msg);
        c.text(&fo.regular, 12.0 * s, (gx0 + gx1 - mw) / 2.0, (gy0 + gy1) / 2.0 + 4.0 * s, &msg, t.text2);
    }
    // Disconnected: greyed out, under the coloured lines.
    let grey_fill = [t.text3[0], t.text3[1], t.text3[2], 0.12];
    for [a, b] in &gaps {
        let (pa, pb) = (pos(a), pos(b));
        c.poly(&[pa, pb, (pb.0, gy1), (pa.0, gy1)], grey_fill, false);
        polyline(c, &[pa, pb], 1.5 * s, t.text3);
    }
    // Discharging in the accent colour, charging in green (from a point that says
    // charging to the next).
    let shade = |col: Rgba| [col[0], col[1], col[2], 0.22];
    for run in &runs {
        for (charging, line) in chart_stretches(run, &pos) {
            let col = if charging { t.success } else { t.accent };
            let mut area = line.clone();
            area.push((line.last().unwrap().0, gy1));
            area.push((line[0].0, gy1));
            c.poly(&area, shade(col), false);
            polyline(c, &line, 2.0 * s, col);
        }
        // Charging stretches: bolt markers above the line where charging starts (not
        // where the window cuts into a stretch), at most one per 12 px.
        let mut last_bolt = f32::MIN;
        for (k, p) in run.iter().enumerate() {
            if p.charging && !p.cut && (k == 0 || !run[k - 1].charging) {
                let (px, py) = pos(p);
                if px - last_bolt >= 12.0 * s {
                    c.bolt(px - 3.5 * s, (py - 16.0 * s).max(gy0 - 8.0 * s), 7.0 * s, 11.0 * s, t.text, 0.0);
                    last_bolt = px;
                }
            }
        }
    }

    // The mouse over the chart: a line at that moment, the level there, and a label with
    // the time ("14:30", "Tue 14:30" in the week) and level. Not past now.
    let zone = [gx0, gy0 - 8.0 * s, gx1 - gx0, ly + 8.0 * s - (gy0 - 8.0 * s)];
    tg.chart = Some(zone);
    let inside = |(px, py): (f32, f32)| px >= zone[0] && px <= zone[0] + zone[2] && py >= zone[1] && py <= zone[1] + zone[3];
    if let Some((px, _)) = m.pointer.filter(|&p| inside(p)) {
        // Rounded to a step no finer than a physical pixel: 5 min on a day, 30 on the week.
        let per_px = (t1 - t0) as f32 / (gx1 - gx0).max(1.0);
        let step = [60u64, 300, 600, 900, 1800, 3600].into_iter().find(|&st| st as f32 >= per_px).unwrap_or(3600);
        let raw = ((px - gx0) / (gx1 - gx0)).clamp(0.0, 1.0) as f64 * (t1 - t0) as f64;
        let tm = (t0 + ((raw / step as f64).round() as u64 * step)).min(t1);
        // The chart's right edge is the end of its last day: 24:00.
        let day = days.iter().find(|d| d.start <= tm && tm < d.end).or_else(|| days.iter().find(|d| d.end == tm));
        if let Some(day) = day.filter(|_| tm <= m.now) {
            // Clock time from the day's start, like the axis (off by the jump on the day
            // a daylight saving change happens, after it).
            let secs = tm - day.start;
            let clock = format!("{}:{:02}", secs / 3600, secs / 60 % 60);
            let time = if span == Span::Week { format!("{} {clock}", day.short) } else { clock };
            let value = chart_value(&runs, tm);
            // In a disconnected stretch: the grey line's height, and "Not connected".
            let off = value.is_none().then(|| gap_value(&gaps, tm)).flatten();
            let mx = xat(tm).round();
            c.rect(mx, gy0, s.max(1.0), gy1 - gy0, 0.0, t.text3);
            let bg = over(over(t.card, t.card_stroke), t.fallback_bg);
            let dot_y = value.map(|(level, _)| level).or(off).map(|level| gy1 - (gy1 - gy0) * level / 100.0);
            if let Some(dy) = dot_y {
                c.rect(mx - 5.0 * s, dy - 5.0 * s, 10.0 * s, 10.0 * s, 5.0 * s, bg);
                c.rect(mx - 3.5 * s, dy - 3.5 * s, 7.0 * s, 7.0 * s, 3.5 * s, if off.is_some() {
                    t.text3
                } else if value.is_some_and(|(_, ch)| ch) {
                    t.success
                } else {
                    t.accent
                });
            }
            let pct = value.map(|(level, _)| format!("{}%", level.round() as u8));
            let charging = value.is_some_and(|(_, ch)| ch);
            let pad = 8.0 * s;
            let tw = measure(&fo.regular, 12.0 * s, &time);
            let pw = match (&pct, off) {
                (Some(p), _) => measure(&fo.semibold, 12.0 * s, p) + 8.0 * s,
                (None, Some(_)) => measure(&fo.regular, 12.0 * s, tr.not_connected) + 8.0 * s,
                _ => 0.0,
            };
            let bw_ = if charging { 10.0 * s } else { 0.0 };
            let (bw, bh) = (tw + pw + bw_ + 2.0 * pad, 24.0 * s);
            let bx = (mx - bw / 2.0).clamp(gx0, (gx1 - bw).max(gx0));
            // Above the dot, or below it near the top; at the top without a level.
            let by = match dot_y {
                Some(dy) if dy - 10.0 * s - bh >= gy0 - 8.0 * s => dy - 10.0 * s - bh,
                Some(dy) => dy + 10.0 * s,
                None => gy0,
            };
            c.ring(bx, by, bw, bh, 4.0 * s, s, t.card_stroke);
            c.rect(bx + s, by + s, bw - 2.0 * s, bh - 2.0 * s, 3.0 * s, bg);
            let base = by + bh / 2.0 + 4.0 * s;
            let mut tx = bx + pad;
            c.text(&fo.regular, 12.0 * s, tx, base, &time, t.text2);
            tx += tw + 8.0 * s;
            if charging {
                c.bolt(tx, by + 6.5 * s, 7.0 * s, 11.0 * s, t.text, 0.0);
                tx += bw_;
            }
            if let Some(p) = &pct {
                c.text(&fo.semibold, 12.0 * s, tx, base, p, t.text);
            } else if off.is_some() {
                c.text(&fo.regular, 12.0 * s, tx, base, tr.not_connected, t.text);
            }
        }
    }
    (0.0, [0.0, 0.0])
}

/// A run's line split where charging starts and stops, as (charging, points) stretches
/// that share their end points, thinned to at most one point per pixel column (a week
/// can hold thousands of samples) without losing a change. The segment after a point is
/// charging if that point says so.
pub fn chart_stretches(run: &[ChartPoint], pos: impl Fn(&ChartPoint) -> (f32, f32)) -> Vec<(bool, Vec<(f32, f32)>)> {
    let mut out: Vec<(bool, Vec<(f32, f32)>)> = Vec::new();
    for (k, p) in run.iter().enumerate() {
        let q = pos(p);
        // The segment ending here has the previous point's state.
        let state = run[k.saturating_sub(1)].charging;
        match out.last_mut() {
            Some((st, line)) if *st == state => match line.last() {
                // The new point replaces one less than a pixel before it (never the stretch's first).
                Some(l) if q.0 - l.0 < 1.0 && line.len() > 1 => *line.last_mut().unwrap() = q,
                _ => line.push(q),
            },
            _ => {
                let start = out.last().and_then(|(_, l)| l.last().copied());
                out.push((state, start.into_iter().chain([q]).collect()));
            }
        }
    }
    out.retain(|(_, l)| l.len() > 1);
    out
}

/// The height of the grey line at `tm` in a disconnected stretch (`chart_gaps`).
pub fn gap_value(gaps: &[[ChartPoint; 2]], tm: u64) -> Option<f32> {
    let [a, b] = gaps.iter().find(|[a, b]| a.t <= tm && tm <= b.t)?;
    Some(a.level + (b.level - a.level) * (tm - a.t) as f32 / (b.t - a.t).max(1) as f32)
}

/// The level (and whether charging) the chart's line shows at `tm`, interpolated between
/// its points; None where there is no line (a gap, before the history, after now).
pub fn chart_value(runs: &[Vec<ChartPoint>], tm: u64) -> Option<(f32, bool)> {
    let run = runs.iter().find(|r| r.first().is_some_and(|p| p.t <= tm) && r.last().is_some_and(|p| tm <= p.t))?;
    let k = run.partition_point(|p| p.t <= tm);
    let a = &run[k.saturating_sub(1)];
    let Some(b) = run.get(k) else { return Some((a.level, a.charging)) };
    let f = (tm - a.t) as f32 / (b.t - a.t).max(1) as f32;
    Some((a.level + (b.level - a.level) * f, a.charging))
}

#[cfg(test)]
mod chart_tests {
    use super::{ChartPoint, chart_runs};
    use crate::history::{GAP, Sample};

    fn smp(t: u64, level: u8) -> Sample {
        Sample { t, level, charging: false }
    }

    fn levels(run: &[ChartPoint]) -> Vec<(u64, f32)> {
        run.iter().map(|p| (p.t, p.level)).collect()
    }

    #[test]
    fn the_level_at_a_time_is_read_off_the_line() {
        use super::chart_value;
        let p = |t, level, charging| ChartPoint { t, level, charging, cut: false };
        let runs = vec![vec![p(100, 80.0, false), p(200, 60.0, true), p(300, 70.0, true)], vec![p(1000, 50.0, false), p(1100, 40.0, false)]];
        assert_eq!(chart_value(&runs, 100), Some((80.0, false)));
        assert_eq!(chart_value(&runs, 150), Some((70.0, false)), "halfway between two points");
        assert_eq!(chart_value(&runs, 250), Some((65.0, true)), "charging from the point before");
        assert_eq!(chart_value(&runs, 300), Some((70.0, true)), "the run's last point");
        assert_eq!(chart_value(&runs, 1050), Some((45.0, false)), "the second run");
        for none in [0, 99, 301, 999, 1101] {
            assert_eq!(chart_value(&runs, none), None, "{none}: no line there");
        }
        assert_eq!(chart_value(&[], 100), None);
    }

    #[test]
    fn disconnected_stretches_are_found_and_cut() {
        use super::{chart_gaps, gap_value};
        let far = GAP + 1;
        let h = [smp(0, 80), smp(600, 79), smp(600 + far, 60), smp(1200 + far, 59)];
        let span = |g: &[[ChartPoint; 2]]| g.iter().map(|[a, b]| (a.t, a.level, b.t, b.level)).collect::<Vec<_>>();
        let connected = Some(Sample { t: 1300 + far, level: 58, charging: false });
        // Between samples too far apart; none while connected since.
        assert_eq!(span(&chart_gaps(&h, connected, 1300 + far, 0, 10_000)), vec![(600, 79.0, 600 + far, 60.0)]);
        // Disconnected now: on to now at its last level.
        let now = 5000 + far;
        assert_eq!(span(&chart_gaps(&h, None, now, 0, 10_000)), vec![(600, 79.0, 600 + far, 60.0), (1200 + far, 59.0, now, 59.0)]);
        // Back after a gap: up to its current level.
        let back = Sample { t: 1200 + 2 * far, level: 90, charging: true };
        assert_eq!(span(&chart_gaps(&h, Some(back), back.t, 0, 100_000)).last(), Some(&(1200 + far, 59.0, back.t, 90.0)));
        // Cut at the window's edges, the level there interpolated.
        let mid = 600 + far / 2;
        let cut = chart_gaps(&h, connected, 0, mid, 10_000);
        assert_eq!(cut[0][0].t, mid);
        assert!((cut[0][0].level - 69.5).abs() < 0.01, "{}", cut[0][0].level);
        assert!(chart_gaps(&h, connected, 0, 0, 500).is_empty(), "a window with no gap");
        // A past day isn't greyed on to now.
        assert_eq!(chart_gaps(&h, None, now, 0, 700).len(), 1);
        assert_eq!(chart_gaps(&h, None, now, 0, 700)[0][1].t, 700);
        assert!(chart_gaps(&[], None, now, 0, 10_000).is_empty(), "no history");
        // The grey line's height.
        let g = chart_gaps(&h, None, now, 0, 10_000);
        assert_eq!(gap_value(&g, 600), Some(79.0));
        assert_eq!(gap_value(&g, 1500), Some(79.0 - 19.0 * 900.0 / far as f32));
        assert_eq!(gap_value(&g, now - 1), Some(59.0));
        assert_eq!(gap_value(&g, 300), None, "connected then");
    }

    #[test]
    fn charging_stretches_are_split_out() {
        use super::chart_stretches;
        let p = |t, charging| ChartPoint { t, level: 50.0, charging, cut: false };
        let pos = |q: &ChartPoint| (q.t as f32, 0.0);
        let xs = |st: Vec<(bool, Vec<(f32, f32)>)>| st.into_iter().map(|(c, l)| (c, l.iter().map(|q| q.0 as u64).collect::<Vec<_>>())).collect::<Vec<_>>();
        // Discharging 0–20, charging from 20 (that point says so) to 40, then discharging.
        let run = [p(0, false), p(10, false), p(20, true), p(30, true), p(40, false), p(50, false)];
        assert_eq!(xs(chart_stretches(&run, pos)), vec![(false, vec![0, 10, 20]), (true, vec![20, 30, 40]), (false, vec![40, 50])]);
        // All one state: one stretch.
        let run = [p(0, true), p(10, true)];
        assert_eq!(xs(chart_stretches(&run, pos)), vec![(true, vec![0, 10])]);
        // Thinned to a point per pixel, but every change is kept.
        let dense: Vec<_> = (0..100).map(|k| ChartPoint { t: k, level: 50.0, charging: (40..60).contains(&k), cut: false }).collect();
        let pos10 = |q: &ChartPoint| (q.t as f32 / 10.0, 0.0);
        let st = chart_stretches(&dense, pos10);
        assert_eq!(st.iter().map(|s| s.0).collect::<Vec<_>>(), vec![false, true, false]);
        assert!(st.iter().all(|(_, l)| l.len() <= 12), "thinned: {st:?}");
        assert_eq!((st[1].1[0].0, st[1].1.last().unwrap().0), (4.0, 6.0), "charging from 40 to 60");
    }

    #[test]
    fn lines_are_cut_at_the_window_edges() {
        let h = [smp(0, 100), smp(1000, 90), smp(2000, 80), smp(3000, 70)];
        let runs = chart_runs(&h, None, 500, 2500);
        assert_eq!(runs.len(), 1);
        assert_eq!(levels(&runs[0]), vec![(500, 95.0), (1000, 90.0), (2000, 80.0), (2500, 75.0)]);
        assert!(runs[0][0].cut && runs[0][3].cut && !runs[0][1].cut);
    }

    #[test]
    fn a_line_crossing_the_whole_window_is_drawn() {
        let h = [smp(0, 100), smp(1000, 0)];
        assert_eq!(levels(&chart_runs(&h, None, 250, 750)[0]), vec![(250, 75.0), (750, 25.0)]);
    }

    #[test]
    fn gaps_split_lines_and_lone_points_draw_nothing() {
        let far = GAP + 1;
        let h = [smp(0, 50), smp(100, 49), smp(100 + far, 40), smp(100 + 2 * far, 30), smp(100 + 2 * far + 100, 29)];
        let runs = chart_runs(&h, None, 0, u64::MAX / 2);
        assert_eq!(runs.len(), 2, "the lone sample between the gaps draws nothing");
        assert_eq!(runs[0].len(), 2);
        assert_eq!(runs[1].len(), 2);
    }

    #[test]
    fn samples_outside_the_window_draw_nothing() {
        let h = [smp(0, 50), smp(100, 49)];
        assert!(chart_runs(&h, None, 10_000, 20_000).is_empty(), "a day with no history");
        assert!(chart_runs(&[], None, 0, 100).is_empty());
    }

    #[test]
    fn a_connected_device_runs_on_to_now_only_in_windows_with_now() {
        let h = [smp(0, 50), smp(600, 49)];
        let now = Sample { t: 900, level: 48, charging: true };
        assert_eq!(chart_runs(&h, Some(now), 0, 1000)[0].last().unwrap().t, 900);
        // A past day: cut at its end, not drawn on to now.
        let past = chart_runs(&h, Some(Sample { t: 5000, ..now }), 0, 300);
        assert_eq!(levels(&past[0]).last(), Some(&(300, 49.5)));
        // Not after a gap.
        let late = Sample { t: 600 + GAP + 1, ..now };
        assert_eq!(chart_runs(&h, Some(late), 0, u64::MAX / 2)[0].len(), 2);
    }
}
