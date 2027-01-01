//! Hands key events of the window to the backend, which has its own names for them.
pub use backend::keys::PhysicalKey;
use backend::keys::{Keystroke, Modifiers};

pub fn modifiers(m: gpui::Modifiers) -> Modifiers {
    Modifiers {
        control: m.control,
        alt: m.alt,
        shift: m.shift,
        platform: m.platform,
        function: m.function,
    }
}

pub fn stroke(k: &gpui::Keystroke) -> Keystroke {
    Keystroke {
        modifiers: modifiers(k.modifiers),
        key: k.key.clone(),
        key_char: k.key_char.clone(),
    }
}

/// The key whose event is being handled, unless an input method made it up.
pub fn current() -> Option<PhysicalKey> {
    #[cfg(target_os = "macos")]
    return None;
    #[cfg(target_os = "linux")]
    gpui_platform_linux::current_key().map(|key| PhysicalKey {
        code: key.code,
        keypad: key.keypad,
        shift: key.shift,
        unshifted: key.unshifted,
        base: key.base_symbol(),
        caps_lock: key.caps_lock,
        num_lock: key.num_lock,
        modifier: key.modifier,
    })
}
