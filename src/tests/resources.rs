//! Resource use: memory per drawing and per frame, nothing kept after drawing (no leaks,
//! no caches growing), Windows handles and threads given back, state that stays bounded.
//! Heap numbers come from the test-only counting allocator (`super::heap`), per thread, so
//! tests running at the same time don't disturb them. Budgets are about 4× what was
//! measured; `PERF_REPORT=1` prints the numbers.

use std::time::Instant;

use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GetProcessHandleCount};
use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;

use super::{Heap, dev, heap, offline, sys_theme};
use crate::alerts::Alerts;
use crate::ui::{self, Canvas, FlyoutModel, TrayStyle, View};
use crate::{Kind, State, flyout_theme, tray_theme};

fn report(what: &str, h: &Heap) {
    if std::env::var_os("PERF_REPORT").is_some() {
        eprintln!("HEAP {what}: {} allocations, peak {} KB, kept {} B", h.allocations, h.peak / 1024, h.kept);
    }
}

fn flyout(view: View, readings: &[crate::Reading], expanded: Option<usize>) -> impl Fn() {
    let readings = readings.to_vec();
    move || {
        let (_, theme) = flyout_theme(&sys_theme(true, false, 0x0078D4));
        let estimates = vec![Some("About 9 h left".to_string()); readings.len()];
        let none: Vec<String> = Vec::new();
        let update = crate::updater::Status::Idle;
        let model = FlyoutModel {
            view,
            readings: &readings,
            status: "Updated 12:00",
            pinned: &none,
            hidden: &none,
            alert_levels: &[],
            default_alert: 20,
            full_alerts: &none,
            offline_icons: &[],
            expanded,
            startup: true,
            tray_style: TrayStyle::Number,
            tray_styles: &[],
            hover: None,
            pressed: None,
            focus: None,
            pointer: None,
            scroll: 0.0,
            estimates: &estimates,
            last_levels: &[],
            history: &[],
            span: ui::Span::Day(0),
            days: &[],
            now: 0,
            update: &update,
        };
        let h = match view {
            View::Main => ui::main_height(readings.len()),
            View::Settings => ui::settings_height(readings.len(), expanded.is_some()),
            View::Details(_) => ui::details_height(),
        };
        let mut c = Canvas::new((ui::FLYOUT_W * 2.0) as usize, (h * 2.0) as usize);
        std::hint::black_box(ui::render_flyout(&mut c, 2.0, &theme, false, &model));
    }
}

fn six() -> Vec<crate::Reading> {
    (0..6).map(|i| if i == 5 { offline(Kind::Gamepad, "Pad") } else { dev(Kind::Mouse, &format!("Device {i}"), (10 + i * 15) as u8, i % 2 == 0) }).collect()
}

#[test]
fn tray_icons_keep_no_memory_and_use_little() {
    let t = tray_theme(&sys_theme(true, false, 0x0078D4));
    for style in [TrayStyle::Number, TrayStyle::Ring] {
        let draw = || ui::tray_icon(32, Some(Kind::Mouse), Some("G305"), Some(State { level: 64, charging: true }), style, 0.5, &t);
        draw(); // first use loads fonts and icons
        let h = heap(draw);
        report(&format!("{style:?} tray icon 32 px"), &h);
        assert_eq!(h.kept, 0, "{style:?}: drawing a tray icon keeps memory");
        assert!(h.peak < 256 * 1024, "{style:?}: a 32 px icon peaked at {} KB", h.peak / 1024);
    }
}

#[test]
fn flyout_frames_keep_no_memory() {
    // Hover and scroll redraw the whole flyout many times a second: nothing may pile up.
    let readings = six();
    for (view, expanded, name) in [(View::Main, None, "main"), (View::Settings, Some(0), "settings"), (View::Details(1), None, "details")] {
        let draw = flyout(view, &readings, expanded);
        draw();
        let h = heap(|| {
            for _ in 0..20 {
                draw();
            }
        });
        report(&format!("{name}: 20 frames at 200%"), &h);
        assert_eq!(h.kept, 0, "{name}: frames keep memory");
    }
}

#[test]
fn a_flyout_frame_needs_little_more_than_its_pixels() {
    let readings = six();
    let draw = flyout(View::Settings, &readings, Some(0));
    draw();
    let h = heap(&draw);
    report("settings frame at 200%", &h);
    let pixels = (ui::FLYOUT_W * 2.0) as i64 * (ui::settings_height(6, true) * 2.0) as i64 * 4;
    assert!(h.peak < 3 * pixels, "peak {} KB for {} KB of pixels", h.peak / 1024, pixels / 1024);
}

#[test]
fn polling_gives_its_threads_back() {
    struct Quick;
    impl crate::devices::Provider for Quick {
        fn poll(&mut self, _live: bool) -> Vec<crate::Reading> {
            vec![dev(Kind::Mouse, "Q", 50, false)]
        }
    }
    let mut providers: Vec<Box<dyn crate::devices::Provider>> = vec![Box::new(Quick), Box::new(Quick), Box::new(Quick)];
    let handles = || {
        let mut n = 0;
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut n) };
        n as i64
    };
    crate::devices::poll_all(&mut providers, false);
    let before = handles();
    for _ in 0..300 {
        crate::devices::poll_all(&mut providers, false);
    }
    let grown = handles() - before;
    // 900 threads were started; a leak of one handle each would show as hundreds. Other
    // tests running at the same time can hold a few for a moment.
    assert!(grown < 60, "300 polls left {grown} more handles open");
}

#[test]
fn tray_icon_handles_are_freed() {
    let t = tray_theme(&sys_theme(true, false, 0x0078D4));
    let px = ui::tray_icon(32, Some(Kind::Headset), None, Some(State { level: 40, charging: false }), TrayStyle::Number, 1.0, &t);
    // GDI and USER objects: what an icon handle (and its bitmaps) uses.
    let gui = || unsafe { GetGuiResources(GetCurrentProcess(), 0) as i64 + GetGuiResources(GetCurrentProcess(), 1) as i64 };
    let before = gui();
    for _ in 0..500 {
        let h = crate::tray::hicon_from_rgba(&px, 32);
        assert!(!h.is_null());
        unsafe { DestroyIcon(h) };
    }
    let grown = gui() - before;
    assert!(grown < 10, "500 icons left {grown} GDI/USER objects behind");
}

#[test]
fn alert_state_stays_bounded() {
    let mut a = Alerts::default();
    let readings: Vec<_> = (0..10).map(|i| dev(Kind::Mouse, &format!("D{i}"), 5, i % 2 == 0)).collect();
    let names: Vec<String> = readings.iter().map(|r| r.name.clone()).collect();
    for _ in 0..1000 {
        a.check(&readings, |_| 20, &names, Instant::now());
    }
    assert!(a.alerted.len() <= 10 && a.remind.len() <= 10 && a.full_done.len() <= 10 && a.was_charging.len() <= 10);
}

#[test]
fn icon_lookups_reuse_one_icon_per_kind() {
    // Each lookup must not parse or allocate again (it runs for every row of every frame).
    crate::icons::get(Some(Kind::Mouse), Some("A"));
    let h = heap(|| {
        for _ in 0..1000 {
            std::hint::black_box(crate::icons::get(Some(Kind::Mouse), Some("A")));
        }
    });
    report("1000 icon lookups", &h);
    assert_eq!(h.kept, 0);
    assert_eq!(h.allocations, 0, "{} allocations for 1000 lookups", h.allocations);
}

#[test]
fn a_long_device_list_costs_only_what_is_on_screen() {
    // 50 devices take as much memory per frame as 8: off-screen cards aren't drawn.
    let many: Vec<_> = (0..50).map(|i| dev(Kind::Bluetooth, &format!("Bluetooth device {i}"), 50, false)).collect();
    let few: Vec<_> = many[..8].to_vec();
    let peak = |r: &[crate::Reading]| {
        let draw = flyout(View::Settings, r, Some(0));
        draw();
        heap(&draw).peak
    };
    let (p50, p8) = (peak(&many), peak(&few));
    if std::env::var_os("PERF_REPORT").is_some() {
        eprintln!("HEAP settings frame: 8 devices {} KB, 50 devices {} KB", p8 / 1024, p50 / 1024);
    }
    assert!(p50 < p8 * 3 / 2, "50 devices: {} KB per frame, 8 devices: {} KB", p50 / 1024, p8 / 1024);
}
