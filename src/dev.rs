//! Developer options, only in builds with `--features dev` (see DEVELOPMENT.md):
//! offscreen rendering for screenshots and icons, test notifications, and opening the
//! flyout or menu at startup. Release builds don't contain any of this.

use super::*;
use std::sync::atomic::AtomicBool;

static FAKE_LOW: AtomicBool = AtomicBool::new(false);

/// Runs a one-shot developer option. Returns true when it ran (the app then exits).
pub fn run_tool(args: &[String]) -> bool {
    if let Some(i) = args.iter().position(|a| a == "--render-test") {
        let dir = args.get(i + 1).cloned().unwrap_or_else(|| ".".into());
        let th = read_theme();
        for dark in [true, false] {
            let t = tray_theme(&SysTheme { taskbar_dark: dark, ..th });
            let cases = [
                ("mouse90", Some(Kind::Mouse), Some(State { level: 90, charging: false })),
                ("head43c", Some(Kind::Headset), Some(State { level: 43, charging: true })),
                ("pad100c", Some(Kind::Gamepad), Some(State { level: 100, charging: true })),
                ("pad15", Some(Kind::Gamepad), Some(State { level: 15, charging: false })),
                ("mouse7", Some(Kind::Mouse), Some(State { level: 7, charging: false })),
                ("none", None, None),
                ("kbd64", Some(Kind::Keyboard), Some(State { level: 64, charging: false })),
                ("bt80", Some(Kind::Bluetooth), Some(State { level: 80, charging: false })),
                ("mouse55c", Some(Kind::Mouse), Some(State { level: 55, charging: true })),
            ];
            for n in [16usize, 20, 24, 32] {
                for (name, k, st) in cases {
                    for (style, suffix) in [(ui::TrayStyle::Number, ""), (ui::TrayStyle::Ring, "_ring")] {
                        // Steady, and the dimmest point of the charging pulse ("_dim").
                        for (pulse, p) in [(1.0, ""), (0.0, "_dim")] {
                            let px = ui::tray_icon(n, k, None, st, style, pulse, &t);
                            let _ = std::fs::write(format!("{dir}/{}_{n}_{name}{suffix}{p}.rgba", if dark { "d" } else { "l" }), px);
                        }
                        // A pinned device while disconnected ("_off").
                        if st.is_some() {
                            let px = ui::tray_icon_offline(n, k, None, style, &t);
                            let _ = std::fs::write(format!("{dir}/{}_{n}_{name}{suffix}_off.rgba", if dark { "d" } else { "l" }), px);
                        }
                    }
                }
            }
        }
        return true;
    }
    // Developer aid: draw the flyout views (no window, no acrylic) as raw BGRA files
    // "<view>_<w>x<h>.bgra" with real readings; used for screenshots and layout checks.
    if let Some(i) = args.iter().position(|a| a == "--render-flyout") {
        let dir = args.get(i + 1).cloned().unwrap_or_else(|| ".".into());
        let scale: f32 = args.get(i + 2).and_then(|v| v.parse().ok()).unwrap_or(1.0);
        let mut readings = devices::poll_all(&mut devices::providers(), true);
        let hist = history::History::load();
        // Only devices seen on this PC, as the app lists them (nothing is saved here).
        keep_known(&mut readings, &mut load_seen(&hist, &load_list("Pinned")));
        let estimates: Vec<Option<String>> =
            readings.iter().map(|r| r.state.and_then(|_| history::estimate_text(&hist, &r.name))).collect();
        let last_levels: Vec<Option<u8>> = readings.iter().map(|r| hist.last_level(&r.name)).collect();
        let (_, t) = flyout_theme(&read_theme());
        let pinned = load_list("Pinned");
        let hidden = load_list("Hidden");
        let alerts = load_alert_levels();
        let full_alerts = load_list("FullAlerts");
        let status = format!("{}\n{}", i18n::tr().updated.replace("{}", &now_hhmm()), i18n::tr().pin_hint);
        let visible = readings.iter().filter(|r| !hidden.contains(&r.name)).count();
        let views = [
            ("main", ui::View::Main, ui::main_height(visible), updater::Status::Idle, None, ui::Span::Day(0), None),
            ("settings", ui::View::Settings, ui::settings_height(readings.len(), false), updater::Status::UpToDate, None, ui::Span::Day(0), None),
            ("settings-open", ui::View::Settings, ui::settings_height(readings.len(), true), updater::Status::UpToDate, Some(0), ui::Span::Day(0), None),
            ("details", ui::View::Details(0), ui::details_height(), updater::Status::Idle, None, ui::Span::Day(0), None),
            ("details-week", ui::View::Details(0), ui::details_height(), updater::Status::Idle, None, ui::Span::Week, None),
            ("details-day", ui::View::Details(0), ui::details_height(), updater::Status::Idle, None, ui::Span::Day(1), None),
            // The mouse over the chart (across, down): the reading's label.
            ("details-hover", ui::View::Details(0), ui::details_height(), updater::Status::Idle, None, ui::Span::Day(1), Some((0.6, 0.5))),
            ("details-week-hover", ui::View::Details(0), ui::details_height(), updater::Status::Idle, None, ui::Span::Week, Some((0.45, 0.5))),
        ];
        let days = calendar::week(history::now());
        for (name, view, h, update, expanded, span, pointer) in views {
            let (w, h) = ((ui::FLYOUT_W * scale).round() as usize, (h * scale).round() as usize);
            let mut c = ui::Canvas::new(w, h);
            let samples = readings.first().map_or(&[][..], |r| hist.samples(&r.name));
            let mut model = ui::FlyoutModel {
                view,
                readings: &readings,
                status: &status,
                pinned: &pinned,
                hidden: &hidden,
                alert_levels: &alerts,
                default_alert: DEFAULT_ALERT,
                full_alerts: &full_alerts,
                offline_icons: &[],
                expanded,
                startup: startup_enabled(),
                tray_style: load_tray_style(),
                tray_styles: &[],
                hover: None,
                pressed: None,
                focus: None,
                pointer: None,
                scroll: 0.0,
                estimates: &estimates,
                last_levels: &last_levels,
                history: if matches!(view, ui::View::Details(_)) { samples } else { &[] },
                span,
                days: &days,
                now: history::now(),
                update: &update,
            };
            if let Some((fx, fy)) = pointer {
                // Where the chart is comes from a first rendering.
                if let Some([x, y, cw, ch]) = ui::render_flyout(&mut ui::Canvas::new(w, h), scale, &t, false, &model).chart {
                    model.pointer = Some((x + cw * fx, y + ch * fy));
                }
            }
            ui::render_flyout(&mut c, scale, &t, false, &model);
            let _ = std::fs::write(format!("{dir}/{name}_{w}x{h}.bgra"), c.to_bgra_premul());
        }
        return true;
    }
    // Developer aid: write the app icon as raw RGBA files (see assets/make-icon.py).
    if let Some(i) = args.iter().position(|a| a == "--render-app-icon") {
        let dir = args.get(i + 1).cloned().unwrap_or_else(|| ".".into());
        for n in [16usize, 20, 24, 32, 40, 48, 64, 256] {
            let _ = std::fs::write(format!("{dir}/app_{n}.rgba"), ui::app_icon(n));
        }
        return true;
    }
    if args.iter().any(|a| a == "--test-toast") {
        // Developer aid: show a sample alert, report whether Windows took it, remove it
        // again unless "keep" follows.
        let px = ui::tray_icon(64, Some(Kind::Mouse), None, Some(State { level: 9, charging: false }), ui::TrayStyle::Number, 1.0, &tray_theme(&read_theme()));
        let ok = toast::show(null_mut(), "Test device", "Test device: 9%", i18n::tr().alert_critical, (&px, 64), true);
        std::thread::sleep(Duration::from_millis(1500));
        println!("shown: {ok}, in notification centre: {:?}", toast::history_count());
        if args.iter().any(|a| a == "keep") {
            std::thread::sleep(Duration::from_secs(10));
            println!("still in notification centre after 10 s: {:?}", toast::history_count());
        } else {
            toast::remove("Test device");
            std::thread::sleep(Duration::from_millis(500));
            println!("after remove: {:?}", toast::history_count());
        }
        return true;
    }
    if args.iter().any(|a| a == "--check-update") {
        println!("Current version {}: {:?}", updater::CURRENT, updater::check());
        return true;
    }
    if args.iter().any(|a| a == "--print") {
        // Each add-in on its own, timed (twice: the first poll also finds the devices),
        // then a whole poll as the app does it.
        let mut providers = devices::providers();
        for round in 1..=2 {
            println!("-- poll {round}");
            for p in providers.iter_mut() {
                let t = std::time::Instant::now();
                let readings = p.poll(true);
                println!("{:>6} ms  {} device(s)", t.elapsed().as_millis(), readings.len());
                for r in &readings {
                    println!("          {}", describe(r, None));
                }
            }
        }
        // The way the app polls: all add-ins at once.
        let t = std::time::Instant::now();
        let n = devices::poll_all(&mut providers, false).len();
        println!("-- whole poll: {} ms, {n} device(s)", t.elapsed().as_millis());
        return true;
    }
    false
}

/// `--flyout`, `--keyboard`, `--settings`, `--tray-menu`, `--test-alert`: open things at
/// startup, or pretend the first device is at 9%.
pub fn after_start(hwnd: HWND, args: &[String]) {
    let has = |f: &str| args.iter().any(|a| a == f);
    let (test_flyout, test_keyboard, test_settings, test_menu) = (has("--flyout"), has("--keyboard"), has("--settings"), has("--tray-menu"));
    FAKE_LOW.store(has("--test-alert"), Ordering::SeqCst);
    if test_menu {
        // As if the tray icon was right-clicked near the bottom-right corner.
        let (x, y) = unsafe { (GetSystemMetrics(SM_CXSCREEN) - 220, GetSystemMetrics(SM_CYSCREEN) - 40) };
        let lp = (WM_CONTEXTMENU as isize) | (1 << 16);
        unsafe { PostMessageW(hwnd, WM_APP_TRAY, (x as usize) | ((y as usize) << 16), lp) };
    }
    if test_flyout || test_keyboard || test_settings {
        // Anchor above the bottom-right corner of the primary work area.
        unsafe {
            let mut wa: RECT = std::mem::zeroed();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut RECT as _, 0);
            open_flyout(RECT { left: wa.right - 200, top: wa.bottom + 4, right: wa.right - 180, bottom: wa.bottom + 24 }, test_keyboard);
            if test_settings {
                if let Some(f) = with_app(|a| a.flyout) {
                    perform(f, ui::Action::OpenSettings);
                }
            }
        }
    }
}

/// `--test-alert`: the first reading after startup is at 9%.
pub fn fake_low_battery(readings: &mut [Reading]) {
    if FAKE_LOW.swap(false, Ordering::SeqCst) {
        if let Some(r) = readings.first_mut() {
            r.state = Some(State { level: 9, charging: false });
        }
    }
}
