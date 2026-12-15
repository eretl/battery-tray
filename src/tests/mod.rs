//! Application tests: behaviour, UX of the rendered views, translations, icons and
//! performance. Run with `cargo test --release` (performance budgets are only checked in
//! release builds). See the wiki's Testing page.
//!
//! The views are drawn offscreen exactly as the app draws them; in test builds the canvas
//! records every piece of text (`ui::TextRun`), so the UX tests can check overflow,
//! overlaps, contrast and click targets in every language, scale and theme.

mod behaviour;
mod perf;
mod resources;
mod translations;
mod ux;

use crate::{Kind, Reading, State, SysTheme};

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Test builds count each thread's heap use (see `heap`), for the resource tests.
struct Counting;

#[derive(Clone, Copy, Default)]
struct HeapCount {
    allocations: u64,
    live: i64,
    peak: i64,
}

thread_local! {
    static HEAP: Cell<HeapCount> = const { Cell::new(HeapCount { allocations: 0, live: 0, peak: 0 }) };
}

fn note(grow: i64, new: bool) {
    let _ = HEAP.try_with(|h| {
        let mut c = h.get();
        c.allocations += new as u64;
        c.live += grow;
        c.peak = c.peak.max(c.live);
        h.set(c);
    });
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note(l.size() as i64, true);
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        note(l.size() as i64, true);
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        note(-(l.size() as i64), false);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        note(new as i64 - l.size() as i64, true);
        unsafe { System.realloc(p, l, new) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Heap use of `f` on this thread: allocations made, bytes still held after it returned
/// (its result dropped), and the most it held at once.
pub struct Heap {
    pub allocations: u64,
    pub kept: i64,
    pub peak: i64,
}

pub fn heap<R>(f: impl FnOnce() -> R) -> Heap {
    let start = HEAP.with(|h| {
        let mut c = h.get();
        c.peak = c.live;
        h.set(c);
        c
    });
    drop(f());
    let end = HEAP.with(Cell::get);
    Heap { allocations: end.allocations - start.allocations, kept: end.live - start.live, peak: end.peak - start.live }
}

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
