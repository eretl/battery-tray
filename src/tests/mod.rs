//! Application tests: behaviour, UX of the rendered views, translations, icons and
//! performance. Run with `cargo test --release` (performance budgets are only checked in
//! release builds). See the wiki's Testing page.
//!
//! The views are drawn offscreen exactly as the app draws them; in test builds the canvas
//! records every piece of text (`ui::TextRun`), so the UX tests can check overflow,
//! overlaps, contrast and click targets in every language, scale and theme.

mod behaviour;
mod perf;
mod translations;
mod ux;

use crate::{Kind, Reading, State, SysTheme};

pub fn dev(kind: Kind, name: &str, level: u8, charging: bool) -> Reading {
    Reading { kind, name: name.into(), state: Some(State { level, charging }) }
}

pub fn offline(kind: Kind, name: &str) -> Reading {
    Reading { kind, name: name.into(), state: None }
}

/// A Windows theme with a given accent colour (shades derived roughly like Windows does).
pub fn sys_theme(dark: bool, taskbar_accent: bool, accent: u32) -> SysTheme {
    let mix = |c: u32, to: u32, k: f32| {
        let ch = |s: u32| {
            let (a, b) = (((c >> s) & 255) as f32, ((to >> s) & 255) as f32);
            ((a + (b - a) * k).round() as u32) << s
        };
        ch(16) | ch(8) | ch(0)
    };
    SysTheme {
        taskbar_dark: dark,
        taskbar_accent,
        apps_dark: dark,
        accent_on_dark: mix(accent, 0xFFFFFF, 0.45),
        accent_on_light: mix(accent, 0x000000, 0.25),
        accent_light3: mix(accent, 0xFFFFFF, 0.7),
        accent_dark2: mix(accent, 0x000000, 0.55),
    }
}

/// Accent colours to test with: Windows' default blue and some harder ones.
pub const ACCENTS: &[u32] = &[0x0078D4, 0xFFB900, 0xE81123, 0x107C10, 0x881798, 0x767676];
