//! Optional keyboard shortcuts, read from a TOML file the user writes.
//!
//! Each line maps a keystroke to an action. Anything not listed keeps its standard
//! shortcut, and a missing or empty file changes nothing.
//!
//! ```toml
//! # ~/.config/multi-term/keys.toml
//! ctrl-shift-n = "new-tab"
//! ctrl-shift-t = "go-to-terminal"
//! "ctrl-," = "passthrough"         # give the key back to the shell
//! "ctrl-?" = "preferences"         # the symbol typed, not ctrl-shift-/
//! super-1 = "tab-1"
//! shift-insert = "paste"
//! ```
//!
//! # Keystrokes
//!
//! GPUI syntax: any of `ctrl-`, `alt-`, `shift-` and `super-`, then one key. TOML needs quotes
//! around keystrokes containing punctuation. Keys are letters, digits, ASCII punctuation, `f1` to
//! `f35`, `enter`, `tab`, `space`, `escape`, `backspace`, `delete`, `insert`, `home`, `end`,
//! `pageup`, `pagedown`, `left`, `right`, `up`, `down`, `menu`, `print`, `pause`, media keys such
//! as `back` and `copy`, and the keypad's `add`, `subtract`, `multiply`, `divide`, `decimal`.
//!
//! Linux reports shifted digits and punctuation as the symbol alone, so `ctrl-shift-1` on a US
//! layout is written `ctrl-!`. Keys that type or edit text need ctrl, alt or super; navigation
//! keys need at least shift. Two spellings of one keystroke are an error.
//!
//! # Actions
//!
//! Standard shortcuts are in parentheses.
//!
//! - Tabs: `new-tab` (ctrl-shift-t), `next-tab` (ctrl-tab, ctrl-pagedown), `previous-tab`
//!   (ctrl-shift-tab, ctrl-pageup), `move-tab-left` (ctrl-shift-pageup), `move-tab-right`
//!   (ctrl-shift-pagedown), `rename-tab` (ctrl-shift-r), `tab-1` to `tab-9` (alt-1 to alt-9),
//!   `toggle-sidebar` (ctrl-shift-s)
//! - Agents: `agents` (ctrl-shift-l), `skills` (ctrl-alt-s), `token-usage` (ctrl-shift-u), `new-team`, `manager`,
//!   `codex`, `claude`, `opencode`, `copilot`, `pi`, `antigravity`, `grok`, `droid`
//! - Panes: `split-right` (ctrl-shift-d), `split-down` (ctrl-shift-e), `zoom-pane`
//!   (ctrl-shift-enter), `balance-splits` (ctrl-shift-i), `move-to-new-tab` (ctrl-shift-y),
//!   `join-next-tab` (ctrl-shift-j), `resize-left`, `resize-down`, `resize-up`, `resize-right`
//!   (ctrl-alt-h, j, k, l)
//! - Views: `overview` (ctrl-shift-o), `go-to-terminal` (ctrl-shift-k), `float`
//!   (ctrl-shift-space), `pop-out` (ctrl-alt-enter, which also returns the window), `dock`,
//!   `fullscreen` (f11), `commands` (ctrl-shift-p, ctrl-?, f1), `preferences` (ctrl-,),
//!   `keyboard-shortcuts`, `welcome`
//! - Text: `copy` (ctrl-shift-c), `copy-mode` (ctrl-shift-m), `paste` (ctrl-shift-v), `select-all` (ctrl-shift-a), `find-all` (ctrl-shift-h), `find`
//!   (ctrl-shift-f), `increase-text-size` (ctrl-+, ctrl-=), `decrease-text-size` (ctrl--),
//!   `reset-text-size` (ctrl-0), `reset-input`
//! - Commands, in shells that mark their prompts: `previous-prompt` (ctrl-shift-up), `next-prompt`
//!   (ctrl-shift-down), `select-output` (ctrl-shift-x), `next-alert` (includes bells)
//! - Activity: `inbox` (ctrl-shift-n), `machines`, `review` (ctrl-shift-z)
//! - Projects: `projects` (ctrl-alt-p), `pin-project`, `reopen` (ctrl-alt-u),
//!   `team-tasks`, `background-alerts`, `cleanup-worktrees`
//! - Sessions: `sessions` (ctrl-shift-g), `save-layout`, `open-layout`, `toggle-motion`,
//!   `end-terminal` (ctrl-shift-w), `close-tab`, `detach` (ctrl-shift-b), `end-session` (ctrl-shift-q)
//! - `passthrough` turns a shortcut off and sends the key to the terminal.
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail, ensure};
use gpui::{Keystroke, OperatingSystem};
use toml_edit::Document;

pub mod rebind;

use crate::{
    agents::Provider,
    commands::{Action, Command},
    layout::{Axis, Edge},
};

/// What the user's file says about a keystroke.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    /// Not mentioned: apply the standard shortcuts.
    Default,
    Action(Action),
    /// Skip every standard shortcut and send the key to the terminal.
    Pass,
    /// Go to a tab, counting from 1.
    Tab(usize),
}

/// The user's overrides, in file order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bindings(Vec<(Keystroke, Binding)>);

const ACTIONS: &[(&str, Action)] = &[
    ("new-tab", Action::New),
    ("agents", Action::Agents),
    ("new-team", Action::NewTeam),
    ("manager", Action::Manager),
    ("inbox", Action::Inbox),
    ("machines", Action::Machines),
    ("review", Action::Review),
    ("token-usage", Action::Stats),
    ("skills", Action::Inventory),
    ("codex", Action::StartAgent(Provider::Codex)),
    ("claude", Action::StartAgent(Provider::Claude)),
    ("opencode", Action::StartAgent(Provider::OpenCode)),
    ("copilot", Action::StartAgent(Provider::Copilot)),
    ("pi", Action::StartAgent(Provider::Pi)),
    ("antigravity", Action::StartAgent(Provider::Antigravity)),
    ("grok", Action::StartAgent(Provider::Grok)),
    ("droid", Action::StartAgent(Provider::Droid)),
    ("next-tab", Action::Next),
    ("previous-tab", Action::Previous),
    ("move-tab-left", Action::MoveLeft),
    ("move-tab-right", Action::MoveRight),
    ("rename-tab", Action::Rename),
    ("toggle-sidebar", Action::Sidebar),
    ("split-right", Action::Split(Axis::Columns)),
    ("split-down", Action::Split(Axis::Rows)),
    ("zoom-pane", Action::Zoom),
    ("balance-splits", Action::Balance),
    ("move-to-new-tab", Action::BreakOut),
    ("join-next-tab", Action::JoinNext),
    ("resize-left", Action::Resize(Edge::Left)),
    ("resize-down", Action::Resize(Edge::Bottom)),
    ("resize-up", Action::Resize(Edge::Top)),
    ("resize-right", Action::Resize(Edge::Right)),
    ("overview", Action::Overview),
    ("go-to-terminal", Action::Switch),
    ("next-alert", Action::NextAlert),
    ("float", Action::Float),
    ("pop-out", Action::PopOut),
    ("dock", Action::Dock),
    ("fullscreen", Action::Fullscreen),
    ("commands", Action::Commands),
    ("keyboard-shortcuts", Action::Shortcuts),
    ("preferences", Action::Preferences),
    ("welcome", Action::Welcome),
    ("copy", Action::Copy),
    ("copy-mode", Action::CopyMode),
    ("previous-prompt", Action::PreviousPrompt),
    ("next-prompt", Action::NextPrompt),
    ("select-output", Action::SelectOutput),
    ("paste", Action::Paste),
    ("select-all", Action::SelectAll),
    ("find", Action::Find),
    ("find-all", Action::History),
    ("increase-text-size", Action::Bigger),
    ("decrease-text-size", Action::Smaller),
    ("reset-text-size", Action::ResetFont),
    ("reset-input", Action::ResetInput),
    ("projects", Action::Projects),
    ("pin-project", Action::PinProject),
    ("reopen", Action::Reopen),
    ("team-tasks", Action::TeamTasks),
    ("background-alerts", Action::BackgroundAlerts),
    ("cleanup-worktrees", Action::Cleanup),
    ("sessions", Action::Sessions),
    ("save-layout", Action::SaveLayout),
    ("open-layout", Action::Layouts),
    ("toggle-motion", Action::Motion),
    ("end-terminal", Action::Close),
    ("close-tab", Action::CloseTab),
    ("detach", Action::Detach),
    ("end-session", Action::Quit),
];

#[cfg(target_os = "macos")]
const PLATFORM: &[(&str, Action)] = &[
    ("cmd-t", Action::New),
    ("cmd-w", Action::Close),
    ("cmd-q", Action::Quit),
    ("cmd-d", Action::Split(Axis::Columns)),
    ("cmd-shift-d", Action::Split(Axis::Rows)),
    ("cmd-shift-p", Action::Commands),
    ("cmd-,", Action::Preferences),
    ("cmd-c", Action::Copy),
    ("cmd-v", Action::Paste),
    ("cmd-a", Action::SelectAll),
    ("cmd-f", Action::Find),
    ("cmd-=", Action::Bigger),
    ("cmd-+", Action::Bigger),
    ("cmd--", Action::Smaller),
    ("cmd-0", Action::ResetFont),
];
#[cfg(target_os = "linux")]
const PLATFORM: &[(&str, Action)] = &[];

#[cfg(target_os = "macos")]
pub(super) fn mac_shortcut(key: &Keystroke) -> Option<Action> {
    static KEYS: std::sync::LazyLock<Vec<(Keystroke, Action)>> = std::sync::LazyLock::new(|| {
        PLATFORM
            .iter()
            .map(|&(spec, action)| (Keystroke::parse(spec).unwrap(), action))
            .collect()
    });
    KEYS.iter()
        .find(|(k, _)| k.modifiers == key.modifiers && k.key == key.key)
        .map(|(_, a)| *a)
}

fn defaults() -> impl Iterator<Item = &'static (&'static str, Action)> {
    PLATFORM.iter().chain(STANDARD)
}

const OS: OperatingSystem = if cfg!(target_os = "macos") {
    OperatingSystem::Mac
} else {
    OperatingSystem::Linux
};

/// The shortcuts `commands::shortcut` implements, preferred one first.
const STANDARD: &[(&str, Action)] = &[
    ("ctrl-shift-t", Action::New),
    ("ctrl-shift-l", Action::Agents),
    ("ctrl-shift-n", Action::Inbox),
    ("ctrl-shift-z", Action::Review),
    ("ctrl-shift-u", Action::Stats),
    ("ctrl-alt-s", Action::Inventory),
    ("ctrl-alt-p", Action::Projects),
    ("ctrl-alt-u", Action::Reopen),
    ("ctrl-tab", Action::Next),
    ("ctrl-pagedown", Action::Next),
    ("ctrl-shift-tab", Action::Previous),
    ("ctrl-pageup", Action::Previous),
    ("ctrl-shift-pageup", Action::MoveLeft),
    ("ctrl-shift-pagedown", Action::MoveRight),
    ("ctrl-shift-r", Action::Rename),
    ("ctrl-shift-s", Action::Sidebar),
    ("ctrl-shift-d", Action::Split(Axis::Columns)),
    ("ctrl-shift-e", Action::Split(Axis::Rows)),
    ("ctrl-shift-enter", Action::Zoom),
    ("ctrl-shift-i", Action::Balance),
    ("ctrl-shift-y", Action::BreakOut),
    ("ctrl-shift-j", Action::JoinNext),
    ("ctrl-alt-h", Action::Resize(Edge::Left)),
    ("ctrl-alt-j", Action::Resize(Edge::Bottom)),
    ("ctrl-alt-k", Action::Resize(Edge::Top)),
    ("ctrl-alt-l", Action::Resize(Edge::Right)),
    ("ctrl-shift-o", Action::Overview),
    ("ctrl-shift-k", Action::Switch),
    ("ctrl-shift-space", Action::Float),
    ("ctrl-alt-enter", Action::PopOut),
    ("f11", Action::Fullscreen),
    ("ctrl-shift-p", Action::Commands),
    ("ctrl-?", Action::Commands),
    ("f1", Action::Commands),
    ("ctrl-,", Action::Preferences),
    ("ctrl-shift-c", Action::Copy),
    ("ctrl-shift-m", Action::CopyMode),
    ("ctrl-shift-up", Action::PreviousPrompt),
    ("ctrl-shift-down", Action::NextPrompt),
    ("ctrl-shift-x", Action::SelectOutput),
    ("ctrl-shift-v", Action::Paste),
    ("ctrl-shift-a", Action::SelectAll),
    ("ctrl-shift-f", Action::Find),
    ("ctrl-shift-h", Action::History),
    ("ctrl-+", Action::Bigger),
    ("ctrl-=", Action::Bigger),
    ("ctrl--", Action::Smaller),
    ("ctrl-0", Action::ResetFont),
    ("ctrl-shift-g", Action::Sessions),
    ("ctrl-shift-w", Action::Close),
    ("ctrl-shift-b", Action::Detach),
    ("ctrl-shift-q", Action::Quit),
];

impl Bindings {
    /// Read overrides from `path`. A missing file means there are none.
    pub fn load(path: &Path) -> Result<Self> {
        let source = crate::settings::read(path)?;
        let name = path.file_name().unwrap_or(path.as_os_str());
        Self::parse(&source).map_err(|e| anyhow!("Invalid {} · {e}", name.display()))
    }

    /// Parse overrides, rejecting the whole file on the first mistake.
    pub fn parse(source: &str) -> Result<Self> {
        let line = |at: Option<std::ops::Range<usize>>| {
            let before = &source.as_bytes()[..at.map_or(0, |at| at.start)];
            before.iter().filter(|b| **b == b'\n').count() + 1
        };
        let document = Document::parse(source).map_err(|e| {
            anyhow!(
                "line {}: {} (keystrokes with punctuation need quotes)",
                line(e.span()),
                e.message().replace('\n', ", ")
            )
        })?;
        let mut bindings = Self::default();
        for (name, item) in document.iter() {
            let span = document.get_key_value(name).and_then(|(key, _)| key.span());
            bindings
                .add(name, item.as_str())
                .map_err(|e| anyhow!("line {}: {e}", line(span)))?;
        }
        Ok(bindings)
    }

    fn add(&mut self, name: &str, value: Option<&str>) -> Result<()> {
        let value = value.with_context(|| format!("{name:?} needs an action name in quotes"))?;
        let binding = binding(value);
        if binding.is_none() && keystroke(value).is_ok() {
            bail!("the keystroke goes first: {value:?} = {name:?}");
        }
        let k = keystroke(name)?;
        let binding = binding.with_context(|| format!("unknown action {value:?}"))?;
        ensure!(
            self.resolve(&k) == Binding::Default,
            "{name:?} repeats an earlier keystroke, {}",
            label(&k)
        );
        self.0.push((k, binding));
        Ok(())
    }

    /// Look up a key press. Modifiers must match exactly.
    pub fn resolve(&self, k: &Keystroke) -> Binding {
        self.0
            .iter()
            .find(|(bound, _)| bound.modifiers == k.modifiers && bound.key == k.key)
            .map_or(Binding::Default, |(_, binding)| *binding)
    }

    /// The shortcut to show for `action`, such as "Ctrl Shift T", or an empty string if it has
    /// none left. The user's own come first, then standard ones they did not override.
    pub fn label(&self, action: Action) -> String {
        // In a popped-out window, the pop-out shortcut docks.
        let runs = |a: Action| a == action || (action == Action::Dock && a == Action::PopOut);
        self.find_label(
            |binding| matches!(binding, Binding::Action(a) if runs(a)),
            defaults()
                .filter(|(_, a)| runs(*a))
                .map(|(spec, _)| Keystroke::parse(spec).expect("standard shortcuts are valid")),
        )
    }

    /// Like [`Self::label`], for the tab at position `n`, counting from 1.
    pub fn tab_label(&self, n: usize) -> String {
        let standard = (1..=9).contains(&n).then(|| Keystroke {
            modifiers: gpui::Modifiers::alt(),
            key: n.to_string(),
            key_char: None,
        });
        self.find_label(|binding| binding == Binding::Tab(n), standard)
    }

    /// Update the shortcuts shown for commands. Items for a particular terminal, session or
    /// layout are left alone.
    pub fn relabel(&self, items: &mut [Command]) {
        for item in items {
            if let Action::TabAt(n) = item.action {
                item.shortcut = self.tab_label(n);
            } else if ACTIONS.iter().any(|(_, action)| *action == item.action) {
                item.shortcut = self.label(item.action);
            }
        }
    }

    fn find_label(
        &self,
        wanted: impl Fn(Binding) -> bool,
        standard: impl IntoIterator<Item = Keystroke>,
    ) -> String {
        self.0
            .iter()
            .find(|(_, binding)| wanted(*binding))
            .map(|(k, _)| label(k))
            .or_else(|| {
                standard
                    .into_iter()
                    .find(|k| self.resolve(k) == Binding::Default)
                    .map(|k| label(&k))
            })
            .unwrap_or_default()
    }
}

/// The command called `name` in keys.toml, including `tab-1` and so on.
pub fn action(name: &str) -> Option<Action> {
    match binding(name)? {
        Binding::Action(action) => Some(action),
        Binding::Tab(n) => Some(Action::TabAt(n)),
        Binding::Default | Binding::Pass => None,
    }
}

/// What keys.toml calls a command. Those for one session or layout have no name.
pub fn action_name(action: Action) -> Option<String> {
    if let Action::TabAt(n) = action {
        return Some(format!("tab-{n}"));
    }
    ACTIONS
        .iter()
        .find(|(_, known)| *known == action)
        .map(|(name, _)| (*name).to_owned())
}

fn binding(name: &str) -> Option<Binding> {
    if name == "passthrough" {
        return Some(Binding::Pass);
    }
    if let Some(n) = name.strip_prefix("tab-") {
        return match n.as_bytes() {
            [n @ b'1'..=b'9'] => Some(Binding::Tab(usize::from(n - b'0'))),
            _ => None,
        };
    }
    ACTIONS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, action)| Binding::Action(*action))
}

enum Kind {
    /// Types or edits text, so it needs ctrl, alt or super.
    Text,
    /// Terminal programs use it alone, so it needs at least shift.
    Navigation,
    Function,
}

fn kind(key: &str) -> Option<Kind> {
    Some(match key {
        "enter" | "tab" | "space" | "escape" | "backspace" | "add" | "subtract" | "multiply"
        | "divide" | "decimal" => Kind::Text,
        "insert" | "delete" | "home" | "end" | "pageup" | "pagedown" | "left" | "right" | "up"
        | "down" => Kind::Navigation,
        "back" | "forward" | "cut" | "copy" | "paste" | "new" | "open" | "save" | "menu"
        | "print" | "pause" => Kind::Function,
        _ if key.len() == 1 && key.as_bytes()[0].is_ascii_graphic() => Kind::Text,
        _ => {
            let n = key.strip_prefix('f')?;
            let known = (1..=35).any(|i: u8| i.to_string() == n);
            return known.then_some(Kind::Function);
        }
    })
}

/// Parse a keystroke into the form GPUI reports.
fn keystroke(text: &str) -> Result<Keystroke> {
    // US layout, position by position.
    const PLAIN: &str = "`1234567890-=[]\\;',./";
    const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";

    let mut k = Keystroke::parse_with_os(text, OS)
        .ok()
        .filter(|k| k.key_char.is_none())
        .with_context(|| {
            format!("{text:?} is not a keystroke; write modifiers and one key, like ctrl-shift-t")
        })?;
    ensure!(
        !k.modifiers.function,
        "{text:?} uses fn, which Linux does not report"
    );
    ensure!(
        !k.is_modifier_key() && !k.key.is_empty(),
        "{text:?} needs a key after its modifiers"
    );
    let key = match k.key.as_str() {
        " " => "space",
        "return" => "enter",
        "esc" => "escape",
        "del" => "delete",
        "ins" => "insert",
        "pgup" => "pageup",
        "pgdn" => "pagedown",
        "comma" => ",",
        "period" => ".",
        "plus" => "+",
        "minus" => "-",
        key => key,
    }
    .to_owned();
    k.key = key;
    let kind = kind(&k.key).with_context(|| format!("{text:?} has an unknown key, {:?}", k.key))?;

    if k.modifiers.shift && k.key.len() == 1 {
        if let Some(at) = PLAIN.find(&k.key) {
            bail!(
                "{text:?} never arrives; use the symbol shift types, {:?} on a US layout",
                Keystroke {
                    modifiers: gpui::Modifiers {
                        shift: false,
                        ..k.modifiers
                    },
                    key: SHIFTED[at..=at].into(),
                    key_char: None,
                }
                .unparse(OS)
            );
        }
        k.modifiers.shift = !SHIFTED.contains(&k.key);
    }

    let m = k.modifiers;
    if !(m.control || m.alt || m.platform) {
        match kind {
            Kind::Text => bail!("{text:?} is needed for typing; add ctrl, alt or super"),
            Kind::Navigation if !m.shift => {
                bail!("{text:?} is needed by terminal programs; add a modifier")
            }
            _ => {}
        }
    }
    Ok(k)
}

fn label(k: &Keystroke) -> String {
    let m = k.modifiers;
    let mut words = vec![];
    for (held, name) in [
        (
            m.platform,
            if cfg!(target_os = "macos") {
                "Cmd"
            } else {
                "Super"
            },
        ),
        (m.control, "Ctrl"),
        (m.alt, "Alt"),
        (m.shift, "Shift"),
    ] {
        if held {
            words.push(name.to_owned());
        }
    }
    words.push(match k.key.as_str() {
        "-" => "−".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        key => key[..1].to_uppercase() + &key[1..],
    });
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{commands, shortcut};
    use gpui::Modifiers;
    use std::fs;

    /// A key press as GPUI's Linux backend reports it.
    fn press(spec: &'static str) -> Keystroke {
        Keystroke::parse(spec).unwrap()
    }

    fn bindings(source: &str) -> Bindings {
        Bindings::parse(source).unwrap()
    }

    #[track_caller]
    fn error(source: &str, expected: &str) {
        let e = Bindings::parse(source).unwrap_err().to_string();
        assert!(e.contains(expected), "{source} gave: {e}");
    }

    #[test]
    fn nothing_changes_by_default() {
        for source in ["", "# only a comment\n"] {
            let b = bindings(source);
            assert_eq!(b, Bindings::default());
            for (spec, _) in defaults() {
                assert_eq!(b.resolve(&press(spec)), Binding::Default);
            }
        }
    }

    #[test]
    fn standard_table_matches_shortcut() {
        let mut keys: Vec<String> = (b'!'..=b'~')
            .filter(|c| !c.is_ascii_uppercase())
            .map(|c| (c as char).to_string())
            .collect();
        keys.extend((1..=35).map(|n| format!("f{n}")));
        keys.extend(
            [
                "enter",
                "tab",
                "space",
                "escape",
                "backspace",
                "delete",
                "insert",
                "home",
                "end",
                "pageup",
                "pagedown",
                "left",
                "right",
                "up",
                "down",
                "menu",
                "add",
                "subtract",
            ]
            .map(String::from),
        );
        for key in keys {
            for bits in 0..16 {
                let modifiers = Modifiers {
                    control: bits & 1 != 0,
                    alt: bits & 2 != 0,
                    shift: bits & 4 != 0,
                    platform: bits & 8 != 0,
                    function: false,
                };
                if modifiers.shift && key.len() == 1 && !key.as_bytes()[0].is_ascii_lowercase() {
                    continue; // Linux never reports these.
                }
                let k = Keystroke {
                    modifiers,
                    key: key.clone(),
                    key_char: None,
                };
                let listed = defaults()
                    .find(|(spec, _)| press(spec) == k)
                    .map(|(_, action)| *action);
                assert_eq!(listed, shortcut(&k), "{k:?}");
            }
        }
    }

    #[test]
    fn resolves_overrides() {
        let b = bindings(
            "ctrl-shift-t = 'overview'\nctrl-g = 'new-tab'\nf1 = 'passthrough'\nalt-0 = 'tab-9'",
        );
        assert_eq!(
            b.resolve(&press("ctrl-shift-t")),
            Binding::Action(Action::Overview)
        );
        assert_eq!(b.resolve(&press("ctrl-g->g")), Binding::Action(Action::New));
        assert_eq!(b.resolve(&press("f1")), Binding::Pass);
        assert_eq!(b.resolve(&press("alt-0->0")), Binding::Tab(9));
        for other in ["ctrl-t", "ctrl-alt-shift-t", "g", "ctrl-shift-g", "alt-1"] {
            assert_eq!(b.resolve(&press(other)), Binding::Default, "{other}");
        }
    }

    #[test]
    fn every_action_has_a_name() {
        for (name, action) in ACTIONS {
            let b = bindings(&format!("ctrl-g = '{name}'"));
            assert_eq!(b.resolve(&press("ctrl-g")), Binding::Action(*action));
        }
        for n in 1..=9 {
            let b = bindings(&format!("ctrl-g = 'tab-{n}'"));
            assert_eq!(b.resolve(&press("ctrl-g")), Binding::Tab(n));
        }
        for popped in [false, true] {
            for item in commands(popped, false, false, false, false) {
                let name = action_name(item.action).unwrap_or_else(|| panic!("{}", item.title));
                assert_eq!(action(&name), Some(item.action));
            }
        }
    }

    #[test]
    fn spelling_aliases() {
        for (spec, reported) in [
            ("ctrl-T", "ctrl-shift-t"),
            ("CTRL-Shift-T", "ctrl-shift-t"),
            ("shift-ctrl-t", "ctrl-shift-t"),
            ("secondary-g", "ctrl-g"),
            ("cmd-g", "super-g"),
            ("win-g", "super-g"),
            ("ctrl-return", "ctrl-enter"),
            ("ctrl-esc", "ctrl-escape"),
            ("alt-pgup", "alt-pageup"),
            ("ctrl- ", "ctrl-space"),
            ("ctrl-comma", "ctrl-,"),
            ("ctrl-minus", "ctrl--"),
            ("ctrl-plus", "ctrl-+"),
        ] {
            assert_eq!(keystroke(spec).unwrap(), press(reported), "{spec}");
        }
    }

    #[test]
    fn shifted_punctuation() {
        // GPUI drops shift from symbols: ctrl-shift-/ on a US keyboard arrives as ctrl-?.
        let reported = Keystroke {
            modifiers: Modifiers::control(),
            key: "?".into(),
            key_char: Some("?".into()),
        };
        for spec in ["ctrl-?", "ctrl-shift-?"] {
            let b = bindings(&format!("{spec:?} = 'find'"));
            assert_eq!(b.resolve(&reported), Binding::Action(Action::Find));
        }
        for key in "~!@#$%^&*()_+{}|:\"<>?".chars() {
            let k = keystroke(&format!("ctrl-shift-{key}")).unwrap();
            assert_eq!(k, keystroke(&format!("ctrl-{key}")).unwrap());
            assert!(!k.modifiers.shift);
        }
        error("ctrl-shift-1 = 'tab-1'", "\"ctrl-!\" on a US layout");
        error("'ctrl-alt-shift-/' = 'find'", "\"ctrl-alt-?\"");
        error("ctrl-shift-- = 'find'", "\"ctrl-_\"");
    }

    #[test]
    fn typing_is_never_taken() {
        for key in [
            "a",
            "A",
            "shift-a",
            "'1'",
            "'!'",
            "'shift-?'",
            "space",
            "shift-space",
            "enter",
            "shift-enter",
            "tab",
            "shift-tab",
            "backspace",
            "escape",
            "add",
        ] {
            for action in ["new-tab", "passthrough"] {
                error(&format!("{key} = '{action}'"), "needed for typing");
            }
        }
        for key in ["up", "home", "pageup", "insert", "delete"] {
            error(&format!("{key} = 'new-tab'"), "needed by terminal programs");
            bindings(&format!("shift-{key} = 'new-tab'"));
        }
        // Text committed by an input method has no modifiers, whatever its case.
        let b = bindings("ctrl-A = 'copy'\nalt-a = 'paste'\nsuper-a = 'find'\nf5 = 'zoom-pane'");
        for text in ["a", "A", " ", "å"] {
            let typed = Keystroke {
                key: text.into(),
                key_char: Some(text.into()),
                ..Default::default()
            };
            assert_eq!(b.resolve(&typed), Binding::Default);
        }
    }

    #[test]
    fn rejects_mistakes() {
        for source in [
            "ctrl-g = 'find'\nsecondary-g = 'copy'",
            "ctrl-shift-g = 'find'\nctrl-G = 'find'",
            "'ctrl-,' = 'find'\nctrl-comma = 'passthrough'",
            "'ctrl-?' = 'find'\n'ctrl-shift-?' = 'copy'",
        ] {
            error(source, "line 2: ");
            error(source, "repeats an earlier keystroke");
        }
        error("ctrl-g = 'find'\nctrl-g = 'copy'", "line 2: ");
        error("\nctrl-, = 'preferences'", "line 2: ");
        error("ctrl-, = 'preferences'", "need quotes");
        error("ctrl-g = 'explode'", "unknown action \"explode\"");
        for name in ["tab-0", "tab-10", "tab-", "tab-+1", "New-Tab", ""] {
            error(&format!("ctrl-g = '{name}'"), "unknown action");
        }
        error("ctrl-g = 3", "action name in quotes");
        error("ctrl-g = ['find']", "action name in quotes");
        error("[keys]\nctrl-g = 'find'", "action name in quotes");
        error("new-tab = 'ctrl-g'", "\"ctrl-g\" = \"new-tab\"");
        error("copy = 'ctrl-g'", "the keystroke goes first");
        error("'ctrl-k ctrl-t' = 'find'", "not a keystroke");
        error("'ctrl-g->x' = 'find'", "not a keystroke");
        error("fn-f5 = 'find'", "uses fn");
        for spec in ["ctrl", "ctrl-shift", "ctrl-", "''"] {
            error(&format!("{spec} = 'find'"), "needs a key");
        }
        for key in ["pgeup", "f0", "f01", "f36", "ö", "tt"] {
            error(&format!("'ctrl-{key}' = 'find'"), "unknown key");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn command_shortcuts_follow_user_overrides() {
        let b = bindings("cmd-t = 'find'");
        assert_eq!(b.label(Action::New), "Ctrl Shift T");
        assert_eq!(b.label(Action::Find), "Cmd T");
        assert_eq!(b.label(Action::Paste), "Cmd V");
        assert_eq!(
            shortcut(&press("cmd-d")),
            Some(Action::Split(Axis::Columns))
        );
        assert_eq!(shortcut(&press("ctrl-c")), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn labels_match_the_standard_ones() {
        for popped in [false, true] {
            let before = commands(popped, false, false, false, false);
            let mut after = before.clone();
            Bindings::default().relabel(&mut after);
            for (before, after) in before.iter().zip(&after) {
                assert_eq!(before.shortcut, after.shortcut, "{}", before.title);
            }
        }
        assert_eq!(Bindings::default().tab_label(3), "Alt 3");
        assert_eq!(Bindings::default().tab_label(10), "");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn labels_follow_overrides() {
        let b = bindings(
            "ctrl-shift-t = 'overview'\nsuper-shift-pageup = 'find'\nctrl-shift-p = 'passthrough'\n\
             'ctrl-+' = 'passthrough'\nctrl-alt-enter = 'copy'\nalt-1 = 'passthrough'\n\
             alt-q = 'tab-2'",
        );
        assert_eq!(b.label(Action::New), "");
        assert_eq!(b.label(Action::Overview), "Ctrl Shift T");
        assert_eq!(b.label(Action::Find), "Super Shift PageUp");
        assert_eq!(b.label(Action::Commands), "Ctrl ?");
        assert_eq!(b.label(Action::Bigger), "Ctrl =");
        assert_eq!(b.label(Action::Dock), "");
        assert_eq!(b.label(Action::Paste), "Ctrl Shift V");
        assert_eq!(b.tab_label(1), "");
        assert_eq!(b.tab_label(2), "Alt Q");
        assert_eq!(bindings("f9 = 'pop-out'").label(Action::Dock), "F9");

        let mut items = [Command::new(
            Action::Session(0),
            "work",
            "Alt 1",
            crate::icons::Icon::Grid,
        )];
        b.relabel(&mut items);
        assert_eq!(items[0].shortcut, "Alt 1");
    }

    #[test]
    fn documentation_is_accurate() {
        let docs: String = include_str!("bindings.rs")
            .lines()
            .map_while(|line| line.strip_prefix("//!"))
            .map(|line| line.strip_prefix(' ').unwrap_or(line).to_owned() + "\n")
            .collect();
        let example = docs.split("```toml").nth(1).unwrap();
        let example = example.split("```").next().unwrap();
        assert_eq!(bindings(example).0.len(), 6);
        for (name, _) in ACTIONS {
            assert!(docs.contains(&format!("`{name}`")), "{name}");
        }
    }

    #[test]
    fn loads_files() {
        let dir = std::env::temp_dir().join(format!("multi-term-keys-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("keys.toml");
        assert_eq!(Bindings::load(&path).unwrap(), Bindings::default());
        fs::write(&path, "ctrl-g = 'find'").unwrap();
        let loaded = Bindings::load(&path).unwrap();
        fs::write(&path, "\nctrl-g = 'nope'").unwrap();
        let invalid = Bindings::load(&path).unwrap_err().to_string();
        let unreadable = Bindings::load(&dir).unwrap_err().to_string();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(loaded, bindings("ctrl-g = 'find'"));
        assert_eq!(
            invalid,
            "Invalid keys.toml · line 2: unknown action \"nope\""
        );
        assert!(unreadable.starts_with("Cannot read "));
    }
}
