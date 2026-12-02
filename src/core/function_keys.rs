//! Optional F1–F12 layer for physical keyboards whose top row is media keys:
//! hold the chosen layer key with 1…0, minus or equals. Evdev scancodes in and
//! out.
//!
//! Whether the layer key is held comes from Android's meta state on each key
//! event, never from tracking the layer key's own presses. Android may keep a
//! modifier's release to itself (OxygenOS takes Search for its app drawer) or
//! deliver it on another input route, and a tracked "held" flag then stayed on
//! and turned digits into F keys until something reset it. Android computes the
//! meta state from the keyboard itself, before any of that filtering.
//!
//! Search (Meta) can't be a layer key on OxygenOS: its tablet-keyboard shortcut
//! handler takes every Search+key chord before apps and accessibility services.
//! Caps Lock can't either: Android knows whether it is locked, not held.

pub const KEY_LEFTALT: u32 = 56;
pub const KEY_RIGHTALT: u32 = 100;

/// Layer keys the setting may choose. Each one is reserved while selected.
pub const LAYER_KEYS: [u32; 2] = [KEY_RIGHTALT, KEY_LEFTALT];

/// `android.view.KeyEvent` meta state bits.
pub const META_SHIFT_ON: u32 = 0x1;
pub const META_ALT_ON: u32 = 0x2;
pub const META_ALT_LEFT_ON: u32 = 0x10;
pub const META_ALT_RIGHT_ON: u32 = 0x20;
pub const META_CTRL_ON: u32 = 0x1000;
pub const META_META_ON: u32 = 0x10000;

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

/// The other modifiers held with a chord, for the on-screen strip: the layer
/// key's own bit is left out, so Right Alt as the layer doesn't read as "Alt".
pub fn chord_modifiers(layer: u32, meta_state: u32) -> u32 {
    let mut held = meta_state & (META_SHIFT_ON | META_CTRL_ON | META_META_ON);
    let alt = META_ALT_LEFT_ON | META_ALT_RIGHT_ON;
    if meta_state & alt & !layer_mask(layer) != 0 {
        held |= META_ALT_ON;
    }
    held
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

    fn held(layer: u32) -> u32 {
        layer_mask(layer)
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
    fn chord_modifiers_leave_out_the_layer_key() {
        let both_alts = META_ALT_LEFT_ON | META_ALT_RIGHT_ON | META_ALT_ON;
        assert_eq!(
            chord_modifiers(KEY_RIGHTALT, META_ALT_RIGHT_ON | META_ALT_ON),
            0
        );
        assert_eq!(chord_modifiers(KEY_RIGHTALT, both_alts), META_ALT_ON);
        assert_eq!(
            chord_modifiers(KEY_LEFTALT, META_ALT_LEFT_ON | META_CTRL_ON | META_SHIFT_ON),
            META_CTRL_ON | META_SHIFT_ON
        );
        assert_eq!(chord_modifiers(KEY_RIGHTALT, META_META_ON), META_META_ON);
    }

    #[test]
    fn only_listed_layer_keys_are_accepted() {
        assert_eq!(layer_key(KEY_RIGHTALT), KEY_RIGHTALT);
        assert_eq!(layer_key(KEY_LEFTALT), KEY_LEFTALT);
        assert_eq!(layer_key(58), 0); // Caps Lock: Android has no "held" state for it
        assert_eq!(layer_key(125), 0); // Search: OxygenOS takes its chords
        assert_eq!(layer_key(30), 0);
        assert_eq!(function_number(88), Some(12));
        assert_eq!(function_number(2), None);
    }
}
