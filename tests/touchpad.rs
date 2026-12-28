//! The motion and scroll model every trackpad path shares.

use localdesktop::core::touchpad::{
    pixels_per_point, pointer_gain, scroll_gain, FingerMotion, PinchGate, ScrollStep, Scrolling,
};

const MS: i64 = 1_000_000;
/// A 120 Hz touchpad.
const REPORT: i64 = 8 * MS;

/// Pointer travel in points for a straight stroke at a steady speed.
fn stroke(speed: f64, length: f64) -> f64 {
    let mut motion = FingerMotion::pointer();
    let step = speed * REPORT as f64 / 1e9;
    let samples = (length / step).round() as i64;
    (0..samples)
        .map(|i| motion.feed(step, 0.0, i * REPORT).0)
        .sum()
}

fn within(value: f64, target: f64, share: f64) -> bool {
    (value - target).abs() <= target.abs() * share
}

#[test]
fn gain_follows_the_macos_curve() {
    // Finger mm/s and points per mm at the default tracking speed.
    for (speed, gain) in [
        (1.0, 3.68),
        (10.0, 4.19),
        (30.0, 5.30),
        (75.0, 7.82),
        (150.0, 12.04),
        (300.0, 20.59),
        (600.0, 30.99),
        (1000.0, 34.61),
    ] {
        assert!(within(pointer_gain(speed), gain, 0.03), "{speed} mm/s");
    }
    let mut last = 0.0;
    for speed in 0..3000 {
        let gain = pointer_gain(f64::from(speed));
        assert!(gain >= last, "a faster finger never slows the pointer");
        last = gain;
    }
}

#[test]
fn a_slow_finger_moves_the_pointer_less_than_itself() {
    // A MacBook's screen shows five points per millimetre.
    assert!(stroke(5.0, 10.0) / 10.0 < 5.0);
    // Ten millimetres of flick go far further than ten of crawl.
    assert!(stroke(500.0, 50.0) > 5.0 * stroke(5.0, 50.0));
}

#[test]
fn slow_movement_keeps_its_fractions() {
    // 0.02 mm per report is far less than a pixel, yet all of it counts.
    let travelled = stroke(2.5, 5.0);
    assert!(within(travelled, 5.0 * pointer_gain(2.5), 0.01));
}

#[test]
fn report_rate_does_not_change_the_travel() {
    for rate in [60.0, 125.0, 240.0, 480.0] {
        let mut motion = FingerMotion::pointer();
        let samples = (0.5 * rate) as i64;
        let step = 100.0 * 0.5 / samples as f64;
        let travelled: f64 = (0..samples)
            .map(|i| motion.feed(step, 0.0, (i as f64 * 1e9 / rate) as i64).0)
            .sum();
        assert!(
            within(travelled, 50.0 * pointer_gain(100.0), 0.05),
            "{rate} Hz"
        );
    }
}

#[test]
fn a_new_stroke_starts_slowly() {
    let mut motion = FingerMotion::pointer();
    for i in 0..10 {
        motion.feed(4.0, 0.0, i * REPORT);
    }
    // The finger lifted, came back, and rolled a little as it landed.
    let (dx, _) = motion.feed(0.2, 0.0, 500 * MS);
    assert!(dx < 0.2 * 3.7, "no speed carries over from the last stroke");
}

#[test]
fn jitter_at_rest_is_not_speed() {
    let mut motion = FingerMotion::pointer();
    let mut travel = (0.0, 0.0);
    for i in 0..200 {
        let jitter = if i % 2 == 0 { 0.05 } else { -0.05 };
        let (dx, dy) = motion.feed(jitter, -jitter, i * 4 * MS);
        travel = (travel.0 + dx, travel.1 + dy);
    }
    assert!(travel.0.abs() < 0.5 && travel.1.abs() < 0.5, "{travel:?}");
}

#[test]
fn time_that_repeats_or_runs_back_is_harmless() {
    let mut motion = FingerMotion::pointer();
    for time in [100, 100, 90, 90, 2000] {
        let (dx, dy) = motion.feed(1.0, 1.0, time * MS);
        assert!(dx.is_finite() && dy.is_finite() && dx > 0.0 && dx < 40.0);
    }
}

#[test]
fn a_slow_scroll_is_even() {
    let mut motion = FingerMotion::scroll();
    for i in 0..100 {
        let (dx, dy) = motion.feed(0.0, 0.2, i * REPORT);
        assert_eq!(dx, 0.0);
        assert!(within(dy, 0.2 * scroll_gain(0.0), 0.07), "{dy}");
    }
    assert!(scroll_gain(400.0) > 2.0 * scroll_gain(20.0));
}

#[test]
fn a_point_is_the_same_share_of_every_screen() {
    assert!((pixels_per_point(3024, 1964) - 2.0).abs() < 1e-9);
    assert!((pixels_per_point(1272, 2772) - pixels_per_point(2772, 1272)).abs() < 1e-9);
}

/// Feeds a steady scroll and returns what came out, with the last sample's time.
fn scroll(
    scrolling: &mut Scrolling,
    start: i64,
    samples: i64,
    dx: f64,
    dy: f64,
) -> (f64, f64, i64) {
    let mut out = (0.0, 0.0);
    for i in 0..samples {
        let (x, y) = scrolling.feed(dx, dy, start + i * REPORT, 1.0);
        out = (out.0 + x, out.1 + y);
    }
    (out.0, out.1, start + (samples - 1) * REPORT)
}

/// Runs momentum at 120 frames a second to its end.
fn glide(scrolling: &mut Scrolling, from: i64) -> (f64, f64, f64) {
    let (mut x, mut y) = (0.0, 0.0);
    for frame in 1..2000 {
        let now = from + frame * REPORT;
        match scrolling.step(now) {
            ScrollStep::Move(dx, dy) => (x, y) = (x + dx, y + dy),
            ScrollStep::End => return (x, y, (now - from) as f64 / 1e9),
            ScrollStep::None => {}
        }
    }
    panic!("momentum never ends");
}

#[test]
fn a_flick_glides_on_and_comes_to_rest() {
    let mut scrolling = Scrolling::new();
    let (_, _, last) = scroll(&mut scrolling, 0, 20, 0.0, 8.0);
    assert!(!scrolling.lift(last + 10 * MS), "the scroll stays open");
    assert!(scrolling.needs_steps());
    // 1000 points per second, half of them a second's fade away.
    let (x, y, seconds) = glide(&mut scrolling, last + 10 * MS);
    assert_eq!(x, 0.0);
    assert!(within(y, 500.0, 0.05), "{y}");
    assert!((1.5..3.0).contains(&seconds), "{seconds}");
    assert!(!scrolling.needs_steps());
}

#[test]
fn momentum_starts_at_the_fingers_speed() {
    let mut scrolling = Scrolling::new();
    let (_, _, last) = scroll(&mut scrolling, 0, 20, 0.0, -8.0);
    scrolling.lift(last + REPORT);
    let ScrollStep::Move(_, y) = scrolling.step(last + 2 * REPORT) else {
        panic!("no momentum");
    };
    assert!(within(y, -8.0, 0.05), "no jump at the lift: {y}");
}

#[test]
fn momentum_does_not_depend_on_the_frame_rate() {
    let travel = |frame: i64| {
        let mut scrolling = Scrolling::new();
        let (_, _, last) = scroll(&mut scrolling, 0, 20, 0.0, 8.0);
        scrolling.lift(last);
        let mut y = 0.0;
        for i in 1..=(400 * MS / frame) {
            if let ScrollStep::Move(_, dy) = scrolling.step(last + i * frame) {
                y += dy;
            }
        }
        y
    };
    assert!(within(travel(8 * MS), travel(16 * MS), 0.001));
}

#[test]
fn fingers_that_rest_or_creep_leave_no_momentum() {
    let mut scrolling = Scrolling::new();
    let (_, _, last) = scroll(&mut scrolling, 0, 20, 0.0, 8.0);
    assert!(scrolling.lift(last + 60 * MS), "rested before the lift");
    let (_, _, last) = scroll(&mut scrolling, 1000 * MS, 20, 0.0, 0.4);
    assert!(
        !scrolling.lift(last),
        "apps would add momentum of their own"
    );
    assert_eq!(scrolling.step(last + 100 * MS), ScrollStep::None);
    assert_eq!(scrolling.step(last + 210 * MS), ScrollStep::End);
}

#[test]
fn a_finger_on_the_pad_stops_momentum_and_apps_see_it_rest() {
    let mut scrolling = Scrolling::new();
    let (_, _, last) = scroll(&mut scrolling, 0, 20, 0.0, 8.0);
    scrolling.lift(last);
    assert!(matches!(
        scrolling.step(last + REPORT),
        ScrollStep::Move(..)
    ));
    scrolling.stop_glide();
    assert_eq!(scrolling.step(last + 100 * MS), ScrollStep::None);
    assert_eq!(scrolling.step(last + 220 * MS), ScrollStep::End);
    assert_eq!(scrolling.step(last + 230 * MS), ScrollStep::None);
}

#[test]
fn a_tap_that_stops_momentum_is_not_a_click() {
    let flick = || {
        let mut scrolling = Scrolling::new();
        let (_, _, last) = scroll(&mut scrolling, 0, 20, 0.0, 8.0);
        scrolling.lift(last);
        scrolling.step(last + 100 * MS);
        (scrolling, last + 100 * MS)
    };
    // The landing is known, as it is where Portal sees every finger.
    let (mut scrolling, now) = flick();
    scrolling.land(now);
    assert!(scrolling.click(now + 80 * MS));
    assert!(!scrolling.click(now + 160 * MS), "the next tap clicks");
    let (mut scrolling, now) = flick();
    scrolling.land(now);
    assert!(!scrolling.click(now + 400 * MS), "a later press clicks");
    // Android's recognizer only reports the tap itself.
    let (mut scrolling, now) = flick();
    assert!(scrolling.click(now));
    assert!(matches!(scrolling.step(now + REPORT), ScrollStep::None));
    // The page is as good as still.
    let (mut scrolling, now) = flick();
    scrolling.step(now + 1500 * MS);
    assert!(!scrolling.click(now + 1500 * MS));
    assert!(!Scrolling::new().click(0));
}

#[test]
fn scrolling_again_during_momentum_is_one_scroll() {
    let mut scrolling = Scrolling::new();
    let (_, _, last) = scroll(&mut scrolling, 0, 20, 0.0, 8.0);
    scrolling.lift(last);
    scrolling.step(last + 30 * MS);
    scrolling.stop_glide();
    let (_, y, _) = scroll(&mut scrolling, last + 60 * MS, 5, 0.0, 8.0);
    assert_eq!(y, 40.0);
    assert!(!scrolling.needs_steps(), "no late end cuts it off");
}

#[test]
fn moving_the_pointer_stops_momentum() {
    let mut scrolling = Scrolling::new();
    let (_, _, last) = scroll(&mut scrolling, 0, 20, 0.0, 8.0);
    scrolling.pointer_at(500.0, 500.0);
    scrolling.lift(last);
    scrolling.pointer_at(501.0, 500.0);
    assert!(matches!(
        scrolling.step(last + REPORT),
        ScrollStep::Move(..)
    ));
    scrolling.pointer_at(505.0, 500.0);
    assert_eq!(scrolling.step(last + 2 * REPORT), ScrollStep::None);
}

#[test]
fn a_crooked_vertical_scroll_stays_vertical() {
    let mut scrolling = Scrolling::new();
    // About 15 degrees off, as a finger's arc is.
    let (x, y, last) = scroll(&mut scrolling, 0, 40, 1.6, 6.0);
    assert_eq!(x, 0.0);
    assert_eq!(y, 240.0);
    scrolling.lift(last);
    let (x, y, _) = glide(&mut scrolling, last);
    assert_eq!(x, 0.0);
    assert!(y > 0.0);
}

#[test]
fn a_diagonal_scroll_goes_both_ways() {
    let mut scrolling = Scrolling::new();
    let (x, y, _) = scroll(&mut scrolling, 0, 40, 5.0, 6.0);
    assert!(x > 150.0 && y > 200.0, "{x} {y}");
}

#[test]
fn a_scroll_that_turns_changes_axis() {
    let mut scrolling = Scrolling::new();
    let (_, _, last) = scroll(&mut scrolling, 0, 20, 0.0, 6.0);
    // Straight on into a sideways scroll without lifting.
    let (x, _, _) = scroll(&mut scrolling, last + REPORT, 60, 6.0, 0.0);
    assert!(x > 200.0, "{x}");
}

#[test]
fn a_sideways_swipe_ends_with_the_lift() {
    let mut scrolling = Scrolling::new();
    let (x, _, last) = scroll(&mut scrolling, 0, 20, 8.0, 0.5);
    assert_eq!(x, 160.0);
    assert!(scrolling.lift(last), "browsers go back when it ends");
    assert!(!scrolling.lift(last + REPORT), "it ends once");
}

#[test]
fn a_cancelled_scroll_ends_at_once() {
    let mut scrolling = Scrolling::new();
    assert!(!scrolling.cancel());
    let (_, _, last) = scroll(&mut scrolling, 0, 20, 0.0, 8.0);
    scrolling.lift(last);
    assert!(scrolling.cancel());
    assert!(!scrolling.needs_steps());
    assert_eq!(scrolling.step(last + 500 * MS), ScrollStep::None);
}

/// Feeds a pinch whose scale goes evenly to `scale` over `time`, and returns
/// when it began to zoom and the last zoom.
fn pinch(last_scroll: Option<i64>, scale: f64, time: i64) -> (Option<i64>, Option<f64>) {
    let mut gate = PinchGate::default();
    gate.start(0, last_scroll);
    let mut began = None;
    let mut last = 1.0;
    let mut now = 0;
    while now <= time {
        last = scale.powf(now as f64 / time as f64);
        if let Some((zoom, begins)) = gate.feed(last, now) {
            assert_eq!(begins, began.is_none(), "it begins once");
            if begins {
                assert_eq!(zoom, 1.0, "no jump over the threshold");
                began = Some(now);
            }
        }
        now += REPORT;
    }
    (began, gate.end(last))
}

#[test]
fn a_clear_pinch_zooms_soon() {
    // Fingers from 20 to 50 mm apart, and back.
    for scale in [2.5, 0.4] {
        let (began, zoom) = pinch(None, scale, 300 * MS);
        assert!(began.unwrap() < 70 * MS, "{began:?}");
        let zoom = zoom.unwrap();
        assert!(
            (zoom > 2.0) == (scale > 1.0) && (zoom < 0.5) == (scale < 1.0),
            "{zoom}"
        );
    }
    // A slow, careful one: half as far apart again in a second.
    assert!(pinch(None, 1.5, 1000 * MS).0.unwrap() < 450 * MS);
}

#[test]
fn scrolling_fingers_that_drift_do_not_zoom() {
    // 3 mm on 25 mm during a flick, and a slow drift over a long scroll.
    assert_eq!(pinch(None, 1.12, 150 * MS), (None, None));
    assert_eq!(pinch(None, 1.4, 2000 * MS), (None, None));
}

#[test]
fn fingers_that_settle_apart_and_scroll_do_not_zoom() {
    // What Android 16 reports for 6 mm of settling before a scroll.
    let mut gate = PinchGate::default();
    gate.start(0, None);
    for (sample, scale) in [1.234, 1.26, 1.28, 1.29].into_iter().enumerate() {
        assert_eq!(gate.feed(scale, sample as i64 * REPORT), None);
    }
    assert_eq!(gate.end(1.29), None);
    // A quick pinch that starts the same way but goes on.
    gate.start(0, None);
    assert_eq!(gate.feed(1.21, 0), None);
    assert!(gate.feed(1.31, 3 * REPORT).is_some());
}

#[test]
fn the_rest_of_a_scroll_does_not_zoom() {
    assert_eq!(pinch(Some(-20 * MS), 1.3, 200 * MS), (None, None));
    assert!(pinch(Some(-20 * MS), 2.5, 300 * MS).0.is_some());
    // Some time after the scroll it is a pinch like any other.
    assert!(pinch(Some(-600 * MS), 1.3, 200 * MS).0.is_some());
}

#[test]
fn a_pinch_starts_over_after_the_last() {
    let mut gate = PinchGate::default();
    gate.start(0, None);
    assert_eq!(gate.feed(1.2, 40 * MS), None);
    assert!(gate.feed(1.5, 50 * MS).is_some());
    assert!(gate.end(1.5).is_some());
    assert_eq!(gate.end(1.5), None);
    gate.start(200 * MS, None);
    assert_eq!(gate.feed(1.02, 210 * MS), None);
}
