//! Optional F1–F12 layer for physical keyboards without a function row: hold
//! the chosen layer key with 1…0, minus or equals. Evdev scancodes in and out.

/// Layer keys the setting may choose. Each one is reserved while selected.
pub const LAYER_KEYS: [u32; 4] = [KEY_RIGHTALT, KEY_LEFTALT, KEY_CAPSLOCK, KEY_LEFTMETA];
pub const KEY_LEFTALT: u32 = 56;
pub const KEY_CAPSLOCK: u32 = 58;
pub const KEY_RIGHTALT: u32 = 100;
pub const KEY_LEFTMETA: u32 = 125;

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

/// Per input route state. The mapping is fixed when a key goes down, so a
/// settings change or releasing the layer key first cannot strand an F key
/// in the guest.
#[derive(Debug, Default)]
pub struct FunctionKeys {
    layer_down: Option<u32>,
    mapped_down: [bool; 12],
    physical_down: [bool; 12],
}

impl FunctionKeys {
    /// Translate one key transition. `layer` is the selected layer key, or 0
    /// when the setting is off. `None` means the guest gets nothing.
    /// Callers drop Android's auto-repeats before this.
    pub fn translate(&mut self, layer: u32, code: u32, pressed: bool) -> Option<u32> {
        if self.layer_down == Some(code) {
            if !pressed {
                self.layer_down = None;
            }
            return None;
        }
        if pressed && layer != 0 && code == layer && self.layer_down.is_none() {
            self.layer_down = Some(code);
            return None;
        }

        if NUMBER_ROW.contains(&code) {
            let index = (code - NUMBER_ROW.start()) as usize;
            let mapped = if pressed {
                self.mapped_down[index] = layer != 0 && self.layer_down == Some(layer);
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

    /// Forget every held key and return the F keys the guest still holds, so
    /// the caller can release them when input moves away.
    pub fn release(&mut self) -> Vec<u32> {
        self.layer_down = None;
        let mapped = std::mem::take(&mut self.mapped_down);
        let physical = std::mem::take(&mut self.physical_down);
        FUNCTION_SCANCODES
            .into_iter()
            .enumerate()
            .filter(|(index, _)| mapped[*index] || physical[*index])
            .map(|(_, code)| code)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_1: u32 = 2;
    const KEY_EQUAL: u32 = 13;
    const KEY_F1: u32 = 59;
    const KEY_F12: u32 = 88;
    const KEY_LEFTSHIFT: u32 = 42;

    fn press(keys: &mut FunctionKeys, layer: u32, code: u32) -> Option<u32> {
        keys.translate(layer, code, true)
    }

    fn lift(keys: &mut FunctionKeys, layer: u32, code: u32) -> Option<u32> {
        keys.translate(layer, code, false)
    }

    #[test]
    fn off_passes_everything_through() {
        let mut keys = FunctionKeys::default();
        assert_eq!(press(&mut keys, 0, KEY_RIGHTALT), Some(KEY_RIGHTALT));
        assert_eq!(press(&mut keys, 0, KEY_1), Some(KEY_1));
        assert_eq!(lift(&mut keys, 0, KEY_1), Some(KEY_1));
        assert_eq!(lift(&mut keys, 0, KEY_RIGHTALT), Some(KEY_RIGHTALT));
    }

    #[test]
    fn the_layer_key_turns_the_number_row_into_f_keys() {
        for layer in LAYER_KEYS {
            let mut keys = FunctionKeys::default();
            assert_eq!(press(&mut keys, layer, layer), None);
            assert_eq!(press(&mut keys, layer, KEY_1), Some(KEY_F1));
            assert_eq!(lift(&mut keys, layer, KEY_1), Some(KEY_F1));
            assert_eq!(press(&mut keys, layer, KEY_EQUAL), Some(KEY_F12));
            assert_eq!(lift(&mut keys, layer, KEY_EQUAL), Some(KEY_F12));
            assert_eq!(lift(&mut keys, layer, layer), None);
            assert_eq!(press(&mut keys, layer, KEY_1), Some(KEY_1));
        }
    }

    #[test]
    fn other_modifiers_still_reach_the_guest() {
        let mut keys = FunctionKeys::default();
        assert_eq!(
            press(&mut keys, KEY_CAPSLOCK, KEY_LEFTSHIFT),
            Some(KEY_LEFTSHIFT)
        );
        assert_eq!(press(&mut keys, KEY_CAPSLOCK, KEY_CAPSLOCK), None);
        assert_eq!(press(&mut keys, KEY_CAPSLOCK, 6), Some(63)); // Shift+F5
        assert_eq!(
            press(&mut keys, KEY_CAPSLOCK, KEY_LEFTALT),
            Some(KEY_LEFTALT)
        );
    }

    #[test]
    fn releasing_the_layer_key_first_still_releases_the_f_key() {
        let mut keys = FunctionKeys::default();
        press(&mut keys, KEY_RIGHTALT, KEY_RIGHTALT);
        assert_eq!(press(&mut keys, KEY_RIGHTALT, KEY_1), Some(KEY_F1));
        assert_eq!(lift(&mut keys, KEY_RIGHTALT, KEY_RIGHTALT), None);
        assert_eq!(lift(&mut keys, KEY_RIGHTALT, KEY_1), Some(KEY_F1));
    }

    #[test]
    fn a_settings_change_mid_chord_does_not_strand_keys() {
        let mut keys = FunctionKeys::default();
        press(&mut keys, KEY_RIGHTALT, KEY_RIGHTALT);
        assert_eq!(press(&mut keys, KEY_RIGHTALT, KEY_1), Some(KEY_F1));
        // Switched off while held: the F key and the swallowed Alt stay paired.
        assert_eq!(lift(&mut keys, 0, KEY_1), Some(KEY_F1));
        assert_eq!(lift(&mut keys, 0, KEY_RIGHTALT), None);
        // Switched on while Alt was held as a normal key: its release goes through.
        assert_eq!(press(&mut keys, 0, KEY_LEFTALT), Some(KEY_LEFTALT));
        assert_eq!(lift(&mut keys, KEY_LEFTALT, KEY_LEFTALT), Some(KEY_LEFTALT));
    }

    #[test]
    fn a_real_f_key_and_its_chord_share_one_press() {
        let mut keys = FunctionKeys::default();
        press(&mut keys, KEY_RIGHTALT, KEY_RIGHTALT);
        assert_eq!(press(&mut keys, KEY_RIGHTALT, KEY_1), Some(KEY_F1));
        assert_eq!(press(&mut keys, KEY_RIGHTALT, KEY_F1), None);
        assert_eq!(lift(&mut keys, KEY_RIGHTALT, KEY_1), None);
        assert_eq!(lift(&mut keys, KEY_RIGHTALT, KEY_F1), Some(KEY_F1));
    }

    #[test]
    fn release_names_the_held_f_keys() {
        let mut keys = FunctionKeys::default();
        press(&mut keys, KEY_RIGHTALT, KEY_RIGHTALT);
        press(&mut keys, KEY_RIGHTALT, KEY_EQUAL);
        assert_eq!(keys.release(), vec![KEY_F12]);
        assert_eq!(press(&mut keys, KEY_RIGHTALT, KEY_1), Some(KEY_1));
    }

    #[test]
    fn only_listed_layer_keys_are_accepted() {
        assert_eq!(layer_key(KEY_RIGHTALT), KEY_RIGHTALT);
        assert_eq!(layer_key(KEY_LEFTMETA), KEY_LEFTMETA);
        assert_eq!(layer_key(30), 0);
    }
}
