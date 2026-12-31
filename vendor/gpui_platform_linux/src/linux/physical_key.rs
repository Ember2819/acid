use std::cell::Cell;

use xkbcommon::xkb::{self, Keycode, State};

/// What a GPUI keystroke leaves out about the key behind it. Terminal programs can ask to tell
/// keypad keys apart, and for the unshifted symbol of a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysicalKey {
    /// The XKB keycode, which stays the same until the key is released.
    pub code: u32,
    /// Whether the key is on the keypad.
    pub keypad: bool,
    /// Whether shift is down. GPUI drops it for keys named after a symbol.
    pub shift: bool,
    /// The symbol without shift and caps lock, but with levels such as AltGr.
    pub unshifted: Option<char>,
    /// Lock states before this event.
    pub caps_lock: bool,
    pub num_lock: bool,
    /// Physical modifier press or release during a ModifiersChanged event.
    /// A subsequent update of the aggregate flags has no physical key.
    pub modifier: Option<(xkb::Keysym, bool)>,
}

thread_local! {
    static CURRENT: Cell<Option<PhysicalKey>> = const { Cell::new(None) };
}

/// The key whose event is being handled. None outside of one, and for keys that an input method
/// or a test made up.
pub fn current_key() -> Option<PhysicalKey> {
    CURRENT.get()
}

impl PhysicalKey {
    pub(crate) fn new(state: &State, code: Keycode, pressed: bool) -> Self {
        let sym = state.key_get_one_sym(code);
        let shift = state.mod_name_is_active(xkb::MOD_NAME_SHIFT, xkb::STATE_MODS_EFFECTIVE);
        let keypad = sym.is_keypad_key();
        let caps_lock = state.mod_name_is_active(xkb::MOD_NAME_CAPS, xkb::STATE_MODS_EFFECTIVE);
        let num_lock = state.mod_name_is_active(xkb::MOD_NAME_NUM, xkb::STATE_MODS_EFFECTIVE);
        let unshifted = if !keypad && (shift || caps_lock) {
            Self::without_shift(state, code)
        } else {
            sym
        };
        Self {
            code: code.raw(),
            caps_lock,
            num_lock,
            modifier: sym.is_modifier_key().then_some((unshifted, pressed)),
            keypad,
            shift,
            // Unlike the key's text, its keysym is not affected by Ctrl.
            unshifted: char::from_u32(xkb::keysym_to_utf32(unshifted)).filter(|c| !c.is_control()),
        }
    }

    /// Letter or symbol at this position on the unmodified PC-101 layout.
    /// Keep it separate from the active layout, even for two Latin layouts.
    pub fn base_symbol(self) -> Option<char> {
        match self.code {
            10..=21 => Some(b"1234567890-="[(self.code - 10) as usize] as char),
            _ => super::platform::guess_ascii(Keycode::new(self.code), false),
        }
    }

    fn without_shift(state: &State, code: Keycode) -> xkb::Keysym {
        let keymap = state.get_keymap();
        let bit = |name| match keymap.mod_get_index(name) {
            xkb::MOD_INVALID => 0,
            i => 1 << i,
        };
        let keep = !(bit(xkb::MOD_NAME_SHIFT) | bit(xkb::MOD_NAME_CAPS));
        let mut plain = State::new(&keymap);
        plain.update_mask(
            state.serialize_mods(xkb::STATE_MODS_DEPRESSED) & keep,
            state.serialize_mods(xkb::STATE_MODS_LATCHED) & keep,
            state.serialize_mods(xkb::STATE_MODS_LOCKED) & keep,
            0,
            0,
            state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE),
        );
        plain.key_get_one_sym(code)
    }

    /// Handle this key's event, during which [`current_key`] returns it.
    pub(crate) fn deliver<R>(self, handle: impl FnOnce() -> R) -> R {
        struct Restore(Option<PhysicalKey>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.set(self.0);
            }
        }
        let _restore = Restore(CURRENT.replace(Some(self)));
        handle()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Press keys, named as in XKB, in order. Describe the last one.
    fn press(layout: &str, keys: &[&str]) -> PhysicalKey {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(
            &context,
            "evdev",
            "pc105",
            layout,
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .unwrap();
        let mut state = State::new(&keymap);
        let mut code = Keycode::new(0);
        for key in keys {
            code = keymap.key_by_name(key).unwrap();
            state.update_key(code, xkb::KeyDirection::Down);
        }
        PhysicalKey::new(&state, code, true)
    }

    #[test]
    fn unshifted_symbols() {
        for (layout, keys, unshifted, shift) in [
            ("us", &["LCTL", "LFSH", "AE02"][..], '2', true),
            ("us", &["LFSH", "AC01"], 'a', true),
            ("us", &["CAPS", "AC01"], 'a', false),
            ("de", &["LCTL", "LFSH", "BKSL"], '#', true),
            ("de", &["LCTL", "AD11"], 'ü', false),
            // The level that AltGr chooses is part of the symbol.
            ("de", &["LCTL", "RALT", "AE08"], '[', false),
            ("fr", &["LCTL", "LFSH", "AE02"], 'é', true),
            ("ru", &["LCTL", "LFSH", "AB03"], 'с', true),
            ("ru,us", &["LCTL", "AB03"], 'с', false),
        ] {
            let key = press(layout, keys);
            assert_eq!(
                (key.unshifted, key.shift),
                (Some(unshifted), shift),
                "{layout} {keys:?}"
            );
            assert!(!key.keypad);
        }
        assert_eq!(press("us", &["RTRN"]).unshifted, None);
    }

    #[test]
    fn base_symbol_keeps_the_physical_position() {
        let azerty = press("fr", &["AD01"]);
        assert_eq!(azerty.unshifted, Some('a'));
        assert_eq!(azerty.base_symbol(), Some('q'));
        assert_eq!(press("de", &["RALT", "AE08"]).base_symbol(), Some('8'));
        assert_eq!(press("ru,us", &["LCTL", "AB03"]).base_symbol(), Some('c'));
        assert_eq!(press("us", &["KP4"]).base_symbol(), None);
    }

    #[test]
    fn keypad() {
        for keys in [&["KP4"][..], &["NMLK", "KP4"], &["KPEN"], &["KPAD"]] {
            assert!(press("us", keys).keypad, "{keys:?}");
        }
        for keys in [&["LEFT"][..], &["RTRN"], &["AE04"]] {
            assert!(!press("us", keys).keypad, "{keys:?}");
        }
    }

    #[test]
    fn known_only_while_delivered() {
        let key = press("us", &["AC01"]);
        assert_eq!(current_key(), None);
        assert_eq!(key.deliver(current_key), Some(key));
        assert_eq!(current_key(), None);
        let _ = std::panic::catch_unwind(|| key.deliver(|| panic!("expected")));
        assert_eq!(current_key(), None);
    }
}
