//! A modifier has an identity as well as its effect on the other keys.
//! Pressing the second Shift, for instance, changes no aggregate flag.
use super::{Modifiers, Phase, PhysicalKey, TermMode, csi, modifier_value};
use gpui_platform_linux::Keysym;

const CAPS: u16 = 64;
const NUM: u16 = 128;

pub(super) fn locks(key: PhysicalKey) -> u16 {
    (u16::from(key.caps_lock) * CAPS) | (u16::from(key.num_lock) * NUM)
}

#[derive(Clone, Copy)]
struct Held {
    code: u32,
    number: u16,
    bit: u16,
    unlocking: bool,
}

impl Held {
    fn new(key: PhysicalKey, symbol: Keysym) -> Option<Self> {
        let (number, bit) = match symbol {
            Keysym::Shift_L => (57441, 1),
            Keysym::Control_L => (57442, 4),
            Keysym::Alt_L => (57443, 2),
            Keysym::Super_L => (57444, 8),
            Keysym::Hyper_L => (57445, 16),
            Keysym::Meta_L => (57446, 32),
            Keysym::Shift_R => (57447, 1),
            Keysym::Control_R => (57448, 4),
            Keysym::Alt_R => (57449, 2),
            Keysym::Super_R => (57450, 8),
            Keysym::Hyper_R => (57451, 16),
            Keysym::Meta_R => (57452, 32),
            Keysym::ISO_Level3_Shift => (57453, 0),
            Keysym::ISO_Level5_Shift => (57454, 0),
            Keysym::Caps_Lock => (57358, CAPS),
            Keysym::Num_Lock => (57360, NUM),
            _ => return None,
        };
        Some(Self {
            code: key.code,
            number,
            bit,
            unlocking: locks(key) & bit != 0,
        })
    }
}

#[derive(Default)]
pub struct ModifierKeys(Vec<Held>);

impl ModifierKeys {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The platform reports the state before the key. Kitty wants the state
    /// including its effect. A lock turns on at key-down and off at key-up.
    pub fn event(&mut self, key: PhysicalKey, before: Modifiers, mode: TermMode) -> Vec<u8> {
        let Some((symbol, pressed)) = key.modifier else {
            return vec![];
        };
        let previous = self
            .0
            .iter()
            .position(|h| h.code == key.code)
            .map(|i| self.0.swap_remove(i));
        if !mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC) {
            return vec![];
        }
        let (event, phase) = if pressed {
            let Some(event) = Held::new(key, symbol) else {
                return vec![];
            };
            self.0.push(event);
            (event, Phase::Press)
        } else {
            // A release after focus moved is not a key in the new pane.
            let Some(event) = previous else { return vec![] };
            if !mode.contains(TermMode::REPORT_EVENT_TYPES) {
                return vec![];
            }
            (event, Phase::Release)
        };

        let mut bits = (modifier_value(before) - 1) | locks(key);
        let locked = matches!(event.bit, CAPS | NUM) && !event.unlocking;
        if locked || self.0.iter().any(|held| event.bit == held.bit) {
            bits |= event.bit;
        } else {
            bits &= !event.bit;
        }
        csi(&event.number.to_string(), 'u', bits + 1, phase, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: TermMode = TermMode::REPORT_ALL_KEYS_AS_ESC;
    const FULL: TermMode = TermMode::KITTY_KEYBOARD_PROTOCOL;

    fn key(symbol: Keysym, pressed: bool) -> PhysicalKey {
        PhysicalKey {
            code: symbol.raw(),
            modifier: Some((symbol, pressed)),
            ..Default::default()
        }
    }

    #[test]
    fn overlapping_sides_and_independent_releases() {
        let mut keys = ModifierKeys::default();
        let ctrl = Modifiers::control();
        let plain = Modifiers::default();
        let left = |down| key(Keysym::Control_L, down);
        let right = |down| key(Keysym::Control_R, down);
        assert_eq!(keys.event(left(true), plain, FULL), b"\x1b[57442;5u");
        assert_eq!(keys.event(right(true), ctrl, FULL), b"\x1b[57448;5u");
        assert_eq!(keys.event(left(false), ctrl, FULL), b"\x1b[57442;5:3u");
        assert_eq!(keys.event(right(false), ctrl, FULL), b"\x1b[57448;1:3u");
        assert_eq!(keys.event(right(false), plain, FULL), b"");
    }

    #[test]
    fn releases_require_the_same_recipient_and_both_flags() {
        let mut keys = ModifierKeys::default();
        let plain = Modifiers::default();
        let shift = Modifiers::shift();
        let right = |down| key(Keysym::Shift_R, down);
        assert_eq!(
            keys.event(right(true), plain, TermMode::REPORT_EVENT_TYPES),
            b""
        );
        assert_eq!(keys.event(right(true), plain, ALL), b"\x1b[57447;2u");
        assert_eq!(keys.event(right(false), shift, ALL), b"");
        assert_eq!(keys.event(right(true), plain, FULL), b"\x1b[57447;2u");
        keys.clear();
        assert_eq!(keys.event(right(false), shift, FULL), b"");
    }

    #[test]
    fn locks_include_the_current_change_and_altgr_has_its_own_key() {
        let mut keys = ModifierKeys::default();
        let mut send = |symbol, pressed, caps_lock| {
            keys.event(
                PhysicalKey {
                    caps_lock,
                    ..key(symbol, pressed)
                },
                Modifiers::default(),
                FULL,
            )
        };
        assert_eq!(send(Keysym::Caps_Lock, true, false), b"\x1b[57358;65u");
        assert_eq!(send(Keysym::Caps_Lock, false, true), b"\x1b[57358;65:3u");
        assert_eq!(
            send(Keysym::ISO_Level3_Shift, true, true),
            b"\x1b[57453;65u"
        );
        assert_eq!(
            send(Keysym::ISO_Level3_Shift, false, true),
            b"\x1b[57453;65:3u"
        );
        assert_eq!(send(Keysym::Caps_Lock, true, true), b"\x1b[57358;65u");
        assert_eq!(send(Keysym::Caps_Lock, false, true), b"\x1b[57358;1:3u");
    }
}
