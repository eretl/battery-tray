//! What the app decides: notifications, which tray icons exist, tooltips.

use std::time::{Duration, Instant};

use super::{dev, offline};
use crate::devices::clean_name;
use crate::alerts::{Alert, Alerts, Outcome, SNOOZE};
use crate::{Kind, clamp_tip, describe, keep_known, lowest_of, tray_keys};

const M: &str = "Mouse";

/// Runs one check with the mouse at `level`, low-battery level 20, full alerts on.
fn step(a: &mut Alerts, level: u8, charging: bool, now: Instant) -> Outcome {
    a.check(&[dev(Kind::Mouse, M, level, charging)], |_| 20, &[M.to_string()], now)
}

fn kinds(o: &Outcome) -> Vec<Alert> {
    o.fire.iter().map(|f| f.2).collect()
}

#[test]
fn low_battery_fires_once_then_critical_once() {
    let mut a = Alerts::default();
    let t = Instant::now();
    assert!(kinds(&step(&mut a, 50, false, t)).is_empty());
    assert_eq!(kinds(&step(&mut a, 20, false, t)), [Alert::Low]);
    assert!(kinds(&step(&mut a, 19, false, t)).is_empty(), "no repeat while still low");
    assert!(kinds(&step(&mut a, 15, false, t)).is_empty());
    assert_eq!(kinds(&step(&mut a, 10, false, t)), [Alert::Critical], "half the level is critical");
    assert!(kinds(&step(&mut a, 5, false, t)).is_empty());
}

#[test]
fn jumping_straight_to_critical_fires_only_critical() {
    let mut a = Alerts::default();
    assert_eq!(kinds(&step(&mut a, 8, false, Instant::now())), [Alert::Critical]);
}

#[test]
fn recovery_needs_the_margin_before_alerting_again() {
    let mut a = Alerts::default();
    let t = Instant::now();
    step(&mut a, 20, false, t);
    // Readings wobble around the level: 25 is within the 5-point margin, no new alert.
    assert!(kinds(&step(&mut a, 25, false, t)).is_empty());
    assert!(kinds(&step(&mut a, 20, false, t)).is_empty());
    // Back above level + margin: the alert is over and removed from the action centre.
    let o = step(&mut a, 26, false, t);
    assert_eq!(o.clear, [M]);
    assert_eq!(kinds(&step(&mut a, 20, false, t)), [Alert::Low], "a new discharge alerts again");
}

#[test]
fn charging_ends_the_alert() {
    let mut a = Alerts::default();
    let t = Instant::now();
    step(&mut a, 15, false, t);
    let o = step(&mut a, 15, true, t);
    assert!(o.fire.is_empty());
    assert_eq!(o.clear, [M], "the notification is removed when charging starts");
    // Unplugged while still low: alerts again.
    assert_eq!(kinds(&step(&mut a, 15, false, t)), [Alert::Low]);
}

#[test]
fn nothing_to_clear_without_an_alert() {
    let mut a = Alerts::default();
    let o = step(&mut a, 80, true, Instant::now());
    assert!(o.clear.is_empty(), "no toast::remove calls for devices that never alerted");
}

#[test]
fn snooze_waits_thirty_minutes() {
    let mut a = Alerts::default();
    let t = Instant::now();
    step(&mut a, 18, false, t);
    a.snooze(M, t);
    assert!(kinds(&step(&mut a, 17, false, t + Duration::from_secs(60))).is_empty());
    assert!(kinds(&step(&mut a, 16, false, t + SNOOZE - Duration::from_secs(1))).is_empty());
    assert_eq!(kinds(&step(&mut a, 16, false, t + SNOOZE)), [Alert::Low], "reminds when due");
}

#[test]
fn snooze_is_cancelled_by_charging() {
    // Regression: `||` left the snooze behind, so the next discharge stayed silent.
    let mut a = Alerts::default();
    let t = Instant::now();
    step(&mut a, 18, false, t);
    a.snooze(M, t);
    step(&mut a, 18, true, t);
    assert!(a.remind.is_empty() && a.alerted.is_empty());
    assert_eq!(kinds(&step(&mut a, 18, false, t)), [Alert::Low]);
}

#[test]
fn level_off_never_alerts() {
    let mut a = Alerts::default();
    let o = a.check(&[dev(Kind::Mouse, M, 3, false)], |_| 0, &[], Instant::now());
    assert!(o.fire.is_empty());
}

#[test]
fn low_levels_have_no_critical_step() {
    // Level 8: half is 4, below the 5% floor, so only the low alert.
    let mut a = Alerts::default();
    let t = Instant::now();
    let check = |a: &mut Alerts, l| kinds(&a.check(&[dev(Kind::Mouse, M, l, false)], |_| 8, &[], t));
    assert_eq!(check(&mut a, 8), [Alert::Low]);
    assert!(check(&mut a, 3).is_empty());
}

#[test]
fn disconnected_devices_are_ignored() {
    let mut a = Alerts::default();
    let o = a.check(&[offline(Kind::Mouse, M)], |_| 20, &[M.to_string()], Instant::now());
    assert!(o.fire.is_empty() && o.clear.is_empty());
}

#[test]
fn fully_charged_once_per_charge() {
    let mut a = Alerts::default();
    let t = Instant::now();
    step(&mut a, 90, true, t);
    assert_eq!(kinds(&step(&mut a, 100, true, t)), [Alert::Full]);
    assert!(kinds(&step(&mut a, 100, true, t)).is_empty(), "only once");
    assert!(kinds(&step(&mut a, 97, false, t)).is_empty());
    // Used below 95 %, charged again: notifies again.
    step(&mut a, 60, false, t);
    step(&mut a, 80, true, t);
    assert_eq!(kinds(&step(&mut a, 100, true, t)), [Alert::Full]);
}

#[test]
fn fully_charged_when_device_stops_reporting_charging_at_100() {
    let mut a = Alerts::default();
    let t = Instant::now();
    step(&mut a, 98, true, t);
    assert_eq!(kinds(&step(&mut a, 100, false, t)), [Alert::Full]);
}

#[test]
fn fully_charged_needs_a_charge_and_the_option() {
    let t = Instant::now();
    let mut a = Alerts::default();
    assert!(kinds(&step(&mut a, 100, false, t)).is_empty(), "a full device that never charged");
    let mut b = Alerts::default();
    b.check(&[dev(Kind::Mouse, M, 90, true)], |_| 20, &[], t);
    let o = b.check(&[dev(Kind::Mouse, M, 100, true)], |_| 20, &[], t);
    assert!(o.fire.is_empty(), "option off");
}

#[test]
fn alerts_are_per_device() {
    let mut a = Alerts::default();
    let t = Instant::now();
    let r = [dev(Kind::Mouse, "A", 15, false), dev(Kind::Headset, "B", 15, false)];
    let o = a.check(&r, |n| if n == "B" { 0 } else { 20 }, &[], t);
    assert_eq!(o.fire.len(), 1);
    assert_eq!(o.fire[0].0.name, "A");
}

// ---------------------------------------------------------------- tray ---

#[test]
fn tray_shows_pinned_devices_in_pin_order() {
    let r = [dev(Kind::Mouse, "A", 50, false), dev(Kind::Headset, "B", 40, false), offline(Kind::Gamepad, "C")];
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(tray_keys(&[], &[], &[], &r), [""], "nothing pinned: one automatic icon");
    assert_eq!(tray_keys(&s(&["B", "A"]), &[], &[], &r), ["B", "A"]);
    assert_eq!(tray_keys(&s(&["A"]), &s(&["A"]), &[], &r), [""], "hidden devices have no icon");
}

#[test]
fn disconnected_pinned_devices_keep_their_icon_by_kind_or_choice() {
    let r = [dev(Kind::Mouse, "A", 50, false), offline(Kind::Mouse, "M"), offline(Kind::Headset, "H"), offline(Kind::Keyboard, "K"), offline(Kind::Gamepad, "P"), offline(Kind::Bluetooth, "B")];
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let all = s(&["A", "M", "H", "K", "P", "B", "Gone"]);
    // Default: mice, headsets and keyboards keep theirs (dimmed with a cross); controllers,
    // other Bluetooth devices and devices no longer listed don't.
    assert_eq!(tray_keys(&all, &[], &[], &r), ["A", "M", "H", "K"]);
    // The user's choice wins, both ways.
    let choice = [("M".to_string(), false), ("P".to_string(), true)];
    assert_eq!(tray_keys(&all, &[], &choice, &r), ["A", "H", "K", "P"]);
    // Connected devices are shown whatever the choice; none left: the automatic icon.
    assert_eq!(tray_keys(&s(&["A"]), &[], &[("A".to_string(), false)], &r), ["A"]);
    assert_eq!(tray_keys(&s(&["P"]), &[], &[], &r), [""]);
}

#[test]
fn offline_icon_defaults_by_kind() {
    use crate::keeps_offline_icon as keep;
    assert!(keep(Some(Kind::Mouse), "x", &[]) && keep(Some(Kind::Headset), "x", &[]) && keep(Some(Kind::Keyboard), "x", &[]));
    assert!(!keep(Some(Kind::Gamepad), "x", &[]) && !keep(Some(Kind::Bluetooth), "x", &[]) && !keep(None, "x", &[]));
    assert!(!keep(Some(Kind::Mouse), "x", &[("x".into(), false)]));
    assert!(keep(Some(Kind::Gamepad), "x", &[("x".into(), true)]));
    assert!(keep(Some(Kind::Mouse), "x", &[("other".into(), false)]), "choices are per device");
}

#[test]
fn automatic_icon_shows_lowest_visible_connected_device() {
    let r = [dev(Kind::Mouse, "A", 50, false), dev(Kind::Headset, "B", 10, false), offline(Kind::Gamepad, "C")];
    assert_eq!(lowest_of(&r, &[]).map(|r| r.name.as_str()), Some("B"));
    assert_eq!(lowest_of(&r, &["B".into()]).map(|r| r.name.as_str()), Some("A"));
    assert!(lowest_of(&[offline(Kind::Mouse, "X")], &[]).is_none());
}

#[test]
fn tooltips_describe_state() {
    assert_eq!(describe(&dev(Kind::Mouse, "G305", 55, false), Some(9)), "G305: 55%");
    assert_eq!(describe(&dev(Kind::Mouse, "G305", 55, true), None), "G305: 55%, charging");
    assert_eq!(describe(&offline(Kind::Mouse, "G305"), None), "G305: not connected");
    assert_eq!(describe(&offline(Kind::Mouse, "G305"), Some(42)), "G305: not connected, 42%", "last level");
}

/// The tooltip buffer is 128 UTF-16 units including the terminating zero.
fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

#[test]
fn long_tooltips_fit_and_keep_whole_lines() {
    let line = |i: usize| format!("Wireless device number {i}: 55%, charging");
    let tip = (0..6).map(line).collect::<Vec<_>>().join("\n");
    let c = clamp_tip(tip.clone());
    assert!(utf16_len(&c) <= 127);
    assert!(c.lines().all(|l| (0..6).any(|i| line(i) == l)), "no line is cut in the middle: {c:?}");
    assert!(c.lines().count() >= 2);
}

#[test]
fn non_latin_tooltips_are_not_cut_short() {
    // 3-byte characters: a byte limit would keep only a third of what fits.
    let tip = "无线耳机：55%，正在充电\n".repeat(8);
    let c = clamp_tip(tip);
    assert!(utf16_len(&c) <= 127);
    assert!(utf16_len(&c) >= 100, "uses the space Windows allows ({} of 127)", utf16_len(&c));
}

#[test]
fn device_names_cannot_break_stored_lists() {
    // Names are keys in tab- and line-separated files and registry lists.
    assert_eq!(clean_name("Evil\tPad\n1700000000\tG305\t5\t0"), "Evil Pad 1700000000 G305 5 0");
    assert_eq!(clean_name("  Xbox\r\n Controller\0 "), "Xbox Controller");
    assert_eq!(clean_name("\n\t"), "?");
    assert_eq!(clean_name("无线耳机 Pro"), "无线耳机 Pro");
    assert_eq!(clean_name(&"W".repeat(500)).chars().count(), 100);
}

#[test]
fn forged_window_messages_carry_nothing() {
    // Another program can post our message ids; with no payload put, nothing is taken.
    let m: crate::Mailbox<String> = crate::Mailbox::new();
    assert_eq!(m.take(), None);
    m.put("G305".into());
    m.put("Xbox".into());
    assert_eq!(m.take().as_deref(), Some("G305"));
    assert_eq!(m.take().as_deref(), Some("Xbox"));
    assert_eq!(m.take(), None);
}

#[test]
fn devices_never_seen_on_this_pc_are_not_listed() {
    let mut seen = vec!["Logitech G305".to_string()];
    let mut r = vec![
        offline(Kind::Mouse, "Logitech G305"),                    // seen before, now off: listed
        offline(Kind::Headset, "Logitech PRO X 2 LIGHTSPEED"),    // never reported: not listed
        dev(Kind::Headset, "Arctis Nova 7X Gen 2", 80, false),    // reporting now: listed, remembered
    ];
    assert!(keep_known(&mut r, &mut seen), "a newly seen device is saved");
    let names: Vec<_> = r.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Logitech G305", "Arctis Nova 7X Gen 2"]);
    // The headset, switched off later, stays listed as not connected.
    let mut r = vec![offline(Kind::Headset, "Arctis Nova 7X Gen 2"), offline(Kind::Headset, "Logitech PRO X 2 LIGHTSPEED")];
    assert!(!keep_known(&mut r, &mut seen), "nothing new to save");
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].name, "Arctis Nova 7X Gen 2");
}

#[test]
fn removed_devices_come_back_only_when_they_report_again() {
    let mut seen = vec!["Xbox Wireless Controller".to_string()];
    // Removed (forgotten): no longer in `seen`, so not listed while it is off...
    seen.retain(|n| n != "Xbox Wireless Controller");
    let mut r = vec![offline(Kind::Gamepad, "Xbox Wireless Controller")];
    keep_known(&mut r, &mut seen);
    assert!(r.is_empty());
    // ...and listed again, remembered, as soon as it reports a level.
    let mut r = vec![dev(Kind::Gamepad, "Xbox Wireless Controller", 70, false)];
    assert!(keep_known(&mut r, &mut seen));
    assert_eq!(r.len(), 1);
}

#[test]
fn removing_a_device_forgets_its_alert_state() {
    let mut a = Alerts::default();
    let t = Instant::now();
    step(&mut a, 15, false, t); // low-battery alert fired
    a.snooze(M, t);
    a.forget(M);
    assert!(a.alerted.is_empty() && a.remind.is_empty() && a.full_done.is_empty() && a.was_charging.is_empty());
    // Back with the same low level: it alerts again, as a new device would.
    assert_eq!(step(&mut a, 15, false, t).fire.len(), 1);
}

#[test]
fn saved_lists_cannot_gain_lines_from_a_name() {
    let names = ["Pad\r\nInjected".to_string(), "G305".to_string()];
    assert_eq!(crate::list_text(&names), "Pad  Injected\nG305");
    assert_eq!(crate::list_text(&names).lines().count(), 2);
}

/// A list longer than any fixed buffer (here 20 000 characters, about 200 devices with
/// long names) reads back whole, not as missing; else the next save would wipe it.
#[test]
fn long_saved_lists_read_back_whole() {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteTreeW, RegSetKeyValueW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // A scratch key of its own, so the user's settings are never touched.
    let key = wide(&format!("Software\\BatteryTrayTest-{}", std::process::id()));
    let value = wide("Seen");
    for len in [0usize, 255, 256, 257, 4095, 4096, 20_000] {
        let text: String = (0..len).map(|i| if i % 100 == 99 { '\n' } else { 'é' }).collect();
        let v = wide(&text);
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), REG_SZ, v.as_ptr() as _, (v.len() * 2) as u32) };
        assert_eq!(crate::reg_string(key.as_ptr(), value.as_ptr()).as_deref(), Some(text.as_str()), "{len} characters");
    }
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
    assert_eq!(crate::reg_string(key.as_ptr(), value.as_ptr()), None, "a missing value is None");
}

#[test]
fn tray_style_is_per_device_with_a_default() {
    use crate::ui::TrayStyle::{Number, Ring};
    let lines = ["G305\tring".to_string(), "Pad\tnumber".to_string(), "broken".to_string(), "X\tsquare".to_string()];
    let styles = crate::parse_tray_styles(&lines);
    assert_eq!(styles, [("G305".to_string(), Ring), ("Pad".to_string(), Number)]);
    assert_eq!(crate::tray_style_of("G305", Number, &styles), Ring);
    assert_eq!(crate::tray_style_of("Pad", Ring, &styles), Number);
    assert_eq!(crate::tray_style_of("Other", Ring, &styles), Ring, "default for devices without a choice");
}

#[test]
fn a_device_with_several_usb_ids_is_listed_once() {
    use crate::devices::merge_by_name;
    let r = merge_by_name(vec![
        offline(Kind::Mouse, "Aerox"),                // dongle: not plugged in
        dev(Kind::Mouse, "Aerox", 80, true),          // cable: connected
        offline(Kind::Mouse, "Aerox"),                // another edition's IDs
        dev(Kind::Headset, "Arctis", 50, false),
    ]);
    assert_eq!(r.len(), 2);
    assert_eq!((r[0].name.as_str(), r[0].state.map(|s| s.level)), ("Aerox", Some(80)));
    assert_eq!(r[1].name, "Arctis");
    let r = merge_by_name(vec![offline(Kind::Mouse, "Aerox"), offline(Kind::Mouse, "Aerox")]);
    assert_eq!(r.len(), 1);
    assert!(r[0].state.is_none());
}

/// A mouse move redraws the flyout for the chart's reading only when the mouse is or was
/// over the chart, and has moved.
#[test]
fn chart_reading_redraws_only_over_the_chart() {
    let chart = Some([100.0, 200.0, 300.0, 150.0]);
    let (inside, inside2, outside) = (Some((150.0, 250.0)), Some((151.0, 250.0)), Some((50.0, 50.0)));
    assert!(crate::chart_moved(chart, inside, inside2), "moving over the chart");
    assert!(crate::chart_moved(chart, outside, inside), "onto it");
    assert!(crate::chart_moved(chart, inside, outside), "off it: the label goes");
    assert!(crate::chart_moved(chart, inside, None), "out of the flyout");
    assert!(!crate::chart_moved(chart, outside, Some((60.0, 50.0))), "elsewhere");
    assert!(!crate::chart_moved(chart, inside, inside), "not moved");
    assert!(!crate::chart_moved(None, inside, inside2), "no chart in this view");
}
