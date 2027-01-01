//! Convert logical key events into the byte sequences consumed by PTYs.
//!
//! The program selects legacy xterm keys, modifyOtherKeys or the progressive
//! enhancements described at <https://sw.kovidgoyal.net/kitty/keyboard-protocol/>.
//! Keyboard modes belong to the PTY and can change while a key is held.
use crate::keys::{Keystroke, Modifiers, PhysicalKey};
use alacritty_terminal::term::TermMode;

mod modifiers;
pub use modifiers::ModifierKeys;

/// Flags that change how a key is encoded. The remaining two only add detail to an escape code
/// which one of these already asked for.
const ENHANCED: TermMode = TermMode::DISAMBIGUATE_ESC_CODES
    .union(TermMode::REPORT_EVENT_TYPES)
    .union(TermMode::REPORT_ALL_KEYS_AS_ESC);

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Press = 1,
    Repeat = 2,
    Release = 3,
}

/// Encode a key press, autorepeat (`held`) or release (`released`, which wins over `held`).
///
/// The result is empty when the terminal application should not hear about the event, which is the
/// case for every release unless it asked for event types. `physical` is unknown for keys that did
/// not come from a keyboard.
pub fn key_event(
    k: &Keystroke,
    physical: Option<PhysicalKey>,
    mode: TermMode,
    held: bool,
    released: bool,
) -> Vec<u8> {
    if released && !mode.contains(TermMode::REPORT_EVENT_TYPES) {
        return vec![];
    }
    if !mode.intersects(ENHANCED) {
        return other_key(k, physical, mode).unwrap_or_else(|| legacy(k, mode));
    }

    let name = name(k);
    let all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let text = typed(k);
    let keypad = physical
        .filter(|p| p.keypad)
        .and_then(|_| keypad_code(name));
    if !all {
        // These stay usable at a shell prompt after an application dies without cleaning up.
        let basic = keypad.is_none() && matches!(name, "enter" | "tab" | "backspace");
        if released {
            if basic {
                return vec![];
            }
        } else if text.is_some()
            || (basic && modifier_value(k.modifiers) == 1)
            || (!mode.contains(TermMode::DISAMBIGUATE_ESC_CODES)
                && !held
                && !k.modifiers.platform
                && (basic || keypad.is_some() || name == "escape" || functional(name).is_none()))
        {
            return legacy(k, mode);
        }
    }

    let locks = physical.map_or(0, modifiers::locks);
    let phase = match (released, held) {
        (true, _) => Phase::Release,
        (_, true) if mode.contains(TermMode::REPORT_EVENT_TYPES) => Phase::Repeat,
        _ => Phase::Press,
    };
    if let Some((code, suffix)) = keypad.map(|code| (code, 'u')).or_else(|| functional(name)) {
        let text = text.filter(|_| phase != Phase::Release);
        return csi(
            &code.to_string(),
            suffix,
            modifier_value(k.modifiers) + locks,
            phase,
            associated(text, mode),
        );
    }
    let alternate = mode.contains(TermMode::REPORT_ALTERNATE_KEYS);
    let Some(key) = UnicodeKey::new(k, physical, alternate) else {
        return match text {
            Some(text) if !released => text_event(text, mode),
            _ => vec![],
        };
    };
    if !released && text.is_none() && is_plain(k.modifiers) {
        // Part of an unfinished compose sequence; only its result is input.
        return vec![];
    }
    let mut code = u32::from(key.code).to_string();
    if alternate {
        if let Some(shifted) = key.shifted {
            code += &format!(":{}", u32::from(shifted));
        }
        if let Some(base) = key.base {
            let empty = if key.shifted.is_none() { ":" } else { "" };
            code += &format!("{empty}:{}", u32::from(base));
        }
    }
    let modifiers = Modifiers {
        shift: key.shift,
        ..k.modifiers
    };
    let text = text.filter(|_| phase != Phase::Release);
    csi(
        &code,
        'u',
        modifier_value(modifiers) + locks,
        phase,
        associated(text, mode),
    )
}

/// Encode text that has no key of its own, such as an input method commit or a composed sequence.
pub fn text_event(text: &str, mode: TermMode) -> Vec<u8> {
    if mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC)
        && let Some(text) = associated(Some(text), mode)
    {
        return csi("0", 'u', 1, Phase::Press, Some(text));
    }
    // An application that did not ask for text codes has no other way to receive this.
    text.as_bytes().to_vec()
}

/// GPUI's key name, with the raw characters that input methods commit given their usual names.
fn name(k: &Keystroke) -> &str {
    match k.key.as_str() {
        "return" | "\r" | "\n" => "enter",
        "\t" => "tab",
        " " => "space",
        name => name,
    }
}

fn is_plain(m: Modifiers) -> bool {
    !(m.control || m.alt || m.platform)
}

/// The text this key types, if its modifiers let it type any.
fn typed(k: &Keystroke) -> Option<&str> {
    if !is_plain(k.modifiers) || matches!(name(k), "enter" | "tab" | "backspace" | "escape") {
        return None;
    }
    k.key_char
        .as_deref()
        .or_else(|| keypad_text(name(k)))
        .filter(|text| !text.is_empty())
}

/// Keypad keys that GPUI names differently from their main keyboard counterparts.
fn keypad_text(name: &str) -> Option<&'static str> {
    Some(match name {
        "decimal" => ".",
        "divide" => "/",
        "multiply" => "*",
        "subtract" => "-",
        "add" => "+",
        "equal" => "=",
        "separator" => ",",
        _ => return None,
    })
}

/// Kitty's number for a keypad key that otherwise looks like one elsewhere. The one in the middle,
/// `begin`, exists only on the keypad.
fn keypad_code(name: &str) -> Option<u32> {
    Some(match name {
        "enter" => 57414,
        "left" => 57417,
        "right" => 57418,
        "up" => 57419,
        "down" => 57420,
        "pageup" => 57421,
        "pagedown" => 57422,
        "home" => 57423,
        "end" => 57424,
        "insert" => 57425,
        "delete" => 57426,
        _ => 57399 + only_char(name)?.to_digit(10)?,
    })
}

/// The modifier parameter shared by xterm and kitty.
fn modifier_value(m: Modifiers) -> u16 {
    1 + u16::from(m.shift)
        + 2 * u16::from(m.alt)
        + 4 * u16::from(m.control)
        + 8 * u16::from(m.platform)
}

fn associated(text: Option<&str>, mode: TermMode) -> Option<&str> {
    text.filter(|text| {
        mode.contains(TermMode::REPORT_ASSOCIATED_TEXT)
            && !text.is_empty()
            && !text.contains(char::is_control)
    })
}

fn csi(code: &str, suffix: char, modifier: u16, phase: Phase, text: Option<&str>) -> Vec<u8> {
    let mut out = String::from("\x1b[");
    let parameters = modifier != 1 || phase != Phase::Press || text.is_some();
    if code != "1" || parameters {
        out += code;
    }
    if parameters {
        out += &format!(";{modifier}");
        if phase != Phase::Press {
            out += &format!(":{}", phase as u8);
        }
    }
    for (i, c) in text.unwrap_or_default().chars().enumerate() {
        out += &format!("{}{}", if i == 0 { ';' } else { ':' }, u32::from(c));
    }
    out.push(suffix);
    out.into_bytes()
}

/// Number and final byte of keys that do not have a Unicode code point in the kitty protocol.
fn functional(name: &str) -> Option<(u32, char)> {
    if let Some(n @ 13..=35) = function_number(name) {
        return Some((57363 + n, 'u'));
    }
    Some(match name {
        "escape" => (27, 'u'),
        "enter" => (13, 'u'),
        "tab" => (9, 'u'),
        "backspace" => (127, 'u'),
        "insert" => (2, '~'),
        "delete" => (3, '~'),
        "pageup" => (5, '~'),
        "pagedown" => (6, '~'),
        "up" => (1, 'A'),
        "down" => (1, 'B'),
        "right" => (1, 'C'),
        "left" => (1, 'D'),
        "begin" => (1, 'E'),
        "end" => (1, 'F'),
        "home" => (1, 'H'),
        "f1" => (1, 'P'),
        "f2" => (1, 'Q'),
        // CSI R would be mistaken for a cursor position report.
        "f3" => (13, '~'),
        "f4" => (1, 'S'),
        "f5" => (15, '~'),
        "f6" => (17, '~'),
        "f7" => (18, '~'),
        "f8" => (19, '~'),
        "f9" => (20, '~'),
        "f10" => (21, '~'),
        "f11" => (23, '~'),
        "f12" => (24, '~'),
        "scroll_lock" => (57359, 'u'),
        "print" => (57361, 'u'),
        "pause" => (57362, 'u'),
        "menu" => (57363, 'u'),
        "decimal" => (57409, 'u'),
        "divide" => (57410, 'u'),
        "multiply" => (57411, 'u'),
        "subtract" => (57412, 'u'),
        "add" => (57413, 'u'),
        "equal" => (57415, 'u'),
        "separator" => (57416, 'u'),
        "xf86audioplay" => (57428, 'u'),
        "xf86audiopause" => (57429, 'u'),
        "xf86audiostop" => (57432, 'u'),
        "xf86audioforward" => (57433, 'u'),
        "xf86audiorewind" => (57434, 'u'),
        "xf86audionext" => (57435, 'u'),
        "xf86audioprev" => (57436, 'u'),
        "xf86audiorecord" => (57437, 'u'),
        "xf86audiolowervolume" => (57438, 'u'),
        "xf86audioraisevolume" => (57439, 'u'),
        "xf86audiomute" => (57440, 'u'),
        _ => return None,
    })
}

fn function_number(name: &str) -> Option<u32> {
    name.strip_prefix('f')?.parse().ok()
}

fn only_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    chars.next().filter(|_| chars.next().is_none())
}

pub fn lower(c: char) -> char {
    only_char(&c.to_lowercase().to_string()).unwrap_or(c)
}

pub fn upper(c: char) -> char {
    only_char(&c.to_uppercase().to_string()).unwrap_or(c)
}

/// The character GPUI names a key after.
fn key_character(name: &str) -> Option<char> {
    if name == "space" {
        Some(' ')
    } else {
        only_char(name)
    }
}

struct UnicodeKey {
    code: char,
    shifted: Option<char>,
    /// The key at the same place on a PC-101 keyboard, known only for non-ASCII layouts.
    base: Option<char>,
    shift: bool,
}

impl UnicodeKey {
    fn new(k: &Keystroke, physical: Option<PhysicalKey>, alternate: bool) -> Option<Self> {
        let key = key_character(name(k));
        let typed = k
            .key_char
            .as_deref()
            .and_then(only_char)
            .filter(|c| !c.is_control());
        let mut shift = k.modifiers.shift;
        let (symbol, mut base) = match (key, typed) {
            (Some(key), Some(typed)) if key.is_ascii() && !typed.is_ascii() => {
                // GPUI replaced a letter such as `с` or `ä` by the PC-101 key in its place. It
                // drops shift for punctuation, but the replacement still tells.
                let (base, shifted) = pc101(key);
                shift |= shifted;
                (typed, Some(base))
            }
            (Some(key), _) => (key, None),
            // Composed characters are named after their keysym, for example `eacute`.
            (None, typed) => (typed?, None),
        };
        let mut code = lower(symbol);
        let mut shifted = upper(code);
        // Without alternate codes preserve XKB's Latin shortcut fallback
        // (Ctrl+C on ru,us). With them the client can match either layout.
        // Composed text has no individual key or base layout position.
        if let (Some(key), Some(physical)) = (key, physical)
            && let Some(plain) = physical.unshifted
        {
            let shortcut = !plain.is_ascii() && symbol.is_ascii() && key.is_alphabetic();
            if alternate || !shortcut {
                shift = physical.shift;
                code = lower(plain);
                shifted = if shortcut || lower(symbol) == code {
                    upper(code)
                } else {
                    symbol
                };
            }
            if alternate {
                base = physical.base.or(base).filter(|&c| c != code);
            }
        }
        let shifted = Some(shifted).filter(|c| shift && *c != code);
        Some(Self {
            code,
            shifted,
            base,
            shift,
        })
    }
}

/// Undo GPUI's substitution for keys without an ASCII character, returning the unshifted key and
/// whether the substitute was a shifted one.
fn pc101(key: char) -> (char, bool) {
    let base = match key {
        '{' => '[',
        '}' => ']',
        ':' => ';',
        '"' => '\'',
        '~' => '`',
        '|' => '\\',
        '?' => '/',
        // GPUI has these two the wrong way around.
        '>' => ',',
        '<' => '.',
        _ => return (lower(key), false),
    };
    (base, true)
}

/// What ctrl turns a character into, following xterm.
fn control_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' | 'A'..='Z' => c as u8 & 31,
        ' ' | '@' | '`' | '2' => 0,
        '[' | '{' | '3' => 27,
        '\\' | '|' | '4' => 28,
        ']' | '}' | '5' => 29,
        '^' | '~' | '6' => 30,
        '_' | '/' | '7' => 31,
        '?' | '8' => 127,
        _ => return None,
    })
}

/// Whether GPUI named a letter such as `ü` or `å` after the PC-101 punctuation in its place. Ctrl
/// must not turn it into that key's control character, which for `[` is escape. Shortcuts such as
/// ctrl-c do work on layouts without Latin letters.
fn stands_in(k: &Keystroke) -> bool {
    let typed = k.key_char.as_deref().and_then(only_char);
    key_character(name(k)).is_some_and(|c| c.is_ascii_punctuation())
        && typed.is_some_and(|c| !c.is_ascii())
}

fn legacy(k: &Keystroke, mode: TermMode) -> Vec<u8> {
    let m = k.modifiers;
    if m.platform {
        return vec![];
    }
    let name = name(k);
    let letter = |suffix, application| {
        if application && modifier_value(m) == 1 {
            format!("\x1bO{suffix}").into_bytes()
        } else {
            csi("1", suffix, modifier_value(m), Phase::Press, None)
        }
    };
    let tilde = |code: &str| csi(code, '~', modifier_value(m), Phase::Press, None);
    let cursor = mode.contains(TermMode::APP_CURSOR);
    match name {
        "up" => return letter('A', cursor),
        "down" => return letter('B', cursor),
        "right" => return letter('C', cursor),
        "left" => return letter('D', cursor),
        "begin" => return letter('E', cursor),
        "end" => return letter('F', cursor),
        "home" => return letter('H', cursor),
        "insert" => return tilde("2"),
        "delete" => return tilde("3"),
        "pageup" => return tilde("5"),
        "pagedown" => return tilde("6"),
        "f1" => return letter('P', true),
        "f2" => return letter('Q', true),
        "f3" => return letter('R', true),
        "f4" => return letter('S', true),
        "f5" => return tilde("15"),
        "f6" => return tilde("17"),
        "f7" => return tilde("18"),
        "f8" => return tilde("19"),
        "f9" => return tilde("20"),
        "f10" => return tilde("21"),
        "f11" => return tilde("23"),
        "f12" => return tilde("24"),
        "f13" => return tilde("25"),
        "f14" => return tilde("26"),
        "f15" => return tilde("28"),
        "f16" | "menu" => return tilde("29"),
        "f17" => return tilde("31"),
        "f18" => return tilde("32"),
        "f19" => return tilde("33"),
        "f20" => return tilde("34"),
        _ => {}
    }

    let mut bytes = if m.alt { vec![0x1b] } else { vec![] };
    let character = key_character(name).or_else(|| keypad_text(name).and_then(only_char));
    match name {
        "enter" if mode.contains(TermMode::LINE_FEED_NEW_LINE) => bytes.extend(b"\r\n"),
        "enter" => bytes.push(b'\r'),
        "tab" if m.shift => bytes.extend(b"\x1b[Z"),
        "tab" => bytes.push(b'\t'),
        "escape" => bytes.push(0x1b),
        "backspace" => bytes.push(if m.control { 0x08 } else { 0x7f }),
        _ => {
            if m.control
                && !stands_in(k)
                && let Some(byte) = character.and_then(control_byte)
            {
                bytes.push(byte);
            } else if let Some(text) = k.key_char.as_deref().filter(|text| !text.is_empty()) {
                bytes.extend(text.as_bytes());
            } else if let Some(text) = typed(k) {
                bytes.extend(text.as_bytes());
            } else if !is_plain(m)
                && let Some(c) = character
            {
                let c = if m.shift { upper(c) } else { c };
                bytes.extend(c.to_string().into_bytes());
            } else {
                // An unfinished compose sequence, or a key without an encoding.
                return vec![];
            }
        }
    }
    bytes
}

/// xterm's modifyOtherKeys levels 1 and 2. Special keys such as arrows
/// retain their existing encodings. Preserve familiar control bytes at
/// level 1, then distinguish Ctrl+I from Tab and Ctrl+[ from Escape at 2.
fn other_key(k: &Keystroke, physical: Option<PhysicalKey>, mode: TermMode) -> Option<Vec<u8>> {
    let all = mode.contains(TermMode::MODIFY_OTHER_KEYS_2);
    if !all && !mode.contains(TermMode::MODIFY_OTHER_KEYS_1) {
        return None;
    }
    let mut m = k.modifiers;
    // Restore shift for symbols such as Ctrl+Shift+1.
    m.shift |= physical.is_some_and(|p| p.shift);
    if m.platform || !(m.shift || m.control || m.alt) {
        return None;
    }
    let code = match name(k) {
        "enter" => '\r',
        "tab" if all || m.alt || m.control => '\t',
        "escape" if all || m.alt => '\x1b',
        "backspace" if all && (m.alt || m.shift) => {
            if m.control {
                '\x08'
            } else {
                '\x7f'
            }
        }
        name => {
            if functional(name).is_some() {
                return None;
            }
            let key = key_character(name);
            let control = m.control && !stands_in(k) && key.and_then(control_byte).is_some();
            if !all && !m.alt && (!m.control || control) {
                return None;
            }
            let typed = k
                .key_char
                .as_deref()
                .and_then(only_char)
                .filter(|c| !c.is_control());
            if is_plain(m) {
                // Shifted punctuation already names its symbol. A dead key
                // or a composed string must stay with the text input path.
                let c = typed?;
                if key.is_none() || !(c.is_alphabetic() || c == ' ') {
                    return None;
                }
                c
            } else {
                typed
                    .filter(|_| !control)
                    .or_else(|| key.map(|c| if m.shift { upper(c) } else { c }))?
            }
        }
    };
    Some(format!("\x1b[27;{};{}~", modifier_value(m), u32::from(code)).into_bytes())
}

/// Remove control characters which could act as keys rather than text: ending bracketed paste
/// early, interrupting a job, or leaving an editor's insert mode.
pub fn clean_paste(mut text: String) -> String {
    if text.contains('\r') {
        text = text.replace("\r\n", "\n");
    }
    text.retain(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r'));
    text
}

/// Encode a cleaned paste for the mode the program is in when it receives it.
pub fn encode_paste(mut text: String, mode: TermMode) -> Vec<u8> {
    if mode.contains(TermMode::BRACKETED_PASTE) {
        text.reserve_exact(12);
        text.insert_str(0, "\x1b[200~");
        text.push_str("\x1b[201~");
        text.into_bytes()
    } else {
        let mut bytes = text.into_bytes();
        for byte in &mut bytes {
            if *byte == b'\n' {
                *byte = b'\r';
            }
        }
        bytes
    }
}

/// Encode a mouse event at a zero-based cell.
///
/// `code` is xterm's button code: 0-2 for left, middle and right, 64-67 for wheel up, down, left
/// and right, 128 and up for extra buttons, plus 32 for motion (35 when no button is down). The
/// result is empty if the application's tracking mode excludes the event, or its encoding cannot
/// express the position.
pub fn mouse_bytes(
    mode: TermMode,
    code: u8,
    col: usize,
    row: usize,
    release: bool,
    m: Modifiers,
) -> Vec<u8> {
    let motion = code & 32 != 0;
    let wheel = (64..128).contains(&code);
    let tracked = match code {
        3 => false,
        35 => mode.contains(TermMode::MOUSE_MOTION),
        _ if motion => mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION),
        _ => mode.intersects(TermMode::MOUSE_MODE),
    };
    if !tracked || (release && (motion || wheel)) {
        return vec![];
    }
    let modifiers = 4 * u32::from(m.shift) + 8 * u32::from(m.alt) + 16 * u32::from(m.control);
    if mode.contains(TermMode::SGR_MOUSE) {
        let suffix = if release { 'm' } else { 'M' };
        let button = u32::from(code) + modifiers;
        return format!("\x1b[<{button};{};{}{suffix}", col + 1, row + 1).into_bytes();
    }
    let utf8 = mode.contains(TermMode::UTF8_MOUSE);
    let limit = if utf8 { 2014 } else { 222 };
    // Ignore new presses and motion beyond the encoding's range, but always
    // finish an accepted press. Otherwise a wide terminal can leave a drag stuck.
    if !release && col.max(row) > limit {
        return vec![];
    }
    let (col, row) = (col.min(limit), row.min(limit));
    // Only SGR can say which button was released.
    let button = if release { 3 } else { u32::from(code) };
    let mut bytes = b"\x1b[M".to_vec();
    for value in [32 + button + modifiers, col as u32 + 33, row as u32 + 33] {
        if utf8 {
            let c = char::from_u32(value).expect("mouse values are below the surrogate range");
            bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            bytes.push(value as u8);
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: TermMode = TermMode::NONE;
    const DISAMBIGUATE: TermMode = TermMode::DISAMBIGUATE_ESC_CODES;
    const EVENTS: TermMode = DISAMBIGUATE.union(TermMode::REPORT_EVENT_TYPES);
    const ALL: TermMode = DISAMBIGUATE.union(TermMode::REPORT_ALL_KEYS_AS_ESC);
    const TEXT: TermMode = ALL.union(TermMode::REPORT_ASSOCIATED_TEXT);
    const FULL: TermMode = TermMode::KITTY_KEYBOARD_PROTOCOL;

    /// Build the keystroke GPUI's Linux backend would, for example `stroke("ctrl-a", "a")`. An
    /// empty `typed` stands for no `key_char`.
    fn stroke(spec: &str, typed: &str) -> Keystroke {
        let mut modifiers = Modifiers::default();
        let mut key = spec;
        loop {
            let (flag, rest) = if let Some(rest) = key.strip_prefix("ctrl-") {
                (&mut modifiers.control, rest)
            } else if let Some(rest) = key.strip_prefix("alt-") {
                (&mut modifiers.alt, rest)
            } else if let Some(rest) = key.strip_prefix("shift-") {
                (&mut modifiers.shift, rest)
            } else if let Some(rest) = key.strip_prefix("super-") {
                (&mut modifiers.platform, rest)
            } else {
                break;
            };
            *flag = true;
            key = rest;
        }
        Keystroke {
            modifiers,
            key: key.into(),
            key_char: (!typed.is_empty()).then(|| typed.into()),
        }
    }

    #[track_caller]
    fn check(mode: TermMode, cases: &[(&str, &str, &str)]) {
        for (spec, typed, expected) in cases {
            let bytes = key_event(&stroke(spec, typed), None, mode, false, false);
            let actual = String::from_utf8(bytes).unwrap();
            assert_eq!(actual, *expected, "{spec} typing {typed:?} in {mode:?}");
        }
    }

    #[track_caller]
    fn check_event(mode: TermMode, spec: &str, typed: &str, repeat: &str, release: &str) {
        let k = stroke(spec, typed);
        let text = |held, up| String::from_utf8(key_event(&k, None, mode, held, up)).unwrap();
        assert_eq!(text(true, false), repeat, "repeat of {spec} in {mode:?}");
        assert_eq!(text(false, true), release, "release of {spec} in {mode:?}");
        assert_eq!(text(true, true), release, "release wins for {spec}");
    }

    /// A key as the platform describes it, for example `physical("shift", '1')`.
    fn physical(flags: &str, unshifted: char) -> Option<PhysicalKey> {
        Some(PhysicalKey {
            code: 0,
            keypad: flags.contains("keypad"),
            shift: flags.contains("shift"),
            unshifted: Some(unshifted).filter(|c| *c != '\0'),
            ..PhysicalKey::default()
        })
    }

    #[track_caller]
    fn check_physical(mode: TermMode, cases: &[(&str, &str, Option<PhysicalKey>, &str)]) {
        for (spec, typed, key, expected) in cases {
            let bytes = key_event(&stroke(spec, typed), *key, mode, false, false);
            let actual = String::from_utf8(bytes).unwrap();
            assert_eq!(actual, *expected, "{spec} typing {typed:?} in {mode:?}");
        }
    }

    #[test]
    fn symbols_are_named_without_shift() {
        let two = physical("shift", '2');
        check_physical(
            NONE,
            &[("ctrl-@", "", two, "\0"), ("alt-@", "@", two, "\x1b@")],
        );
        check_physical(
            DISAMBIGUATE,
            &[
                ("@", "@", two, "@"),
                ("ctrl-@", "", two, "\x1b[50;6u"),
                ("ctrl-_", "", physical("shift", '-'), "\x1b[45;6u"),
                ("alt-?", "?", physical("shift", '/'), "\x1b[47;4u"),
                ("ctrl-shift-a", "", physical("shift", 'a'), "\x1b[97;6u"),
                // French digits need shift. AltGr is no modifier for programs.
                ("ctrl-2", "", physical("shift", 'é'), "\x1b[233;6u"),
                ("ctrl-[", "", physical("", '['), "\x1b[91;5u"),
                // Ctrl-c on a Cyrillic layout, with and without a Latin one beside it.
                ("ctrl-c", "с", physical("", 'с'), "\x1b[1089;5u"),
                ("ctrl-c", "", physical("", 'с'), "\x1b[99;5u"),
            ],
        );
        check_physical(
            DISAMBIGUATE | TermMode::REPORT_ALTERNATE_KEYS,
            &[
                ("ctrl-@", "", two, "\x1b[50:64;6u"),
                ("ctrl-shift-a", "", physical("shift", 'a'), "\x1b[97:65;6u"),
                (
                    "ctrl-shift-c",
                    "С",
                    physical("shift", 'с'),
                    "\x1b[1089:1057:99;6u",
                ),
                ("ctrl-\"", "Ä", physical("shift", 'ä'), "\x1b[228:196:39;6u"),
            ],
        );
        check_physical(ALL, &[("!", "!", physical("shift", '1'), "\x1b[49;2u")]);
        check_physical(
            FULL,
            &[
                ("!", "!", physical("shift", '1'), "\x1b[49:33;2;33u"),
                // Caps lock is not shift, and a composed character keeps its own number.
                ("a", "A", physical("", 'a'), "\x1b[97;1;65u"),
                ("eacute", "é", physical("", 'e'), "\x1b[233;1;233u"),
            ],
        );
        // Shift went up before the key.
        let k = stroke("!", "!");
        let bytes = key_event(&k, physical("", '1'), EVENTS, false, true);
        assert_eq!(bytes, b"\x1b[49;1:3u");
    }

    #[test]
    fn alternate_keys_include_the_current_and_base_layouts() {
        let at = |base, symbol, shift| {
            Some(PhysicalKey {
                base: Some(base),
                unshifted: Some(symbol),
                shift,
                ..Default::default()
            })
        };
        check_physical(
            DISAMBIGUATE | TermMode::REPORT_ALTERNATE_KEYS,
            &[
                ("ctrl-c", "", at('c', 'с', false), "\x1b[1089::99;5u"),
                (
                    "ctrl-shift-c",
                    "",
                    at('c', 'с', true),
                    "\x1b[1089:1057:99;6u",
                ),
                ("ctrl-2", "", at('2', 'é', true), "\x1b[233:50:50;6u"),
                ("ctrl-a", "", at('q', 'a', false), "\x1b[97::113;5u"),
                ("ctrl-a", "", at('a', 'a', false), "\x1b[97;5u"),
            ],
        );
        check_physical(
            FULL,
            &[("[", "[", at('8', '[', false), "\x1b[91::56;1;91u")],
        );
    }

    #[test]
    fn keypad_keys_are_told_apart() {
        let key = physical("keypad", '\0');
        let four = physical("keypad", '4');
        let legacy = [
            ("enter", "", key, "\r"),
            ("left", "", key, "\x1b[D"),
            ("4", "4", four, "4"),
            ("delete", "", key, "\x1b[3~"),
        ];
        check_physical(NONE, &legacy);
        check_physical(TermMode::REPORT_EVENT_TYPES, &legacy);
        check_physical(
            DISAMBIGUATE,
            &[
                ("enter", "", key, "\x1b[57414u"),
                ("ctrl-enter", "", key, "\x1b[57414;5u"),
                ("left", "", key, "\x1b[57417u"),
                ("home", "", key, "\x1b[57423u"),
                ("delete", "", key, "\x1b[57426u"),
                ("begin", "", key, "\x1b[E"),
                // Typing stays text.
                ("4", "4", four, "4"),
                ("add", "+", physical("keypad", '+'), "+"),
                ("ctrl-4", "", four, "\x1b[57403;5u"),
            ],
        );
        check_physical(
            FULL,
            &[
                ("4", "4", four, "\x1b[57403;1;52u"),
                ("add", "+", physical("keypad", '+'), "\x1b[57413;1;43u"),
                ("enter", "", key, "\x1b[57414u"),
            ],
        );
        // Only the main enter key lacks releases.
        let release = |key| key_event(&stroke("enter", ""), key, EVENTS, false, true);
        assert_eq!(release(key), b"\x1b[57414;1:3u");
        assert_eq!(release(None), b"");
    }

    #[test]
    fn legacy_control_ignores_stand_ins() {
        check(
            NONE,
            &[
                ("ctrl-[", "ü", "ü"),
                ("ctrl-{", "Å", "Å"),
                ("ctrl-alt-[", "ü", "\x1bü"),
                ("ctrl-[", "", "\x1b"),
                ("ctrl-c", "с", "\x03"),
            ],
        );
    }

    #[test]
    fn legacy_text() {
        check(
            NONE,
            &[
                ("a", "a", "a"),
                ("shift-a", "A", "A"),
                ("!", "!", "!"),
                ("space", " ", " "),
                ("shift-space", " ", " "),
                (" ", " ", " "),
                ("c", "с", "с"),
                ("'", "ä", "ä"),
                ("eacute", "é", "é"),
                ("e", "👩‍🚀", "👩‍🚀"),
                ("alt-a", "a", "\x1ba"),
                ("alt-shift-a", "A", "\x1bA"),
                ("alt-c", "с", "\x1bс"),
                ("alt-[", "[", "\x1b["),
                ("alt-a", "", "\x1ba"),
                ("alt-shift-a", "", "\x1bA"),
                ("add", "+", "+"),
                ("decimal", ",", ","),
                ("decimal", "", "."),
            ],
        );
    }

    #[test]
    fn legacy_control() {
        check(
            NONE,
            &[
                ("ctrl-c", "", "\x03"),
                ("ctrl-c", "с", "\x03"),
                ("ctrl-shift-c", "", "\x03"),
                ("ctrl-alt-c", "", "\x1b\x03"),
                ("ctrl-space", "", "\0"),
                ("ctrl-@", "", "\0"),
                ("ctrl-2", "", "\0"),
                ("ctrl-[", "", "\x1b"),
                ("ctrl-3", "", "\x1b"),
                ("ctrl-\\", "", "\x1c"),
                ("ctrl-]", "", "\x1d"),
                ("ctrl-^", "", "\x1e"),
                ("ctrl-_", "", "\x1f"),
                ("ctrl-/", "", "\x1f"),
                ("ctrl-?", "?", "\x7f"),
                ("ctrl-8", "", "\x7f"),
                // Ctrl has no effect on the rest.
                ("ctrl-1", "1", "1"),
                ("ctrl--", "-", "-"),
                ("ctrl-;", ";", ";"),
                ("ctrl-alt-;", ";", "\x1b;"),
                ("ctrl-'", "ä", "ä"),
            ],
        );
    }

    #[test]
    fn legacy_basic_keys() {
        check(
            NONE,
            &[
                ("enter", "", "\r"),
                ("shift-enter", "", "\r"),
                ("ctrl-enter", "", "\r"),
                ("alt-enter", "", "\x1b\r"),
                ("tab", "", "\t"),
                ("shift-tab", "", "\x1b[Z"),
                ("alt-shift-tab", "", "\x1b\x1b[Z"),
                ("escape", "", "\x1b"),
                ("alt-escape", "", "\x1b\x1b"),
                ("backspace", "", "\x7f"),
                ("ctrl-backspace", "", "\x08"),
                ("alt-backspace", "", "\x1b\x7f"),
                ("ctrl-alt-backspace", "", "\x1b\x08"),
            ],
        );
        check(TermMode::LINE_FEED_NEW_LINE, &[("enter", "", "\r\n")]);
    }

    #[test]
    fn legacy_functional_keys() {
        check(
            NONE,
            &[
                ("up", "", "\x1b[A"),
                ("ctrl-shift-up", "", "\x1b[1;6A"),
                ("begin", "", "\x1b[E"),
                ("home", "", "\x1b[H"),
                ("end", "", "\x1b[F"),
                ("insert", "", "\x1b[2~"),
                ("delete", "", "\x1b[3~"),
                ("alt-pageup", "", "\x1b[5;3~"),
                ("pagedown", "", "\x1b[6~"),
                ("f1", "", "\x1bOP"),
                ("shift-f1", "", "\x1b[1;2P"),
                ("f3", "", "\x1bOR"),
                ("ctrl-f3", "", "\x1b[1;5R"),
                ("f5", "", "\x1b[15~"),
                ("ctrl-f12", "", "\x1b[24;5~"),
                ("f13", "", "\x1b[25~"),
                ("f20", "", "\x1b[34~"),
                ("menu", "", "\x1b[29~"),
            ],
        );
        check(
            TermMode::APP_CURSOR,
            &[
                ("right", "", "\x1bOC"),
                ("home", "", "\x1bOH"),
                ("ctrl-right", "", "\x1b[1;5C"),
                ("delete", "", "\x1b[3~"),
            ],
        );
    }

    #[test]
    fn keys_without_input_stay_silent() {
        for mode in [NONE, DISAMBIGUATE, FULL] {
            check(
                mode,
                &[
                    ("dead_acute", "", ""),
                    ("e", "", ""),
                    ("shift-e", "", ""),
                    ("back", "", ""),
                    ("shift_l", "", ""),
                    ("", "", ""),
                ],
            );
        }
        check(
            NONE,
            &[
                ("super-a", "a", ""),
                ("super-up", "", ""),
                ("xf86audioplay", "", ""),
                ("f21", "", ""),
            ],
        );
        check_event(NONE, "up", "", "\x1b[A", "");
        check_event(NONE, "a", "a", "a", "");
        check_event(DISAMBIGUATE, "up", "", "\x1b[A", "");
        check_event(ALL, "a", "a", "\x1b[97u", "");
    }

    #[test]
    fn disambiguated_keys() {
        check(
            DISAMBIGUATE,
            &[
                // Typing is unaffected, so a shell remains usable.
                ("a", "a", "a"),
                ("shift-a", "A", "A"),
                ("space", " ", " "),
                ("c", "с", "с"),
                ("add", "+", "+"),
                ("enter", "", "\r"),
                ("tab", "", "\t"),
                ("backspace", "", "\x7f"),
                ("escape", "", "\x1b[27u"),
                ("shift-enter", "", "\x1b[13;2u"),
                ("ctrl-enter", "", "\x1b[13;5u"),
                ("shift-tab", "", "\x1b[9;2u"),
                ("ctrl-backspace", "", "\x1b[127;5u"),
                ("ctrl-c", "", "\x1b[99;5u"),
                ("ctrl-i", "", "\x1b[105;5u"),
                ("ctrl-shift-c", "", "\x1b[99;6u"),
                ("alt-[", "[", "\x1b[91;3u"),
                ("alt-shift-a", "A", "\x1b[97;4u"),
                ("ctrl-alt-a", "", "\x1b[97;7u"),
                ("ctrl-space", "", "\x1b[32;5u"),
                ("super-a", "a", "\x1b[97;9u"),
                ("ctrl-c", "с", "\x1b[1089;5u"),
                ("ctrl-add", "+", "\x1b[57413;5u"),
            ],
        );
    }

    const OTHER: TermMode = TermMode::MODIFY_OTHER_KEYS_1;
    const OTHER_ALL: TermMode = TermMode::MODIFY_OTHER_KEYS_2;

    #[test]
    fn modify_other_keys() {
        check(
            OTHER,
            &[
                ("shift-enter", "", "\x1b[27;2;13~"),
                ("ctrl-enter", "", "\x1b[27;5;13~"),
                ("alt-a", "a", "\x1b[27;3;97~"),
                ("alt-enter", "", "\x1b[27;3;13~"),
                ("alt-tab", "", "\x1b[27;3;9~"),
                ("ctrl-alt-a", "", "\x1b[27;7;97~"),
                ("alt-shift-enter", "", "\x1b[27;4;13~"),
                ("ctrl-tab", "", "\x1b[27;5;9~"),
                ("alt-shift-tab", "", "\x1b[27;4;9~"),
                ("ctrl-1", "1", "\x1b[27;5;49~"),
                ("ctrl-;", ";", "\x1b[27;5;59~"),
                ("ctrl-alt-;", ";", "\x1b[27;7;59~"),
                ("ctrl-'", "ä", "\x1b[27;5;228~"),
            ],
        );
        check(
            OTHER_ALL,
            &[
                ("shift-enter", "", "\x1b[27;2;13~"),
                ("ctrl-enter", "", "\x1b[27;5;13~"),
                ("alt-enter", "", "\x1b[27;3;13~"),
                ("alt-tab", "", "\x1b[27;3;9~"),
                ("alt-escape", "", "\x1b[27;3;27~"),
                ("shift-a", "A", "\x1b[27;2;65~"),
                ("shift-space", " ", "\x1b[27;2;32~"),
                ("shift-tab", "", "\x1b[27;2;9~"),
                ("shift-backspace", "", "\x1b[27;2;127~"),
                ("alt-backspace", "", "\x1b[27;3;127~"),
                ("ctrl-a", "", "\x1b[27;5;97~"),
                ("ctrl-i", "", "\x1b[27;5;105~"),
                ("ctrl-[", "", "\x1b[27;5;91~"),
                ("ctrl-space", "", "\x1b[27;5;32~"),
                ("ctrl-shift-a", "", "\x1b[27;6;65~"),
                ("alt-a", "a", "\x1b[27;3;97~"),
                ("alt-shift-a", "A", "\x1b[27;4;65~"),
                // Shortcuts work on layouts without Latin letters, as they do in legacy mode.
                ("ctrl-c", "с", "\x1b[27;5;99~"),
                ("alt-c", "с", "\x1b[27;3;1089~"),
                ("alt-eacute", "é", "\x1b[27;3;233~"),
            ],
        );
        // Autorepeat sends the same again, and there are no release events.
        check_event(OTHER_ALL, "ctrl-a", "", "\x1b[27;5;97~", "");
    }

    #[test]
    fn modify_other_keys_leaves_the_rest_alone() {
        let same = |mode, keys: &[(&str, &str)]| {
            for (spec, typed) in keys {
                let expected = String::from_utf8(legacy(&stroke(spec, typed), NONE)).unwrap();
                check(mode, &[(*spec, *typed, expected.as_str())]);
            }
        };
        for mode in [OTHER, OTHER_ALL] {
            same(
                mode,
                &[
                    ("a", "a"),
                    ("@", "@"),
                    ("c", "с"),
                    ("e", "👩‍🚀"),
                    ("enter", ""),
                    ("tab", ""),
                    ("escape", ""),
                    ("backspace", ""),
                    ("ctrl-backspace", ""),
                    ("ctrl-up", ""),
                    ("shift-f5", ""),
                    ("ctrl-delete", ""),
                    ("ctrl-add", "+"),
                    ("super-enter", ""),
                    ("super-a", "a"),
                    ("dead_acute", ""),
                ],
            );
        }
        same(
            OTHER,
            &[
                ("shift-a", "A"),
                ("shift-space", " "),
                ("shift-tab", ""),
                ("ctrl-c", ""),
                ("ctrl-i", ""),
                ("ctrl-[", ""),
                ("ctrl-space", ""),
                ("ctrl-_", ""),
                ("ctrl-shift-a", ""),
                ("shift-backspace", ""),
            ],
        );
    }

    #[test]
    fn kitty_flags_override_modify_other_keys() {
        for mode in [OTHER, OTHER_ALL] {
            check(
                mode | DISAMBIGUATE,
                &[
                    ("shift-enter", "", "\x1b[13;2u"),
                    ("ctrl-i", "", "\x1b[105;5u"),
                    ("ctrl-1", "1", "\x1b[49;5u"),
                    ("alt-a", "a", "\x1b[97;3u"),
                    ("escape", "", "\x1b[27u"),
                ],
            );
            check_event(
                mode | EVENTS,
                "ctrl-i",
                "",
                "\x1b[105;5:2u",
                "\x1b[105;5:3u",
            );
            // This flag alone leaves presses legacy.
            let events = mode | TermMode::REPORT_EVENT_TYPES;
            check(events, &[("ctrl-i", "", "\t"), ("shift-enter", "", "\r")]);
        }
        // These only add detail to other flags.
        check(
            OTHER_ALL | TermMode::REPORT_ALTERNATE_KEYS,
            &[("ctrl-i", "", "\x1b[27;5;105~")],
        );
    }

    #[test]
    fn modify_other_keys_reports_shift_with_symbols() {
        let one = physical("shift", '1');
        let two = physical("shift", '2');
        check_physical(
            OTHER,
            &[
                ("ctrl-!", "!", one, "\x1b[27;6;33~"),
                ("ctrl-@", "", two, "\0"),
                ("alt-@", "@", two, "\x1b[27;4;64~"),
                ("!", "!", one, "!"),
            ],
        );
        check_physical(
            OTHER_ALL,
            &[
                ("ctrl-@", "", two, "\x1b[27;6;64~"),
                ("alt-@", "@", two, "\x1b[27;4;64~"),
                ("@", "@", two, "@"),
                ("ctrl-enter", "", physical("keypad", '\0'), "\x1b[27;5;13~"),
            ],
        );
    }

    #[test]
    fn enhanced_functional_keys() {
        for mode in [DISAMBIGUATE, DISAMBIGUATE | TermMode::APP_CURSOR, FULL] {
            check(
                mode,
                &[
                    ("up", "", "\x1b[A"),
                    ("ctrl-up", "", "\x1b[1;5A"),
                    ("super-left", "", "\x1b[1;9D"),
                    ("begin", "", "\x1b[E"),
                    ("home", "", "\x1b[H"),
                    ("delete", "", "\x1b[3~"),
                    ("f1", "", "\x1b[P"),
                    ("f3", "", "\x1b[13~"),
                    ("shift-f3", "", "\x1b[13;2~"),
                    ("f4", "", "\x1b[S"),
                    ("f12", "", "\x1b[24~"),
                    ("f13", "", "\x1b[57376u"),
                    ("f35", "", "\x1b[57398u"),
                    ("menu", "", "\x1b[57363u"),
                    ("print", "", "\x1b[57361u"),
                    ("xf86audiomute", "", "\x1b[57440u"),
                ],
            );
        }
    }

    #[test]
    fn repeats_and_releases() {
        check_event(EVENTS, "up", "", "\x1b[1;1:2A", "\x1b[1;1:3A");
        check_event(EVENTS, "ctrl-up", "", "\x1b[1;5:2A", "\x1b[1;5:3A");
        check_event(EVENTS, "f3", "", "\x1b[13;1:2~", "\x1b[13;1:3~");
        check_event(EVENTS, "escape", "", "\x1b[27;1:2u", "\x1b[27;1:3u");
        check_event(EVENTS, "ctrl-a", "", "\x1b[97;5:2u", "\x1b[97;5:3u");
        // Typing repeats as text.
        check_event(EVENTS, "a", "a", "a", "\x1b[97;1:3u");
        check_event(EVENTS, "enter", "", "\r", "");
        check_event(EVENTS, "tab", "", "\t", "");
        check_event(EVENTS, "backspace", "", "\x7f", "");
        check_event(EVENTS, "ctrl-enter", "", "\x1b[13;5:2u", "");
        let all = EVENTS | ALL;
        check_event(all, "enter", "", "\x1b[13;1:2u", "\x1b[13;1:3u");
        check_event(all, "a", "a", "\x1b[97;1:2u", "\x1b[97;1:3u");
        check_event(FULL, "a", "a", "\x1b[97;1:2;97u", "\x1b[97;1:3u");
        check_event(FULL, "add", "+", "\x1b[57413;1:2;43u", "\x1b[57413;1:3u");
    }

    #[test]
    fn event_types_alone_leave_presses_legacy() {
        let mode = TermMode::REPORT_EVENT_TYPES;
        check(
            mode,
            &[
                ("escape", "", "\x1b"),
                ("ctrl-c", "", "\x03"),
                ("alt-a", "a", "\x1ba"),
                ("up", "", "\x1b[A"),
            ],
        );
        check_event(mode, "ctrl-c", "", "\x1b[99;5:2u", "\x1b[99;5:3u");
    }

    #[test]
    fn detail_flags_alone_change_nothing() {
        check(
            TermMode::REPORT_ALTERNATE_KEYS | TermMode::REPORT_ASSOCIATED_TEXT,
            &[
                ("a", "a", "a"),
                ("ctrl-shift-a", "", "\x01"),
                ("escape", "", "\x1b"),
                ("f1", "", "\x1bOP"),
            ],
        );
    }

    #[test]
    fn alternate_keys() {
        check(
            DISAMBIGUATE | TermMode::REPORT_ALTERNATE_KEYS,
            &[
                ("ctrl-a", "", "\x1b[97;5u"),
                ("ctrl-shift-a", "", "\x1b[97:65;6u"),
                ("ctrl-c", "с", "\x1b[1089::99;5u"),
                ("ctrl-shift-c", "С", "\x1b[1089:1057:99;6u"),
                ("ctrl-'", "ä", "\x1b[228::39;5u"),
                ("ctrl-\"", "Ä", "\x1b[228:196:39;6u"),
                // GPUI swaps these two shifted keys.
                ("ctrl->", "Б", "\x1b[1073:1041:44;6u"),
                ("ctrl-<", "Ю", "\x1b[1102:1070:46;6u"),
                ("shift-a", "A", "A"),
                ("shift-enter", "", "\x1b[13;2u"),
            ],
        );
    }

    #[test]
    fn all_keys_and_text() {
        check(
            ALL,
            &[
                ("a", "a", "\x1b[97u"),
                ("shift-a", "A", "\x1b[97;2u"),
                ("!", "!", "\x1b[33u"),
                ("space", " ", "\x1b[32u"),
                ("enter", "", "\x1b[13u"),
                ("tab", "", "\x1b[9u"),
                ("backspace", "", "\x1b[127u"),
                ("eacute", "é", "\x1b[233u"),
                ("add", "+", "\x1b[57413u"),
                // There is no key for this text, and it must not get lost.
                ("composed", "👩‍🚀", "👩‍🚀"),
            ],
        );
        check(
            TEXT,
            &[
                ("a", "a", "\x1b[97;1;97u"),
                ("shift-a", "A", "\x1b[97;2;65u"),
                // Caps lock, and the same letter from an input method.
                ("a", "A", "\x1b[97;1;65u"),
                ("A", "A", "\x1b[97;1;65u"),
                ("e", "€", "\x1b[8364;1;8364u"),
                ("add", "+", "\x1b[57413;1;43u"),
                ("composed", "e\u{301}", "\x1b[0;1;101:769u"),
                // Neither shortcuts nor control characters are text.
                ("ctrl-a", "a", "\x1b[97;5u"),
                ("super-a", "a", "\x1b[97;9u"),
                ("enter", "\n", "\x1b[13u"),
                ("tab", "\t", "\x1b[9u"),
            ],
        );
    }

    #[test]
    fn input_method_text() {
        assert_eq!(text_event("你好", NONE), "你好".as_bytes());
        assert_eq!(text_event("你好", DISAMBIGUATE), "你好".as_bytes());
        assert_eq!(text_event("你好", ALL), "你好".as_bytes());
        assert_eq!(text_event("你好", FULL), b"\x1b[0;1;20320:22909u");
        assert_eq!(text_event("", FULL), b"");
    }

    #[test]
    fn lock_state_only_changes_enhanced_escape_sequences() {
        let locks = Some(PhysicalKey {
            caps_lock: true,
            num_lock: true,
            ..Default::default()
        });
        let report = |spec, text, mode| key_event(&stroke(spec, text), locks, mode, false, false);
        assert_eq!(report("up", "", NONE), b"\x1b[A");
        assert_eq!(report("up", "", DISAMBIGUATE), b"\x1b[1;193A");
        assert_eq!(report("ctrl-a", "", DISAMBIGUATE), b"\x1b[97;197u");
        assert_eq!(report("a", "A", DISAMBIGUATE), b"A");
        assert_eq!(report("a", "A", ALL), b"\x1b[97;193u");
        assert_eq!(report("enter", "", DISAMBIGUATE), b"\r");
    }

    fn pasted(text: &str, mode: TermMode) -> Vec<u8> {
        encode_paste(clean_paste(text.into()), mode)
    }

    #[test]
    fn paste() {
        let bracketed = TermMode::BRACKETED_PASTE;
        assert_eq!(pasted("x\r\ny\nz\r", NONE), b"x\ry\rz\r");
        assert_eq!(
            pasted("x\r\n\ty\n", bracketed),
            b"\x1b[200~x\n\ty\n\x1b[201~"
        );
        assert_eq!(pasted("héllo 👩‍🚀", NONE), "héllo 👩‍🚀".as_bytes());
        // Applications treat an empty paste as a request to look at the clipboard themselves.
        assert_eq!(pasted("", bracketed), b"\x1b[200~\x1b[201~");
        assert_eq!(pasted("", NONE), b"");
        // Paste is never encoded as keys.
        assert_eq!(pasted("a", FULL), b"a");
    }

    #[test]
    fn paste_cannot_inject_keys() {
        let attack = "a\x1b[201~\u{9b}201~\x1b\x1b[201~[201~\x03\x04\x1a\0\x7f\u{85}b";
        assert_eq!(pasted(attack, NONE), b"a[201~201~[201~[201~b");
        assert_eq!(
            pasted(attack, TermMode::BRACKETED_PASTE),
            b"\x1b[200~a[201~201~[201~[201~b\x1b[201~"
        );
    }

    const CLICK: TermMode = TermMode::MOUSE_REPORT_CLICK;
    const SGR: TermMode = TermMode::SGR_MOUSE;

    fn mouse(mode: TermMode, code: u8, col: usize, row: usize, release: bool) -> Vec<u8> {
        mouse_bytes(mode, code, col, row, release, Modifiers::default())
    }

    #[test]
    fn mouse_encodings() {
        assert_eq!(mouse(CLICK | SGR, 0, 6, 8, false), b"\x1b[<0;7;9M");
        assert_eq!(mouse(CLICK | SGR, 2, 6, 8, true), b"\x1b[<2;7;9m");
        assert_eq!(mouse(CLICK | SGR, 0, 999, 0, false), b"\x1b[<0;1000;1M");
        assert_eq!(mouse(CLICK | SGR, 129, 0, 0, false), b"\x1b[<129;1;1M");
        assert_eq!(mouse(CLICK, 2, 0, 0, false), b"\x1b[M\"!!");
        assert_eq!(mouse(CLICK, 2, 0, 0, true), b"\x1b[M#!!");
        let all = Modifiers {
            control: true,
            alt: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            mouse_bytes(CLICK | SGR, 64, 0, 0, false, all),
            b"\x1b[<92;1;1M"
        );
        assert_eq!(mouse_bytes(CLICK, 0, 0, 0, true, all), b"\x1b[M?!!");
    }

    #[test]
    fn mouse_position_limits() {
        assert_eq!(mouse(CLICK, 0, 222, 0, false), b"\x1b[M \xff!");
        assert_eq!(mouse(CLICK, 0, 223, 0, false), b"");
        assert_eq!(mouse(CLICK, 0, 0, 223, false), b"");
        assert_eq!(mouse(CLICK, 0, 280, 0, true), b"\x1b[M#\xff!");
        let utf8 = CLICK | TermMode::UTF8_MOUSE;
        assert_eq!(mouse(utf8, 0, 94, 0, false), b"\x1b[M \x7f!");
        assert_eq!(mouse(utf8, 0, 95, 0, false), b"\x1b[M \xc2\x80!");
        assert_eq!(mouse(utf8, 0, 2014, 0, false), b"\x1b[M \xdf\xbf!");
        assert_eq!(mouse(utf8, 0, 2015, 0, false), b"");
        assert_eq!(mouse(utf8, 0, 1, 2015, true), b"\x1b[M#\"\xdf\xbf");
        // The button is UTF-8 too.
        assert_eq!(mouse(utf8, 128, 0, 0, false), b"\x1b[M\xc2\xa0!!");
    }

    #[test]
    fn mouse_tracking_modes() {
        let drag = TermMode::MOUSE_DRAG | SGR;
        let motion = TermMode::MOUSE_MOTION | SGR;
        for (code, release, expected) in [
            // Press, release, wheel, drag and hover, in click, drag and motion mode.
            (0, false, [true, true, true]),
            (0, true, [true, true, true]),
            (65, false, [true, true, true]),
            (32, false, [false, true, true]),
            (35, false, [false, false, true]),
            // There is no such event.
            (3, false, [false; 3]),
            (65, true, [false; 3]),
            (32, true, [false; 3]),
        ] {
            let sent = [CLICK | SGR, drag, motion]
                .map(|mode| !mouse(mode, code, 0, 0, release).is_empty());
            assert_eq!(sent, expected, "code {code}, release {release}");
            // An application that exits while a button is down must not leave the shell a report.
            assert_eq!(mouse(SGR, code, 0, 0, release), b"");
        }
    }
}
