//! A key press as every part of a session understands it. Only the window knows
//! which toolkit and which keyboard it came from.
use serde::{Deserialize, Serialize};
pub use xkeysym::Keysym;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Modifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// The Super key.
    pub platform: bool,
    pub function: bool,
}

impl Modifiers {
    pub fn control() -> Self {
        Self {
            control: true,
            ..Self::default()
        }
    }

    pub fn shift() -> Self {
        Self {
            shift: true,
            ..Self::default()
        }
    }
}

/// `key` is the name of the key in lower case, `key_char` the text it types.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Keystroke {
    pub modifiers: Modifiers,
    pub key: String,
    pub key_char: Option<String>,
}

impl Keystroke {
    /// Reads names such as `ctrl-shift-a`, `alt-enter` or `ctrl--`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut modifiers = Modifiers::default();
        let mut rest = text;
        while let Some((name, tail)) = rest.split_once('-').filter(|(name, _)| !name.is_empty()) {
            match name.to_ascii_lowercase().as_str() {
                "ctrl" | "secondary" => modifiers.control = true,
                "alt" => modifiers.alt = true,
                "shift" => modifiers.shift = true,
                "fn" => modifiers.function = true,
                "cmd" | "super" | "win" => modifiers.platform = true,
                _ => return None,
            }
            rest = tail;
        }
        let mut key = rest.to_owned();
        if let [b'A'..=b'Z'] = key.as_bytes() {
            key.make_ascii_lowercase();
            modifiers.shift = true;
        }
        (!key.is_empty()).then_some(Self {
            modifiers,
            key,
            key_char: None,
        })
    }
}

/// What the name of a key leaves out about the key behind it. Programs can ask
/// to tell keypad keys apart, and for the unshifted symbol of a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysicalKey {
    /// The XKB keycode, which stays the same until the key is released.
    pub code: u32,
    /// Whether the key is on the keypad.
    pub keypad: bool,
    /// Whether shift is down, also for keys named after a symbol.
    pub shift: bool,
    /// The symbol without shift and caps lock, but with levels such as AltGr.
    pub unshifted: Option<char>,
    /// The letter or symbol in the same place on a US keyboard.
    pub base: Option<char>,
    /// Lock states before this event.
    pub caps_lock: bool,
    pub num_lock: bool,
    /// Press or release of a modifier.
    pub modifier: Option<(Keysym, bool)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_keys() {
        let key = |text| Keystroke::parse(text).map(|k| (k.modifiers, k.key));
        let (control, shift) = (Modifiers::control(), Modifiers::shift());
        assert_eq!(key("ctrl-c"), Some((control, "c".into())));
        assert_eq!(key("ctrl--"), Some((control, "-".into())));
        assert_eq!(key("-"), Some((Modifiers::default(), "-".into())));
        assert_eq!(key("G"), Some((shift, "g".into())));
        assert_eq!(key("shift-enter"), Some((shift, "enter".into())));
        for wrong in ["", "ctrl-", "hyper-a", "a-b"] {
            assert_eq!(key(wrong), None, "{wrong}");
        }
    }
}
