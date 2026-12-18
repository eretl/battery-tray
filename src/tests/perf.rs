//! Performance budgets. Checked only in release builds (`cargo test --release`), the way
//! the app ships; debug builds are 10–50× slower. Each budget is about 4× the time
//! measured on a desktop PC (Ryzen-class, 2026), so slower CI machines pass, but an
//! accidental redraw loop or a slow path in the renderer does not.
//! `PERF_REPORT=1 cargo test --release perf -- --test-threads=1 --nocapture` prints the
//! times; measured when set: tray icon 32 px 0.25 ms, pulse cycle 3.3 ms, main view
//! 4.4 ms, settings 13.6 ms (50 devices 15 ms), details 2.5 ms, icons::get < 1 µs,
//! 200-device alerts 14 µs, poll_all overhead 0.09 ms. Memory: see `resources.rs`.

#![cfg_attr(debug_assertions, allow(dead_code, unused_imports))]

use std::time::{Duration, Instant};

use super::{dev, sys_theme};
use crate::alerts::Alerts;
use crate::ui::{self, Canvas, FlyoutModel, TrayStyle, View};
use crate::{Kind, State, flyout_theme, icons, tray_theme};

/// The best time of `f` over `n` runs (after one warm-up run). The best run, not the
/// average: the other tests run at the same time on every core, and the best run is
/// the one they slowed down least.
fn avg(n: u32, mut f: impl FnMut()) -> Duration {
    f();
    (0..n)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed()
        })
        .min()
        .unwrap()
}

/// How many times a budget is measured before it fails.
const ATTEMPTS: u32 = 3;

/// Fails if `measure` takes longer than `budget` on each of `ATTEMPTS` tries. A machine
/// that is busy for a whole measurement (a CI runner, or other test binaries) makes
/// even the best run slow; it passes on a later try, a real slowdown on none.
fn within(what: &str, budget: Duration, mut measure: impl FnMut() -> Duration) {
    let mut took = Duration::MAX;
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        took = took.min(measure());
        if took <= budget {
            break;
        }
    }
    if std::env::var_os("PERF_REPORT").is_some() {
        eprintln!("PERF {what}: {took:?} (budget {budget:?})");
    }
    assert!(took <= budget, "{what} took {took:?} at best of {ATTEMPTS} tries, budget {budget:?}");
}

#[cfg(not(debug_assertions))]
#[test]
fn tray_icon_drawing() {
    let t = tray_theme(&sys_theme(true, false, 0x0078D4));
    for style in [TrayStyle::Number, TrayStyle::Ring] {
        for n in [16, 32] {
            let st = Some(State { level: 64, charging: true });
            within(&format!("{style:?} tray icon {n}px"), Duration::from_micros(1500), || {
                avg(40, || {
                    std::hint::black_box(ui::tray_icon(n, Some(Kind::Gamepad), None, st, style, 0.5, &t));
                })
            });
        }
    }
}

#[cfg(not(debug_assertions))]
#[test]
fn charging_pulse_cycle() {
    // One full pulse cycle (13 frames) at the largest tray size: drawn once, then cached.
    let t = tray_theme(&sys_theme(true, false, 0x0078D4));
    let st = Some(State { level: 64, charging: true });
    within("a pulse cycle", Duration::from_millis(15), || {
        avg(5, || {
            for step in 0..=12 {
                std::hint::black_box(ui::tray_icon(32, Some(Kind::Headset), None, st, TrayStyle::Number, step as f32 / 12.0, &t));
            }
        })
    });
}

#[cfg(not(debug_assertions))]
#[test]
fn flyout_frames() {
    // Hover and scroll redraw the whole flyout: it must stay well under a 60 Hz frame.
    let (_, theme) = flyout_theme(&sys_theme(true, false, 0x0078D4));
    let readings: Vec<_> = (0..6).map(|i| dev(Kind::Mouse, &format!("Device {i}"), 10 + i * 15, i % 2 == 0)).collect();
    let estimates = vec![None; readings.len()];
    let none: Vec<String> = Vec::new();
    let update = crate::updater::Status::Idle;
    for (view, h, name, budget) in [
        (View::Main, ui::main_height(6), "main view", Duration::from_millis(25)),
        (View::Settings, ui::settings_height(6, true), "settings", Duration::from_millis(50)),
        (View::Details(0), ui::details_height(), "details", Duration::from_millis(10)),
    ] {
        let s = 2.0;
        let model = FlyoutModel {
            view,
            readings: &readings,
            status: "",
            pinned: &none,
            hidden: &none,
            alert_levels: &[],
            default_alert: 20,
            full_alerts: &none,
            offline_icons: &[],
            expanded: Some(0),
            startup: false,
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
        within(&format!("{name} at 200%"), budget, || {
            avg(10, || {
                let mut c = Canvas::new((ui::FLYOUT_W * s) as usize, (h * s) as usize);
                std::hint::black_box(ui::render_flyout(&mut c, s, &theme, false, &model));
            })
        });
    }
}

/// The week chart draws up to ~7 × 300 samples (one per 10 min and every level change):
/// thinned to one point per pixel column, a frame takes ~5 ms. The budget is 4× that, like
/// the others, so slower CI runners pass. Measured with the mouse over the chart (the
/// reading's label): each mouse move there redraws the flyout.
#[cfg(not(debug_assertions))]
#[test]
fn week_chart_frames() {
    let (_, theme) = flyout_theme(&sys_theme(true, false, 0x0078D4));
    let readings = vec![dev(Kind::Mouse, "Mouse", 40, false)];
    let now = 1_800_000_000u64;
    let history: Vec<crate::history::Sample> = (0..2100u64)
        .map(|k| crate::history::Sample { t: now - 7 * 86_400 + k * 288, level: (100 - (k % 100)) as u8, charging: k % 100 > 90 })
        .collect();
    let today = now - now % 86_400;
    let days: Vec<ui::Day> = (0..7u64)
        .map(|n| ui::Day { start: today - n * 86_400, end: today - n * 86_400 + 86_400, short: "Mon".into(), long: "Mon, December 14".into() })
        .collect();
    let update = crate::updater::Status::Idle;
    for span in [ui::Span::Week, ui::Span::Day(1), ui::Span::Day(0)] {
        let mut model = FlyoutModel {
            view: View::Details(0),
            readings: &readings,
            status: "",
            pinned: &[],
            hidden: &[],
            alert_levels: &[],
            default_alert: 20,
            full_alerts: &[],
            offline_icons: &[],
            expanded: None,
            startup: false,
            tray_style: TrayStyle::Number,
            tray_styles: &[],
            hover: None,
            pressed: None,
            focus: None,
            pointer: None,
            scroll: 0.0,
            estimates: &[],
            last_levels: &[],
            history: &history,
            span,
            days: &days,
            now,
            update: &update,
        };
        let s = 2.0;
        let new_canvas = || Canvas::new((ui::FLYOUT_W * s) as usize, (ui::details_height() * s) as usize);
        let [x, y, w, h] = ui::render_flyout(&mut new_canvas(), s, &theme, false, &model).chart.expect("a chart");
        model.pointer = Some((x + w / 3.0, y + h / 2.0));
        within(&format!("details {span:?} with a full week at 200%"), Duration::from_millis(20), || {
            avg(10, || {
                std::hint::black_box(ui::render_flyout(&mut new_canvas(), s, &theme, false, &model));
            })
        });
    }
}

#[cfg(not(debug_assertions))]
#[test]
fn icon_lookup_is_cached() {
    icons::get(Some(Kind::Mouse), Some("Some device"));
    within("icons::get", Duration::from_micros(5), || {
        avg(1000, || {
            std::hint::black_box(icons::get(Some(Kind::Mouse), Some("Some device")));
        })
    });
}

#[cfg(not(debug_assertions))]
#[test]
fn alert_check_scales() {
    let readings: Vec<_> = (0..200).map(|i| dev(Kind::Mouse, &format!("D{i}"), (i % 100) as u8, i % 3 == 0)).collect();
    let mut a = Alerts::default();
    within("alerts for 200 devices", Duration::from_micros(100), || {
        avg(50, || {
            std::hint::black_box(a.check(&readings, |_| 20, &[], Instant::now()));
        })
    });
}



/// A device add-in that takes its time to answer (like an asleep mouse waiting out its timeout).
struct Slow(Duration, &'static str);

impl crate::devices::Provider for Slow {
    fn poll(&mut self, _live: bool) -> Vec<crate::devices::Reading> {
        std::thread::sleep(self.0);
        vec![crate::devices::Reading { kind: Kind::Mouse, name: self.1.into(), state: None }]
    }
}

#[test]
fn slow_devices_dont_hold_up_the_others() {
    let mut providers: Vec<Box<dyn crate::devices::Provider>> = vec![
        Box::new(Slow(Duration::from_millis(400), "A")),
        Box::new(Slow(Duration::from_millis(400), "B")),
        Box::new(Slow(Duration::from_millis(400), "C")),
    ];
    let mut readings = Vec::new();
    // All at once: about 400 ms, not 1.2 s. Order kept.
    within("poll_all with three 400 ms add-ins", Duration::from_millis(800), || {
        let t = Instant::now();
        readings = crate::devices::poll_all(&mut providers, false);
        t.elapsed()
    });
    let names: Vec<_> = readings.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["A", "B", "C"]);
}

/// A device add-in that answers at once.
struct Instant0(&'static str);

impl crate::devices::Provider for Instant0 {
    fn poll(&mut self, _live: bool) -> Vec<crate::devices::Reading> {
        vec![crate::devices::Reading { kind: Kind::Mouse, name: self.0.into(), state: Some(State { level: 50, charging: false }) }]
    }
}

/// Polling all add-ins at once (a thread each) must cost little more than the devices
/// themselves: it runs every 15 s for as long as the app runs.
#[cfg(not(debug_assertions))]
#[test]
fn polling_overhead_is_small() {
    let mut providers: Vec<Box<dyn crate::devices::Provider>> =
        vec![Box::new(Instant0("A")), Box::new(Instant0("B")), Box::new(Instant0("C")), Box::new(Instant0("D"))];
    within("poll_all overhead, 4 add-ins", Duration::from_millis(2), || {
        avg(50, || {
            std::hint::black_box(crate::devices::poll_all(&mut providers, false));
        })
    });
}

/// Many devices (Bluetooth can list dozens): the settings view, one open and scrolled,
/// still draws within a frame.
#[cfg(not(debug_assertions))]
#[test]
fn settings_with_many_devices() {
    let (_, theme) = flyout_theme(&sys_theme(false, false, 0x0078D4));
    let readings: Vec<_> = (0..50).map(|i| dev(Kind::Bluetooth, &format!("Bluetooth device {i}"), (i * 2) as u8, false)).collect();
    let estimates = vec![None; readings.len()];
    let none: Vec<String> = Vec::new();
    let update = crate::updater::Status::Idle;
    let model = FlyoutModel {
        view: View::Settings,
        readings: &readings,
        status: "",
        pinned: &none,
        hidden: &none,
        alert_levels: &[],
        default_alert: 20,
        full_alerts: &none,
        offline_icons: &[],
        expanded: Some(25),
        startup: false,
        tray_style: TrayStyle::Number,
        tray_styles: &[],
        hover: None,
        pressed: None,
        focus: None,
        pointer: None,
        scroll: 2000.0,
        estimates: &estimates,
        last_levels: &[],
        history: &[],
        span: ui::Span::Day(0),
        days: &[],
        now: 0,
        update: &update,
    };
    let s = 2.0;
    let h = ui::settings_height(50, true);
    within("settings, 50 devices, 200%", Duration::from_millis(60), || {
        avg(10, || {
            let mut c = Canvas::new((ui::FLYOUT_W * s) as usize, (h * s) as usize);
            std::hint::black_box(ui::render_flyout(&mut c, s, &theme, false, &model));
        })
    });
}
