//! Key names as people write them: `ctrl+c`, `enter`, `alt+left`, `?`.
use crate::input::{lower, upper};
use anyhow::{Result, bail, ensure};
use gpui::{Keystroke, Modifiers};

/// What shift types on a US layout, other than letters.
const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";

/// Reads modifiers from the front, so `ctrl++` and `ctrl+-` still name a key.
/// `ctrl-c`, as in keys.toml, works too.
pub fn parse(text: &str) -> Result<Keystroke> {
    let mut modifiers = Modifiers::default();
    let mut rest = text;
    while let Some(at) = rest.find(['+', '-']).filter(|&at| at > 0) {
        if rest.len() == at + 1 || !modifier(&rest[..at], &mut modifiers) {
            break;
        }
        rest = &rest[at + 1..];
    }
    ensure!(!rest.is_empty(), "{text:?} needs a key");
    let mut letters = rest.chars();
    if let (Some(c), None) = (letters.next(), letters.next()) {
        ensure!(!c.is_control(), "{text:?} is not a key");
        // Linux reports a shifted letter in lower case with shift, and a
        // symbol that needs shift as the symbol alone.
        modifiers.shift |= c.is_uppercase();
        if c == ' ' {
            return Ok(space(modifiers));
        }
        // A key is named by one character, even if its lower case takes two.
        let key = lower(c);
        let types = !(modifiers.control || modifiers.alt || modifiers.platform);
        let typed = if modifiers.shift { upper(c) } else { key };
        if SHIFTED.contains(c) {
            modifiers.shift = false;
        }
        return Ok(Keystroke {
            modifiers,
            key: key.into(),
            key_char: types.then(|| typed.into()),
        });
    }
    let name = rest.to_ascii_lowercase();
    let key = match name.as_str() {
        "space" => return Ok(space(modifiers)),
        "return" => "enter",
        "esc" => "escape",
        "del" => "delete",
        "ins" => "insert",
        "pgup" | "page-up" => "pageup",
        "pgdn" | "page-down" => "pagedown",
        "enter" | "escape" | "tab" | "backspace" | "delete" | "insert" | "home" | "end"
        | "pageup" | "pagedown" | "left" | "right" | "up" | "down" => &name,
        _ if name
            .strip_prefix('f')
            .is_some_and(|n| (1..=35u8).any(|i| i.to_string() == n)) =>
        {
            &name
        }
        _ => bail!("{text:?} is not a key. Write one key, like enter, ctrl+c or alt+left"),
    };
    Ok(Keystroke {
        modifiers,
        key: key.to_owned(),
        key_char: None,
    })
}

fn space(modifiers: Modifiers) -> Keystroke {
    let types = !(modifiers.control || modifiers.alt || modifiers.platform);
    Keystroke {
        modifiers,
        key: "space".into(),
        key_char: types.then(|| " ".into()),
    }
}

fn modifier(name: &str, modifiers: &mut Modifiers) -> bool {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => modifiers.control = true,
        "alt" | "option" | "meta" => modifiers.alt = true,
        "shift" => modifiers.shift = true,
        "super" | "cmd" | "win" => modifiers.platform = true,
        _ => return false,
    }
    true
}

pub fn modifiers(names: &[String]) -> Result<Modifiers> {
    let mut held = Modifiers::default();
    for name in names.iter().flat_map(|names| names.split(['+', ','])) {
        ensure!(
            modifier(name, &mut held),
            "{name:?} is not a modifier. Use ctrl, alt, shift or super"
        );
    }
    Ok(held)
}

/// Text that arrives as if an input method had committed it at once.
pub fn text(text: &str) -> Keystroke {
    Keystroke {
        modifiers: Modifiers::default(),
        key: "text".into(),
        key_char: Some(text.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_match_what_the_keyboard_reports() {
        let key = |text: &str| {
            let k = parse(text).unwrap();
            let m = k.modifiers;
            let held: String = [
                (m.control, 'c'),
                (m.alt, 'a'),
                (m.shift, 's'),
                (m.platform, 'p'),
            ]
            .into_iter()
            .filter_map(|(on, c)| on.then_some(c))
            .collect();
            (held, k.key, k.key_char.unwrap_or_default())
        };
        let is = |held: &str, name: &str, typed: &str| (held.into(), name.into(), typed.into());
        assert_eq!(key("a"), is("", "a", "a"));
        assert_eq!(key("A"), is("s", "a", "A"));
        assert_eq!(key("shift+a"), is("s", "a", "A"));
        assert_eq!(key("ctrl+c"), is("c", "c", ""));
        assert_eq!(key("ctrl-shift-t"), is("cs", "t", ""));
        assert_eq!(key("Ctrl+Shift+T"), is("cs", "t", ""));
        assert_eq!(key("?"), is("", "?", "?"));
        assert_eq!(key("ctrl++"), is("c", "+", ""));
        assert_eq!(key("ctrl+-"), is("c", "-", ""));
        assert_eq!(key("ctrl--"), is("c", "-", ""));
        assert_eq!(key("-"), is("", "-", "-"));
        assert_eq!(key("+"), is("", "+", "+"));
        assert_eq!(key("space"), is("", "space", " "));
        assert_eq!(key("ctrl+space"), is("c", "space", ""));
        assert_eq!(key("Return"), is("", "enter", ""));
        assert_eq!(key("alt+PgUp"), is("a", "pageup", ""));
        assert_eq!(key("f12"), is("", "f12", ""));
        // Shift stays with keys it does not turn into another character.
        assert_eq!(key("ctrl+shift+1"), is("cs", "1", ""));
        assert_eq!(key("shift+ "), is("s", "space", " "));
        assert_eq!(key("shift+?"), is("", "?", "?"));
        assert_eq!(key("ctrl+\u{130}"), is("cs", "\u{130}", ""));
        for bad in ["", "ctrl+", "hello", "f36", "enter+c", "ctrl+hello"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn modifier_lists_can_be_joined() {
        let held = modifiers(&["ctrl+shift".into(), "alt".into()]).unwrap();
        assert!(held.control && held.shift && held.alt && !held.platform);
        assert!(modifiers(&["hyper".into()]).is_err());
    }
}
