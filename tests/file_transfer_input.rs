#[path = "../src/android/anland/protocol.rs"]
#[allow(dead_code)]
mod protocol;

use protocol::*;

#[test]
fn multitouch_cleanup_tracks_each_finger_without_treating_motion_as_a_press() {
    for id in [0, 1, 17, 250] {
        assert_eq!(
            InputEvent::touch(INPUT_ACTION_DOWN, 25.0, 50.0, id).press_edge(),
            Some((id, true))
        );
        assert_eq!(
            InputEvent::touch(INPUT_ACTION_MOVE, 25.0, 100.0, id).press_edge(),
            None
        );
        assert_eq!(
            InputEvent::touch(INPUT_ACTION_UP, 0.0, 0.0, id).press_edge(),
            Some((id, false))
        );
    }
    assert_eq!(InputEvent::touch_frame().press_edge(), None);
    assert_eq!(
        InputEvent::key(INPUT_ACTION_DOWN, 29).press_edge(),
        Some((29, true))
    );
    assert_eq!(
        InputEvent::pointer_button(0x110, false).press_edge(),
        Some((0x110, false))
    );
}

/// A press and a lift in one touch frame crash Qt's tap handlers, and
/// `adb shell input tap` or a busy app delivers both in one batch.
#[test]
fn a_press_and_its_lift_never_share_a_touch_frame() {
    let point = |action| InputEvent::touch(action, 300.0, 300.0, 0);
    assert!(point(INPUT_ACTION_DOWN).starts_touch_frame());
    assert!(point(INPUT_ACTION_UP).starts_touch_frame());
    // Two fingers that move together still arrive as one motion.
    assert!(!point(INPUT_ACTION_MOVE).starts_touch_frame());
    assert!(!InputEvent::key(INPUT_ACTION_DOWN, 30).starts_touch_frame());
}
