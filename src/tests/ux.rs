//! The flyout's views rendered offscreen in every language, at several scales, in light
//! and dark, with ordinary and awkward devices: text must stay inside the window, not
//! overlap other text, have enough contrast, and click targets must be big enough and not
//! overlap.

use super::{ACCENTS, dev, offline, sys_theme};
use crate::history::Sample;
use crate::ui::{self, Canvas, FlyoutModel, FlyoutOut, Theme, TrayStyle, View};
use crate::updater::{Release, Status};
use crate::{Kind, Reading, flyout_theme, i18n, tray_theme};

/// WCAG 2.x contrast for normal text, and for icons and large text.
const TEXT_CONTRAST: f32 = 4.5;
const ICON_CONTRAST: f32 = 3.0;
/// WCAG 2.5.8 minimum target size, logical px.
const MIN_TARGET: f32 = 24.0;

fn everyday() -> Vec<Reading> {
    vec![dev(Kind::Mouse, "Logitech G305", 55, false), dev(Kind::Headset, "Arctis Nova 7X Gen 2", 9, true)]
}

/// Many devices, long names, every state.
fn awkward() -> Vec<Reading> {
    vec![
        dev(Kind::Mouse, "Logitech G Pro X Superlight 2 Lightspeed Wireless Gaming Mouse", 100, false),
        dev(Kind::Headset, "WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW", 15, false),
        dev(Kind::Gamepad, "Xbox Wireless Controller", 7, false),
        offline(Kind::Keyboard, "Keychron K3 Pro Bluetooth Mechanical Keyboard"),
        dev(Kind::Bluetooth, "无线耳机 Pro 第二代", 64, true),
        dev(Kind::Gamepad, "Steam Controller", 0, false),
    ]
}

struct Case<'a> {
    lang: &'a str,
    scale: f32,
    dark: bool,
    accent_taskbar: bool,
    view: View,
    readings: &'a [Reading],
    expanded: Option<usize>,
    update: Status,
    scroll: f32,
    span: ui::Span,
    /// The mouse over the history chart: how far across it (0–1) and down it (0–1).
    pointer: Option<(f32, f32)>,
    /// The control under the mouse.
    hover: Option<ui::Action>,
}

impl Case<'_> {
    fn label(&self) -> String {
        format!(
            "{} {:?} {:?} x{} {} {} devices{} scroll {}{}",
            self.lang,
            self.view,
            self.span,
            self.scale,
            if self.dark { "dark" } else { "light" },
            self.readings.len(),
            self.expanded.map_or(String::new(), |e| format!(", device {e} open")),
            self.scroll,
            self.pointer.map_or(String::new(), |p| format!(", mouse at {p:?}")) + &self.hover.map_or(String::new(), |h| format!(", over {h:?}"))
        )
    }
}

struct Rendered {
    shown: Canvas,
    /// The same frame with text recorded but not drawn: what is behind each text.
    bare: Canvas,
    out: FlyoutOut,
    theme: Theme,
    scale: f32,
}

fn render(case: &Case) -> Rendered {
    i18n::set_test_language(case.lang);
    let tr = i18n::tr();
    let (_, theme) = flyout_theme(&sys_theme(case.dark, case.accent_taskbar, 0x0078D4));
    let n = case.readings.len();
    let estimates: Vec<Option<String>> = (0..n).map(|i| (i % 2 == 0).then(|| tr.time_left.replace("{}", "9 h"))).collect();
    // Every device has a last level: disconnected ones show it.
    let last_levels = vec![Some(42u8); n];
    let now = 1_800_000_000u64;
    // A week: discharging over 3 days, charging, gaps, and the last day with a charge.
    let mut history: Vec<Sample> =
        (0..300).map(|k| Sample { t: now - 7 * 86_400 + k * 1800, level: (100 - k / 3).max(5) as u8, charging: (150..170).contains(&k) }).collect();
    history.extend((0..48).map(|k| Sample { t: now - 86_400 + k * 1800, level: (100 - k) as u8, charging: k > 40 }));
    let days = test_days(now);
    let status = format!("{}\n{}", tr.updated.replace("{}", "12:34"), tr.pin_hint);
    let pinned = vec![case.readings.first().map(|r| r.name.clone()).unwrap_or_default()];
    let hidden: Vec<String> = case.readings.iter().skip(4).take(1).map(|r| r.name.clone()).collect();
    let levels = vec![(case.readings.get(1).map(|r| r.name.clone()).unwrap_or_default(), 0u8)];
    let full = vec![case.readings.first().map(|r| r.name.clone()).unwrap_or_default()];
    let visible = case.readings.iter().filter(|r| !hidden.contains(&r.name)).count();
    let h = match case.view {
        View::Main => ui::main_height(visible),
        View::Settings => ui::settings_height(n, case.expanded.is_some()),
        View::Details(_) => ui::details_height(),
    };
    let (w, h) = ((ui::FLYOUT_W * case.scale).round() as usize, (h * case.scale).round() as usize);
    let mut model = FlyoutModel {
        view: case.view,
        readings: case.readings,
        status: &status,
        pinned: &pinned,
        hidden: &hidden,
        alert_levels: &levels,
        default_alert: 20,
        full_alerts: &full,
        offline_icons: &[],
        expanded: case.expanded,
        startup: true,
        tray_style: TrayStyle::Ring,
        tray_styles: &[],
        hover: None,
        pressed: None,
        focus: None,
        pointer: None,
        scroll: case.scroll,
        estimates: &estimates,
        last_levels: &last_levels,
        history: &history,
        span: case.span,
        days: &days,
        now,
        update: &case.update,
    };
    if let Some(want) = case.hover {
        // Hover is an index into the targets of the previous paint.
        let out = ui::render_flyout(&mut Canvas::new(w, h), case.scale, &theme, false, &model);
        model.hover = Some(out.targets.iter().position(|t| t.action == want).expect("the hovered control"));
    }
    if let Some((fx, fy)) = case.pointer {
        // Where the chart is comes from a first rendering.
        let [x, y, cw, ch] = ui::render_flyout(&mut Canvas::new(w, h), case.scale, &theme, false, &model).chart.expect("a chart");
        model.pointer = Some((x + cw * fx, y + ch * fy));
    }
    let mut shown = Canvas::new(w, h);
    let out = ui::render_flyout(&mut shown, case.scale, &theme, false, &model);
    let mut bare = Canvas::new(w, h);
    bare.hide_text = true;
    ui::render_flyout(&mut bare, case.scale, &theme, false, &model);
    Rendered { shown, bare, out, theme, scale: case.scale }
}

fn blend(fg: ui::Rgba, bg: ui::Rgba) -> ui::Rgba {
    let a = fg[3];
    [fg[0] * a + bg[0] * (1.0 - a), fg[1] * a + bg[1] * (1.0 - a), fg[2] * a + bg[2] * (1.0 - a), 1.0]
}

/// Problems found in one rendering.
fn check(r: &Rendered) -> Vec<String> {
    let mut bad = Vec::new();
    let (w, h) = (r.shown.w as f32, r.shown.h as f32);
    let s = r.scale;
    let runs: Vec<_> = r.shown.runs.iter().filter(|t| !t.text.trim().is_empty()).collect();
    for t in &runs {
        let [x, y, tw, th] = t.rect;
        // Inside the window (1 px rounding slack).
        if x < -1.0 || x + tw > w + 1.0 || y < -1.0 || y + th > h + 1.0 {
            bad.push(format!("{:?} goes outside the window ({x:.0}..{:.0} of {w:.0})", t.text, x + tw));
        }
        // Contrast against what is behind the text's middle line.
        let mut lum = [0.0f32; 4];
        let mut k = 0.0;
        for i in 0..=8 {
            let px = (x + tw * i as f32 / 8.0).clamp(0.0, w - 1.0) as usize;
            let py = (y + th * 0.5).clamp(0.0, h - 1.0) as usize;
            let p = r.bare.pixel_over(px, py, r.theme.fallback_bg);
            for c in 0..3 {
                lum[c] += p[c];
            }
            k += 1.0;
        }
        let bg = [lum[0] / k, lum[1] / k, lum[2] / k, 1.0];
        let fg = blend(t.color, bg);
        let need = if t.icon || th >= 18.0 * s { ICON_CONTRAST } else { TEXT_CONTRAST };
        let got = ui::contrast(fg, bg);
        if got + 0.05 < need {
            bad.push(format!("{:?} has contrast {got:.2}, needs {need}", t.text));
        }
    }
    // Text overlapping other text (1 px slack for touching boxes).
    for (i, a) in runs.iter().enumerate() {
        for b in &runs[i + 1..] {
            // Layers of one icon (a filled pin: fill under outline), same place and colour.
            if a.icon && b.icon && a.rect == b.rect && a.color == b.color {
                continue;
            }
            let ix = (a.rect[0] + a.rect[2]).min(b.rect[0] + b.rect[2]) - a.rect[0].max(b.rect[0]);
            let iy = (a.rect[1] + a.rect[3] * 0.9).min(b.rect[1] + b.rect[3] * 0.9) - (a.rect[1] + a.rect[3] * 0.1).max(b.rect[1] + b.rect[3] * 0.1);
            if ix > 1.0 && iy > 1.0 {
                bad.push(format!("{:?} overlaps {:?}", a.text, b.text));
            }
        }
    }
    // Click targets: big enough, inside, and either nested or apart.
    for (i, a) in r.out.targets.iter().enumerate() {
        let [x, y, tw, th] = a.rect;
        let visible = y + th > a.clip[0] && y < a.clip[1];
        if !visible {
            continue;
        }
        if tw + 0.5 < MIN_TARGET * s || th + 0.5 < MIN_TARGET * s {
            bad.push(format!("target {:?} is {:.0}x{:.0} px, under {MIN_TARGET} logical px", a.action, tw / s, th / s));
        }
        if x < -0.5 || x + tw > w + 0.5 {
            bad.push(format!("target {:?} sticks out of the window", a.action));
        }
        // Clicks only reach the part of a list target inside its visible band.
        let clipped = |t: &ui::Target| {
            let top = t.rect[1].max(t.clip[0]);
            let bottom = (t.rect[1] + t.rect[3]).min(t.clip[1]);
            [t.rect[0], top, t.rect[2], (bottom - top).max(0.0)]
        };
        for b in &r.out.targets[i + 1..] {
            let inter = |p: [f32; 4], q: [f32; 4]| {
                let ix = (p[0] + p[2]).min(q[0] + q[2]) - p[0].max(q[0]);
                let iy = (p[1] + p[3]).min(q[1] + q[3]) - p[1].max(q[1]);
                (ix > 0.5 && iy > 0.5).then_some(ix * iy)
            };
            let (ra, rb) = (clipped(a), clipped(b));
            if let Some(area) = inter(ra, rb) {
                let contained = area + 1.0 >= (ra[2] * ra[3]).min(rb[2] * rb[3]);
                if !contained {
                    bad.push(format!("targets {:?} and {:?} partly overlap", a.action, b.action));
                }
            }
        }
    }
    bad
}

fn run_cases(cases: impl IntoIterator<Item = Case<'static>>) {
    let mut failures = Vec::new();
    for case in cases {
        let r = render(&case);
        for problem in check(&r) {
            failures.push(format!("[{}] {problem}", case.label()));
        }
    }
    failures.sort();
    failures.dedup();
    assert!(failures.is_empty(), "{} UX problems:\n{}", failures.len(), failures.join("\n"));
}

fn devices(set: u8) -> &'static [Reading] {
    match set {
        0 => Box::leak(everyday().into_boxed_slice()),
        1 => Box::leak(awkward().into_boxed_slice()),
        _ => &[],
    }
}

fn langs() -> Vec<&'static str> {
    i18n::builtin_files().iter().map(|(c, _)| *c).collect()
}

fn base(lang: &'static str, view: View, readings: &'static [Reading]) -> Case<'static> {
    Case { lang, scale: 1.0, dark: true, accent_taskbar: false, view, readings, expanded: None, update: Status::Idle, scroll: 0.0, span: ui::Span::Day(0), pointer: None, hover: None }
}

/// A week of days ending at `now`, with names as long as Windows gives in the built-in
/// languages (French: "mer. 30 septembre").
fn test_days(now: u64) -> Vec<ui::Day> {
    let tr = i18n::tr();
    let today = now - now % 86_400;
    let shorts = ["Wed", "Tue", "Mon", "Sun", "Sat", "Fri", "Thu"];
    (0..ui::WEEK_DAYS as u64)
        .map(|n| ui::Day {
            start: today - n * 86_400,
            end: today - n * 86_400 + 86_400,
            short: shorts[n as usize].to_string(),
            long: if n == 0 { tr.today.to_string() } else { tr.day_label.replace("{weekday}", "mer.").replace("{date}", "30 septembre") },
        })
        .collect()
}

#[test]
fn main_view() {
    let mut cases = Vec::new();
    for lang in langs() {
        for set in 0..3 {
            for (scale, dark) in [(1.0, true), (1.5, false), (2.0, true)] {
                cases.push(Case { scale, dark, ..base(lang, View::Main, devices(set)) });
            }
            cases.push(Case { scroll: 1000.0, ..base(lang, View::Main, devices(set)) });
        }
        // A card and an unpinned device's pin under the mouse.
        for hover in [ui::Action::Details(1), ui::Action::Pin(1)] {
            cases.push(Case { hover: Some(hover), ..base(lang, View::Main, devices(1)) });
        }
    }
    run_cases(cases);
}

#[test]
fn settings_view() {
    let update = || {
        [
            Status::Idle,
            Status::Checking,
            Status::UpToDate,
            Status::Failed,
            Status::InstallFailed,
            Status::Downloading,
            Status::Available(Release { version: "10.20.30".into(), setup: None, exe: None }),
        ]
    };
    let mut cases = Vec::new();
    for lang in langs() {
        for set in 0..3 {
            for expanded in [None, Some(0), Some(1)] {
                for dark in [true, false] {
                    cases.push(Case { dark, expanded, ..base(lang, View::Settings, devices(set)) });
                }
            }
        }
        for update in update() {
            cases.push(Case { update, scale: 1.5, ..base(lang, View::Settings, devices(0)) });
        }
        cases.push(Case { expanded: Some(5), scroll: 1000.0, ..base(lang, View::Settings, devices(1)) });
    }
    run_cases(cases);
}

#[test]
fn details_view() {
    let mut cases = Vec::new();
    for lang in langs() {
        for i in 0..6 {
            for dark in [true, false] {
                cases.push(Case { dark, ..base(lang, View::Details(i), devices(1)) });
            }
        }
    }
    run_cases(cases);
}

#[test]
fn details_week_and_day_views() {
    let mut cases = Vec::new();
    for lang in langs() {
        for span in [ui::Span::Day(0), ui::Span::Week, ui::Span::Day(1), ui::Span::Day(6)] {
            for (scale, dark) in [(1.0, true), (1.5, false), (2.0, true)] {
                cases.push(Case { span, scale, dark, ..base(lang, View::Details(0), devices(1)) });
            }
            // Offline device: no line on to now.
            cases.push(Case { span, ..base(lang, View::Details(3), devices(1)) });
            // The mouse over the chart: the reading's label, near each edge and the middle,
            // high and low (it moves below a high dot).
            for (k, pointer) in [(0.0, 0.5), (0.25, 0.1), (0.5, 0.9), (1.0, 0.5)].into_iter().enumerate() {
                let (scale, dark) = [(1.0, true), (1.5, false), (2.0, true), (1.25, false)][k];
                cases.push(Case { span, scale, dark, pointer: Some(pointer), ..base(lang, View::Details(0), devices(1)) });
            }
            // Over a disconnected stretch (after 7:30 today): "Not connected", the
            // longest label.
            for (scale, dark) in [(1.0, false), (2.0, true)] {
                cases.push(Case { span, scale, dark, pointer: Some((7.8 / 24.0, 0.5)), ..base(lang, View::Details(3), devices(1)) });
            }
        }
    }
    run_cases(cases);
}

#[test]
fn details_open_on_today_with_a_switch_to_the_week() {
    use ui::{Action, Span};
    let actions = |span| render(&Case { span, ..base("en", View::Details(0), devices(0)) }).out.targets.iter().map(|t| t.action).collect::<Vec<_>>();
    assert_eq!(Span::default(), Span::Day(0), "details open on today");
    for span in [Span::Day(0), Span::Day(3), Span::Week] {
        let a = actions(span);
        assert!(a.contains(&Action::Week(false)) && a.contains(&Action::Week(true)), "{span:?}: the Day / 7 days switch");
    }
    // Week: a button per day, oldest first (left to right, and in Tab order).
    let days: Vec<_> = actions(Span::Week).into_iter().filter_map(|a| if let Action::Span(Span::Day(n)) = a { Some(n) } else { None }).collect();
    assert_eq!(days, vec![6, 5, 4, 3, 2, 1, 0]);
    // Day: previous (older) and next (newer), neither past the week's ends.
    let steps = |n| actions(Span::Day(n)).into_iter().filter(|a| matches!(a, Action::Span(_))).collect::<Vec<_>>();
    assert_eq!(steps(0), vec![Action::Span(Span::Day(1))], "today: only the day before");
    assert_eq!(steps(3), vec![Action::Span(Span::Day(4)), Action::Span(Span::Day(2))]);
    assert_eq!(steps(6), vec![Action::Span(Span::Day(5))], "a week ago: no earlier day");
}

/// Charging stretches are drawn in green (the theme's success colour), the rest in the
/// accent colour. The test history charges this morning, not a week ago.
#[test]
fn charging_is_drawn_in_green() {
    let greens = |span, dark| {
        let r = render(&Case { span, dark, ..base("en", View::Details(0), devices(0)) });
        let near = |a: ui::Rgba, b: ui::Rgba| (0..3).all(|k| (a[k] - b[k]).abs() < 0.02);
        let mut n = 0;
        for y in 0..r.shown.h {
            for x in 0..r.shown.w {
                if near(r.shown.pixel_over(x, y, r.theme.fallback_bg), r.theme.success) {
                    n += 1;
                }
            }
        }
        n
    };
    for dark in [true, false] {
        assert!(greens(ui::Span::Day(0), dark) > 20, "a charging stretch this morning (dark {dark})");
        assert_eq!(greens(ui::Span::Day(6), dark), 0, "no charging a week ago (dark {dark})");
    }
}

/// The mouse over the chart shows the time there and the level of the line.
#[test]
fn hovering_the_chart_shows_the_time_and_level() {
    let texts = |span, pointer| {
        render(&Case { span, pointer, ..base("en", View::Details(0), devices(0)) }).shown.runs.iter().map(|t| t.text.clone()).collect::<Vec<_>>()
    };
    // What the mouse adds: texts not in the same view without it.
    let added = |span, pointer| {
        let mut plain = texts(span, None);
        let mut extra = Vec::new();
        for t in texts(span, pointer) {
            match plain.iter().position(|p| *p == t) {
                Some(k) => {
                    plain.remove(k);
                }
                None => extra.push(t),
            }
        }
        extra
    };
    // The middle of yesterday: 12:00, on the line (the test history runs through it).
    let day = added(ui::Span::Day(1), Some((0.5, 0.5)));
    assert_eq!(day.len(), 2, "{day:?}");
    assert_eq!(day[0], "12:00");
    assert!(day[1].ends_with('%') && day[1].len() <= 4, "the level there: {day:?}");
    // The week: the day's name with the time. The test week starts on a Thursday.
    let week = added(ui::Span::Week, Some((0.5 / 7.0, 0.5)));
    assert_eq!(week.first().map(String::as_str), Some("Thu 12:00"), "{week:?}");
    // Nothing outside the chart, or past now (today ends at 8:00).
    for outside in [(0.5, -0.5), (-0.2, 0.5), (0.5, 1.5)] {
        assert!(added(ui::Span::Day(1), Some(outside)).is_empty(), "{outside:?}: outside the chart");
    }
    assert!(added(ui::Span::Day(0), Some((0.9, 0.5))).is_empty(), "past now: nothing to show");
    let morning = added(ui::Span::Day(0), Some((0.25, 0.5)));
    assert!(morning.len() == 2 && morning[0] == "6:00", "this morning: {morning:?}");
    // A disconnected device after its last sample (7:30; now is 8:00): greyed out.
    let offline = |pointer| {
        render(&Case { span: ui::Span::Day(0), pointer, ..base("en", View::Details(3), devices(1)) }).shown.runs.iter().map(|t| t.text.clone()).collect::<Vec<_>>()
    };
    // "Not connected" is also the summary's status: count the label's.
    let nc = |pointer| offline(pointer).iter().filter(|t| *t == i18n::tr().not_connected).count();
    let plain = nc(None);
    assert_eq!(nc(Some((7.8 / 24.0, 0.5))), plain + 1, "after 7:30: {:?}", offline(Some((7.8 / 24.0, 0.5))));
    assert_eq!(nc(Some((6.0 / 24.0, 0.5))), plain, "connected at 6:00");
}

#[test]
fn disconnected_devices_show_their_last_level() {
    // Every device's last level is 42 % (see `render`).
    let readings: &'static [Reading] = Box::leak(vec![offline(Kind::Gamepad, "Steam Controller")].into_boxed_slice());
    for view in [View::Main, View::Details(0)] {
        let texts: Vec<String> = render(&base("en", view, readings)).shown.runs.iter().map(|t| t.text.clone()).collect();
        assert!(texts.iter().any(|t| t == "42%"), "{view:?}: last level shown: {texts:?}");
        assert!(texts.iter().any(|t| t == i18n::tr().not_connected), "{view:?}: and that it is disconnected");
    }
}

#[test]
fn day_chart_shows_that_day_and_its_name() {
    let texts = |span| render(&Case { span, ..base("en", View::Details(0), devices(0)) }).shown.runs.iter().map(|t| t.text.clone()).collect::<Vec<_>>();
    let today = texts(ui::Span::Day(0));
    assert!(today.contains(&i18n::tr().today.to_string()), "today is named: {today:?}");
    let day = texts(ui::Span::Day(2));
    assert!(day.contains(&"mer., 30 septembre".to_string()), "the day's name: {day:?}");
    for hour in ["0:00", "12:00", "24:00"] {
        assert!(day.contains(&hour.to_string()), "{hour} on the time axis");
    }
    let week = texts(ui::Span::Week);
    for d in ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"] {
        assert!(week.contains(&d.to_string()), "{d} under its column");
    }
}

/// Without local days (the clock can't say) the chart is empty and has no controls.
#[test]
fn no_days_means_an_empty_chart() {
    i18n::set_test_language("en");
    let (_, theme) = flyout_theme(&sys_theme(true, false, 0x0078D4));
    let readings = everyday();
    let model = FlyoutModel {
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
        tray_style: TrayStyle::Ring,
        tray_styles: &[],
        hover: None,
        pressed: None,
        focus: None,
        pointer: None,
        scroll: 0.0,
        estimates: &[],
        last_levels: &[],
        history: &[],
        span: ui::Span::Day(3),
        days: &[],
        now: 1_800_000_000,
        update: &Status::Idle,
    };
    let mut c = Canvas::new(ui::FLYOUT_W as usize, ui::details_height() as usize);
    let out = ui::render_flyout(&mut c, 1.0, &theme, false, &model);
    assert!(!out.targets.iter().any(|t| matches!(t.action, ui::Action::Span(_) | ui::Action::Week(_))));
    assert!(c.runs.iter().any(|t| t.text == i18n::tr().no_history));
}

#[test]
fn details_have_pin_and_settings_buttons_beside_the_title() {
    for lang in langs() {
        let r = render(&base(lang, View::Details(2), devices(1)));
        let gear = r.out.targets.iter().find(|t| t.action == ui::Action::DeviceSettings(2)).expect("settings button");
        let pin = r.out.targets.iter().find(|t| t.action == ui::Action::Pin(2)).expect("pin button");
        assert!(pin.rect[0] + pin.rect[2] <= gear.rect[0], "{lang}: the pin is left of the gear");
        let title = r.shown.runs.iter().find(|t| t.rect[1] < 50.0 * r.scale && !t.icon).expect("title");
        assert!(title.rect[0] + title.rect[2] <= pin.rect[0], "{lang}: the title runs under the pin button");
    }
    // Filled pin (the fill under the outline, in accent) for a pinned device, the outline
    // for the others. The renders pin the first device. Not E842: only the pin's head.
    let icons = |i| render(&base("en", View::Details(i), devices(1))).shown.runs.iter().filter(|t| t.icon).map(|t| t.text.clone()).collect::<Vec<_>>();
    let has = |i, g: &str| icons(i).iter().any(|t| t == g);
    assert!(has(0, "\u{E841}") && has(0, "\u{E718}"), "pinned: {:?}", icons(0));
    assert!(has(1, "\u{E718}") && !has(1, "\u{E841}"), "not pinned: {:?}", icons(1));
    assert!(!has(0, "\u{E842}") && !has(1, "\u{E842}"), "no head-only pin");
}

/// A main view card opens the device's details; only its pin button pins it. The pin
/// shows when pinned, or while the card or the pin is under the mouse.
#[test]
fn cards_open_details_and_only_the_pin_pins() {
    use ui::Action::*;
    let r = render(&base("en", View::Main, devices(0)));
    let actions: Vec<_> = r.out.targets.iter().map(|t| t.action).collect();
    assert_eq!(actions, vec![Details(0), Pin(0), Details(1), Pin(1), OpenSettings, Refresh]);
    for i in 0..2 {
        let card = r.out.targets.iter().find(|t| t.action == Details(i)).unwrap().rect;
        let pin = r.out.targets.iter().find(|t| t.action == Pin(i)).unwrap().rect;
        assert!(pin[0] >= card[0] && pin[1] >= card[1] && pin[0] + pin[2] <= card[0] + card[2] && pin[1] + pin[3] <= card[1] + card[3], "the pin is on its card");
        assert!(pin[2] * pin[3] * 20.0 < card[2] * card[3], "the pin is small, not the card");
    }
    // Device 0 is pinned in the renders; device 1 isn't.
    let pins = |hover| {
        let r = render(&Case { hover, ..base("en", View::Main, devices(0)) });
        let n = |g: &str| r.shown.runs.iter().filter(|t| t.text == g).count();
        // Filled pins (fill and outline), and outline-only pins.
        (n("\u{E841}"), n("\u{E718}") - n("\u{E841}"))
    };
    assert_eq!(pins(None), (1, 0), "only the pinned device shows its pin");
    assert_eq!(pins(Some(Details(1))), (1, 1), "the card under the mouse shows its pin");
    assert_eq!(pins(Some(Pin(1))), (1, 1), "the pin under the mouse shows");
    assert_eq!(pins(Some(Details(0))), (1, 0), "a pinned device's pin stays filled");
}

/// The main view's hint says how to pin, and fits without being cut off.
#[test]
fn the_pin_hint_fits_in_every_language() {
    let mut cut = Vec::new();
    for lang in langs() {
        for scale in [1.0, 2.0] {
            let r = render(&Case { scale, ..base(lang, View::Main, devices(0)) });
            if !r.shown.runs.iter().any(|t| t.text == i18n::tr().pin_hint) {
                cut.push(format!("{lang} x{scale}"));
            }
        }
    }
    assert!(cut.is_empty(), "the hint is cut off: {cut:?}");
}

#[test]
fn open_device_card_has_both_groups_and_its_own_tray_style() {
    let tr = |lang| {
        let r = render(&Case { expanded: Some(1), ..base(lang, View::Settings, devices(1)) });
        let texts: Vec<String> = r.shown.runs.iter().map(|t| t.text.clone()).collect();
        let actions: Vec<ui::Action> = r.out.targets.iter().map(|t| t.action).collect();
        (texts, actions)
    };
    for lang in langs() {
        let (texts, actions) = tr(lang);
        let t = i18n::tr();
        for want in [t.notifications, t.device_group, t.pin_to_tray, t.tray_icon, t.keep_offline, t.remove_device] {
            assert!(texts.iter().any(|x| x == want || x.ends_with('…')), "{lang}: {want} missing");
        }
        assert!(actions.contains(&ui::Action::TrayStyle(1)), "{lang}: no tray style for the device");
        assert!(actions.contains(&ui::Action::PinSwitch(1)), "{lang}: no Pin to tray switch");
        assert!(!actions.iter().any(|a| matches!(a, ui::Action::TrayStyle(k) if *k != 1)), "{lang}: tray style only in the open card");
    }
}

#[test]
fn accent_coloured_taskbar_keeps_contrast() {
    let mut cases = Vec::new();
    for view in [View::Main, View::Settings, View::Details(0)] {
        cases.push(Case { accent_taskbar: true, ..base("en", view, devices(0)) });
    }
    run_cases(cases);
}

#[test]
fn tray_icons_are_readable_on_every_taskbar() {
    // The ink must reach 4.5:1 against the taskbar for every accent colour and mode.
    let mut bad = Vec::new();
    for &accent in ACCENTS {
        for (dark, on_accent) in [(true, false), (false, false), (true, true)] {
            let th = sys_theme(dark, on_accent, accent);
            let t = tray_theme(&th);
            let bg = match (dark, on_accent) {
                (true, true) => ui::rgb(th.accent_dark2, 1.0),
                (true, false) => ui::rgb(0x202020, 1.0),
                (false, _) => ui::rgb(0xF3F3F3, 1.0),
            };
            let c = ui::contrast(t.text, bg);
            if c < 4.5 {
                bad.push(format!("accent {accent:06X} dark={dark} accent taskbar={on_accent}: {c:.2}"));
            }
        }
    }
    assert!(bad.is_empty(), "tray icon contrast too low:\n{}", bad.join("\n"));
}

#[test]
fn tray_icons_differ_by_kind_style_and_state() {
    let th = tray_theme(&sys_theme(true, false, 0x0078D4));
    let st = Some(crate::State { level: 64, charging: false });
    let ch = Some(crate::State { level: 64, charging: true });
    for style in [TrayStyle::Number, TrayStyle::Ring] {
        let kinds = [Kind::Mouse, Kind::Headset, Kind::Gamepad, Kind::Keyboard, Kind::Bluetooth];
        let pics: Vec<Vec<u8>> = kinds.iter().map(|&k| ui::tray_icon(16, Some(k), None, st, style, 1.0, &th)).collect();
        for i in 0..pics.len() {
            for j in i + 1..pics.len() {
                assert_ne!(pics[i], pics[j], "{style:?}: {:?} and {:?} look the same", kinds[i], kinds[j]);
            }
        }
        for k in kinds {
            let a = ui::tray_icon(16, Some(k), None, st, style, 1.0, &th);
            let b = ui::tray_icon(16, Some(k), None, ch, style, 1.0, &th);
            assert_ne!(a, b, "{style:?} {k:?}: charging not visible");
        }
    }
}

#[test]
fn tray_icon_shows_low_battery_colour() {
    let t = tray_theme(&sys_theme(true, false, 0x0078D4));
    let coloured = |level: u8| {
        let px = ui::tray_icon(32, Some(Kind::Mouse), None, Some(crate::State { level, charging: false }), TrayStyle::Number, 1.0, &t);
        // Any clearly yellow/red pixel (red channel well above blue).
        px.chunks_exact(4).any(|p| p[3] > 200 && p[0] as i32 - p[2] as i32 > 80)
    };
    assert!(!coloured(80));
    assert!(coloured(15) && coloured(5));
}

#[test]
fn offline_tray_icons_are_dimmed_with_a_cross() {
    for (dark, accent) in [(true, false), (false, false), (true, true)] {
        let t = tray_theme(&sys_theme(dark, accent, 0x0078D4));
        for style in [TrayStyle::Number, TrayStyle::Ring] {
            for n in [16, 20, 24, 32] {
                let on = ui::tray_icon(n, Some(Kind::Mouse), None, Some(crate::State { level: 64, charging: false }), style, 1.0, &t);
                let off = ui::tray_icon_offline(n, Some(Kind::Mouse), None, style, &t);
                assert_ne!(on, off, "{style:?} {n}px: offline looks the same");
                // The cross is drawn at full strength: some pixels are as opaque as a
                // connected icon's strongest ones.
                let max_alpha = |px: &[u8]| px.chunks_exact(4).map(|p| p[3]).max().unwrap_or(0);
                assert!(max_alpha(&off) >= 230, "{style:?} {n}px: no solid cross");
                // Dimmed: far less ink overall than the connected icon.
                let ink = |px: &[u8]| px.chunks_exact(4).map(|p| p[3] as u32).sum::<u32>();
                assert!(ink(&off) < ink(&on), "{style:?} {n}px: not dimmed ({} vs {})", ink(&off), ink(&on));
            }
        }
        // Unknown device (pinned, no longer listed): still a cross.
        let px = ui::tray_icon_offline(16, None, None, TrayStyle::Number, &t);
        assert!(px.chunks_exact(4).any(|p| p[3] >= 230));
    }
}
