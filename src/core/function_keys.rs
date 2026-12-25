//! Optional F1–F12 layer for physical keyboards whose top row is media keys:
//! hold the chosen layer key with 1…0, minus or equals. Evdev scancodes in and
//! out.
//!
//! Whether the layer key is held comes from Android's meta state on each key
//! event, never from tracking the layer key's own presses. Android may keep a
//! modifier's release to itself (`OxygenOS` takes Search for its app drawer) or
//! deliver it on another input route, and a tracked "held" flag then stayed on
//! and turned digits into F keys until something reset it. Android computes the
//! meta state from the keyboard itself, before any of that filtering.
//!
//! The Alt keys are offered because every keyboard has them, and Right Ctrl
//! because desktop shortcuts never tell it from Left Ctrl. Some keyboards
//! cannot report a number key while both Alts are held (the `OnePlus` Pad 3
//! keyboard sends only 5, 6 and minus), so Alt+F keys need a Right Ctrl layer
//! there. Search is missing from many keyboards (and `OxygenOS` takes
//! Search+key chords before apps and accessibility services see them); Caps
//! Lock has no held state in Android.

pub const KEY_LEFTALT: u32 = 56;
pub const KEY_RIGHTALT: u32 = 100;
pub const KEY_RIGHTCTRL: u32 = 97;

/// Layer keys the setting may choose. Each one is reserved while selected.
pub const LAYER_KEYS: [u32; 3] = [KEY_RIGHTCTRL, KEY_RIGHTALT, KEY_LEFTALT];

/// `android.view.KeyEvent` meta state bits.
pub const META_ALT_LEFT_ON: u32 = 0x10;
pub const META_ALT_RIGHT_ON: u32 = 0x20;
pub const META_CTRL_RIGHT_ON: u32 = 0x4000;

/// Evdev codes of F1…F12 (F11 and F12 are not contiguous with F1…F10).
pub const FUNCTION_SCANCODES: [u32; 12] = [59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88];

/// Evdev codes of 1…0, minus and equals.
const NUMBER_ROW: std::ops::RangeInclusive<u32> = 2..=13;

/// A layer key the setting accepts, or 0 (off) for anything else.
pub fn layer_key(code: u32) -> u32 {
    if LAYER_KEYS.contains(&code) {
        code
    } else {
        0
    }
}

/// The meta state bit Android sets while `layer` is held.
fn layer_mask(layer: u32) -> u32 {
    match layer {
        KEY_LEFTALT => META_ALT_LEFT_ON,
        KEY_RIGHTALT => META_ALT_RIGHT_ON,
        KEY_RIGHTCTRL => META_CTRL_RIGHT_ON,
        _ => 0,
    }
}

/// Whether the selected layer key is down according to an event's meta state.
pub fn layer_held(layer: u32, meta_state: u32) -> bool {
    meta_state & layer_mask(layer) != 0
}

/// Whether `code` is the selected layer key.
fn is_layer_key(layer: u32, code: u32) -> bool {
    layer != 0 && code == layer
}

/// The F key number (1…12) for an evdev code, if it is one.
pub fn function_number(code: u32) -> Option<u32> {
    FUNCTION_SCANCODES
        .iter()
        .position(|&key| key == code)
        .map(|index| index as u32 + 1)
}

/// Per input route state. A key's mapping is fixed when it goes down, so a
/// settings change or letting go of the layer key first cannot strand an F
/// key in the guest. A press always decides afresh, so a lost release never
/// keeps a key mapped.
#[derive(Debug, Default)]
pub struct FunctionKeys {
    /// Candidate layer keys whose press reached the guest because they were
    /// not the layer key then; their release must reach it too.
    passed: [bool; LAYER_KEYS.len()],
    mapped_down: [bool; 12],
    physical_down: [bool; 12],
}

impl FunctionKeys {
    /// Translate one key transition. `layer` is the selected layer key, or 0
    /// when the setting is off; `meta_state` is the Android event's. `None`
    /// means the guest gets nothing. Callers drop Android's auto-repeats
    /// before this.
    pub fn translate(
        &mut self,
        layer: u32,
        code: u32,
        pressed: bool,
        meta_state: u32,
    ) -> Option<u32> {
        if let Some(slot) = LAYER_KEYS.iter().position(|&key| key == code) {
            if pressed {
                self.passed[slot] = !is_layer_key(layer, code);
                return self.passed[slot].then_some(code);
            }
            let passed = std::mem::take(&mut self.passed[slot]);
            return (passed || !is_layer_key(layer, code)).then_some(code);
        }

        if NUMBER_ROW.contains(&code) {
            let index = (code - NUMBER_ROW.start()) as usize;
            let mapped = if pressed {
                self.mapped_down[index] = layer_held(layer, meta_state);
                self.mapped_down[index]
            } else {
                std::mem::take(&mut self.mapped_down[index])
            };
            if mapped {
                // A real F key and its chord share one evdev key: keep it held
                // until both have been released.
                return (!self.physical_down[index]).then_some(FUNCTION_SCANCODES[index]);
            }
        } else if let Some(index) = FUNCTION_SCANCODES.iter().position(|&key| key == code) {
            self.physical_down[index] = pressed;
            if self.mapped_down[index] {
                return None;
            }
        }
        Some(code)
    }

    /// Forget every held key and return the keys the guest still holds, so
    /// the caller can release them when input moves away.
    pub fn release(&mut self) -> Vec<u32> {
        let passed = std::mem::take(&mut self.passed);
        let mapped = std::mem::take(&mut self.mapped_down);
        let physical = std::mem::take(&mut self.physical_down);
        let function_keys = FUNCTION_SCANCODES
            .into_iter()
            .enumerate()
            .filter(|(index, _)| mapped[*index] || physical[*index])
            .map(|(_, code)| code);
        LAYER_KEYS
            .into_iter()
            .zip(passed)
            .filter(|(_, passed)| *passed)
            .map(|(code, _)| code)
            .chain(function_keys)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_1: u32 = 2;
    const KEY_5: u32 = 6;
    const KEY_EQUAL: u32 = 13;
    const KEY_F1: u32 = 59;
    const KEY_F12: u32 = 88;
    const KEY_LEFTSHIFT: u32 = 42;
    const KEY_LEFTCTRL: u32 = 29;
    const META_SHIFT_ON: u32 = 0x1;
    const META_ALT_ON: u32 = 0x2;
    const META_SHIFT_LEFT_ON: u32 = 0x40;
    const META_CTRL_ON: u32 = 0x1000;
    const META_CTRL_LEFT_ON: u32 = 0x2000;

    fn held(layer: u32) -> u32 {
        layer_mask(layer)
    }

    /// The Android meta state while `key` is held, as the Pad keyboard
    /// reports it (the side bit and the shared bit).
    fn meta_of(key: u32) -> u32 {
        match key {
            KEY_LEFTALT => META_ALT_ON | META_ALT_LEFT_ON,
            KEY_RIGHTALT => META_ALT_ON | META_ALT_RIGHT_ON,
            KEY_LEFTCTRL => META_CTRL_ON | META_CTRL_LEFT_ON,
            KEY_RIGHTCTRL => META_CTRL_ON | META_CTRL_RIGHT_ON,
            KEY_LEFTSHIFT => META_SHIFT_ON | META_SHIFT_LEFT_ON,
            _ => 0,
        }
    }

    /// Hold `modifier`, then the layer key, tap `digit`, and let go in the
    /// same order. Returns every key transition the guest gets.
    fn chord(layer: u32, modifier: u32, digit: u32) -> Vec<(u32, bool)> {
        let mut keys = FunctionKeys::default();
        let mut held: Vec<u32> = Vec::new();
        let mut out = Vec::new();
        let mut send = |held: &[u32], code: u32, pressed: bool| {
            // Android's meta state covers every modifier held at the time.
            let meta = held.iter().fold(0, |meta, &key| meta | meta_of(key));
            if let Some(code) = keys.translate(layer, code, pressed, meta) {
                out.push((code, pressed));
            }
        };
        for key in [modifier, layer] {
            held.push(key);
            send(&held, key, true);
        }
        send(&held, digit, true);
        send(&held, digit, false);
        for key in [modifier, layer] {
            held.retain(|&other| other != key);
            send(&held, key, false);
        }
        out
    }

    #[test]
    fn modifiers_combine_with_every_layer_key() {
        const KEY_4: u32 = 5;
        let (f4, f5, f12) = (62, 63, KEY_F12);
        for layer in LAYER_KEYS {
            let alt = if layer == KEY_LEFTALT {
                KEY_RIGHTALT
            } else {
                KEY_LEFTALT
            };
            // Alt+F4 closes the focused window.
            assert_eq!(
                chord(layer, alt, KEY_4),
                vec![(alt, true), (f4, true), (f4, false), (alt, false)],
                "Alt+F4 with layer {layer}"
            );
            assert_eq!(
                chord(layer, KEY_LEFTSHIFT, KEY_5),
                vec![
                    (KEY_LEFTSHIFT, true),
                    (f5, true),
                    (f5, false),
                    (KEY_LEFTSHIFT, false)
                ],
                "Shift+F5 with layer {layer}"
            );
            assert_eq!(
                chord(layer, KEY_LEFTCTRL, KEY_EQUAL),
                vec![
                    (KEY_LEFTCTRL, true),
                    (f12, true),
                    (f12, false),
                    (KEY_LEFTCTRL, false)
                ],
                "Ctrl+F12 with layer {layer}"
            );
        }
    }

    #[test]
    fn the_other_ctrl_is_not_the_layer() {
        // With Right Ctrl as the layer key, Left Ctrl alone keeps Ctrl+digit.
        let mut keys = FunctionKeys::default();
        let left = meta_of(KEY_LEFTCTRL);
        assert_eq!(
            keys.translate(KEY_RIGHTCTRL, KEY_LEFTCTRL, true, left),
            Some(KEY_LEFTCTRL)
        );
        assert_eq!(
            keys.translate(KEY_RIGHTCTRL, KEY_1, true, left),
            Some(KEY_1)
        );
        assert_eq!(
            keys.translate(KEY_RIGHTCTRL, KEY_1, false, left),
            Some(KEY_1)
        );
        // And Right Ctrl is an ordinary Ctrl while an Alt key is the layer.
        let right = meta_of(KEY_RIGHTCTRL);
        assert_eq!(
            keys.translate(KEY_RIGHTALT, KEY_RIGHTCTRL, true, right),
            Some(KEY_RIGHTCTRL)
        );
        assert_eq!(
            keys.translate(KEY_RIGHTALT, KEY_1, true, right),
            Some(KEY_1)
        );
    }

    #[test]
    fn off_passes_everything_through() {
        let mut keys = FunctionKeys::default();
        let alt = META_ALT_RIGHT_ON;
        assert_eq!(
            keys.translate(0, KEY_RIGHTALT, true, alt),
            Some(KEY_RIGHTALT)
        );
        assert_eq!(keys.translate(0, KEY_1, true, alt), Some(KEY_1));
        assert_eq!(keys.translate(0, KEY_1, false, alt), Some(KEY_1));
        assert_eq!(
            keys.translate(0, KEY_RIGHTALT, false, 0),
            Some(KEY_RIGHTALT)
        );
    }

    #[test]
    fn the_layer_key_turns_the_number_row_into_f_keys() {
        for layer in LAYER_KEYS {
            let mut keys = FunctionKeys::default();
            let meta = held(layer);
            assert_eq!(keys.translate(layer, layer, true, meta), None);
            assert_eq!(keys.translate(layer, KEY_1, true, meta), Some(KEY_F1));
            assert_eq!(keys.translate(layer, KEY_1, false, meta), Some(KEY_F1));
            assert_eq!(keys.translate(layer, KEY_EQUAL, true, meta), Some(KEY_F12));
            assert_eq!(keys.translate(layer, KEY_EQUAL, false, meta), Some(KEY_F12));
            assert_eq!(keys.translate(layer, layer, false, 0), None);
            assert_eq!(keys.translate(layer, KEY_1, true, 0), Some(KEY_1));
        }
    }

    #[test]
    fn a_lost_layer_release_cannot_keep_the_layer_on() {
        // Android kept the layer key's release (or sent it another way):
        // the next digit without the layer bit is a digit.
        let mut keys = FunctionKeys::default();
        let meta = held(KEY_LEFTALT);
        assert_eq!(keys.translate(KEY_LEFTALT, KEY_LEFTALT, true, meta), None);
        assert_eq!(keys.translate(KEY_LEFTALT, KEY_5, true, 0), Some(KEY_5));
        assert_eq!(keys.translate(KEY_LEFTALT, KEY_5, false, 0), Some(KEY_5));
    }

    #[test]
    fn a_layer_press_seen_on_no_route_still_maps() {
        // The layer key's own press reached another route, not this one.
        let mut keys = FunctionKeys::default();
        let f5 = FUNCTION_SCANCODES[4];
        let meta = held(KEY_RIGHTALT);
        assert_eq!(keys.translate(KEY_RIGHTALT, KEY_5, true, meta), Some(f5));
        assert_eq!(keys.translate(KEY_RIGHTALT, KEY_5, false, 0), Some(f5));
    }

    #[test]
    fn other_modifiers_still_reach_the_guest() {
        let mut keys = FunctionKeys::default();
        let meta = held(KEY_RIGHTALT) | META_SHIFT_ON;
        assert_eq!(
            keys.translate(KEY_RIGHTALT, KEY_LEFTSHIFT, true, META_SHIFT_ON),
            Some(KEY_LEFTSHIFT)
        );
        assert_eq!(keys.translate(KEY_RIGHTALT, KEY_RIGHTALT, true, meta), None);
        assert_eq!(keys.translate(KEY_RIGHTALT, KEY_5, true, meta), Some(63)); // Shift+F5
        assert_eq!(
            keys.translate(KEY_RIGHTALT, KEY_LEFTALT, true, meta | META_ALT_LEFT_ON),
            Some(KEY_LEFTALT)
        );
    }

    #[test]
    fn releasing_the_layer_key_first_still_releases_the_f_key() {
        let mut keys = FunctionKeys::default();
        let meta = held(KEY_RIGHTALT);
        keys.translate(KEY_RIGHTALT, KEY_RIGHTALT, true, meta);
        assert_eq!(
            keys.translate(KEY_RIGHTALT, KEY_1, true, meta),
            Some(KEY_F1)
        );
        assert_eq!(keys.translate(KEY_RIGHTALT, KEY_RIGHTALT, false, 0), None);
        assert_eq!(keys.translate(KEY_RIGHTALT, KEY_1, false, 0), Some(KEY_F1));
    }

    #[test]
    fn a_settings_change_mid_chord_does_not_strand_keys() {
        let mut keys = FunctionKeys::default();
        let meta = held(KEY_RIGHTALT);
        keys.translate(KEY_RIGHTALT, KEY_RIGHTALT, true, meta);
        assert_eq!(
            keys.translate(KEY_RIGHTALT, KEY_1, true, meta),
            Some(KEY_F1)
        );
        // Switched off while held: the F key still lifts as the F key. The
        // swallowed Alt's lone release is harmless to the guest.
        assert_eq!(keys.translate(0, KEY_1, false, meta), Some(KEY_F1));
        assert_eq!(
            keys.translate(0, KEY_RIGHTALT, false, 0),
            Some(KEY_RIGHTALT)
        );
        // Switched on while Alt was held as a normal key: its release goes through.
        let left = META_ALT_LEFT_ON;
        assert_eq!(
            keys.translate(0, KEY_LEFTALT, true, left),
            Some(KEY_LEFTALT)
        );
        assert_eq!(
            keys.translate(KEY_LEFTALT, KEY_LEFTALT, false, 0),
            Some(KEY_LEFTALT)
        );
    }

    #[test]
    fn a_real_f_key_and_its_chord_share_one_press() {
        let mut keys = FunctionKeys::default();
        let meta = held(KEY_RIGHTALT);
        assert_eq!(
            keys.translate(KEY_RIGHTALT, KEY_1, true, meta),
            Some(KEY_F1)
        );
        assert_eq!(keys.translate(KEY_RIGHTALT, KEY_F1, true, meta), None);
        assert_eq!(keys.translate(KEY_RIGHTALT, KEY_1, false, meta), None);
        assert_eq!(
            keys.translate(KEY_RIGHTALT, KEY_F1, false, meta),
            Some(KEY_F1)
        );
    }

    #[test]
    fn release_names_the_keys_the_guest_still_holds() {
        let mut keys = FunctionKeys::default();
        let meta = held(KEY_RIGHTALT) | META_ALT_LEFT_ON;
        keys.translate(KEY_RIGHTALT, KEY_LEFTALT, true, meta);
        keys.translate(KEY_RIGHTALT, KEY_EQUAL, true, meta);
        assert_eq!(keys.release(), vec![KEY_LEFTALT, KEY_F12]);
        assert_eq!(keys.translate(KEY_RIGHTALT, KEY_1, true, 0), Some(KEY_1));
    }

    #[test]
    fn only_listed_layer_keys_are_accepted() {
        assert_eq!(layer_key(KEY_RIGHTALT), KEY_RIGHTALT);
        assert_eq!(layer_key(KEY_LEFTALT), KEY_LEFTALT);
        assert_eq!(layer_key(KEY_RIGHTCTRL), KEY_RIGHTCTRL);
        assert_eq!(layer_key(KEY_LEFTCTRL), 0); // every Ctrl shortcut needs one Ctrl
        assert_eq!(layer_key(58), 0); // Caps Lock: Android has no "held" state for it
        assert_eq!(layer_key(125), 0); // Search: OxygenOS takes its chords
        assert_eq!(layer_key(30), 0);
        assert_eq!(function_number(88), Some(12));
        assert_eq!(function_number(2), None);
    }
}
