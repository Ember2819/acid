//! Change one action's shortcuts in the text of keys.toml. Nothing here reads or writes files.
//!
//! An edit replaces only the keys and values it has to, so comments, spacing, order and line
//! endings survive. It never gives another action a key or takes one away, except the key passed
//! to [`assign`]. A key that an action gives up is therefore set to `passthrough` when leaving it
//! out would start some other standard shortcut.

use std::{fmt, ops::Range};

use super::*;
use crate::commands::shortcut;

const PASS: &str = "passthrough";

/// A keystroke keys.toml accepts. Displays as it is written there, such as `ctrl-shift-t`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut(Keystroke);

impl Shortcut {
    /// Take a key press from GPUI, or explain why it cannot be a shortcut.
    pub fn capture(pressed: &Keystroke) -> Result<Self> {
        keystroke(&pressed.unparse(OperatingSystem::Linux)).map(Self)
    }

    /// The form keys.toml uses, such as `ctrl-shift-t`.
    pub fn parse(text: &str) -> Result<Self> {
        keystroke(text).map(Self)
    }

    /// The form shown to people, such as "Ctrl Shift T".
    pub fn label(&self) -> String {
        label(&self.0)
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.unparse(OperatingSystem::Linux))
    }
}

/// What a shortcut does now, outside menus, the overview and copy mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// Nothing in the app; the terminal gets it.
    Free,
    /// Set in keys.toml, including to [`Binding::Pass`].
    User(Binding),
    /// A standard shortcut, including alt-1 to alt-9.
    Standard(Binding),
    /// Built-in behavior that has no action name, described for display. Binding the key hides
    /// it, and removing that binding brings it back.
    Fixed(&'static str),
}

/// Some command palette rows refer to a running shell, not a stable command.
pub fn target(action: Action) -> Option<Binding> {
    match action {
        Action::TabAt(n @ 1..=9) => Some(Binding::Tab(n)),
        _ if ACTIONS.iter().any(|(_, named)| *named == action) => Some(Binding::Action(action)),
        _ => None,
    }
}

impl Bindings {
    /// Defaults can be restored unless that would steal a key from a different action.
    pub fn available_defaults(&self, target: Binding) -> Vec<Shortcut> {
        standard_keys(target)
            .into_iter()
            .filter(|key| {
                matches!(self.resolve(&key.0), Binding::Pass | Binding::Default)
                    || self.resolve(&key.0) == target
            })
            .collect()
    }

    /// Every shortcut that runs `target`, an action or tab. The first is the primary one, which
    /// [`assign`] replaces. For `Dock`, the pop-out shortcuts come last: they dock too, but belong
    /// to `PopOut` and are only edited there.
    pub fn shortcuts(&self, target: Binding) -> Vec<Shortcut> {
        let mut keys = self.own(target);
        if target == Binding::Action(Action::Dock) {
            keys.extend(self.own(Binding::Action(Action::PopOut)));
        }
        keys
    }

    pub fn owner(&self, key: &Shortcut) -> Owner {
        match self.resolve(&key.0) {
            Binding::Default => standard(&key.0)
                .map(Owner::Standard)
                .or_else(|| fixed(&key.0).map(Owner::Fixed))
                .unwrap_or(Owner::Free),
            binding => Owner::User(binding),
        }
    }

    pub fn own(&self, target: Binding) -> Vec<Shortcut> {
        let user = self.0.iter().filter(|(_, binding)| *binding == target);
        let standard = standard_keys(target)
            .into_iter()
            .filter(|key| self.resolve(&key.0) == Binding::Default);
        user.map(|(k, _)| Shortcut(k.clone()))
            .chain(standard)
            .collect()
    }
}

/// Make `key` the primary shortcut of `target` in place of the current one. Other aliases stay.
///
/// `displacing` is the [`Owner`] the user agreed to take the key from, or `Free`. If the key turns
/// out to belong to anything else, this fails. Aliases of `target` itself need no agreement.
pub fn assign(source: &str, target: Binding, key: &Shortcut, displacing: Owner) -> Result<String> {
    let name = name(target)?;
    let mut file = File::parse(source)?;
    let own = file.bindings.own(target);
    let old = own.first();
    if old == Some(key) {
        return Ok(file.text);
    }
    let owner = file.bindings.owner(key);
    ensure!(
        owner == Owner::Free || owner == displacing || own.contains(key),
        "{} is already in use",
        key.label()
    );
    match old {
        // Reuse the line, so the new key keeps its comment and its place before the aliases.
        Some(old) if file.entry(old).is_some() => {
            file.remove(key)?;
            file.rename(old, key)?;
            if standard(&old.0).is_some() {
                file.set(old, PASS)?;
            }
        }
        _ => {
            file.set(key, &name)?;
            if let Some(old) = old {
                file.set(old, PASS)?;
            }
        }
    }
    Ok(file.text)
}

/// Leave `target` without shortcuts of its own.
pub fn clear(source: &str, target: Binding) -> Result<String> {
    name(target)?;
    let mut file = File::parse(source)?;
    for key in file.bindings.own(target) {
        if standard(&key.0).is_some() {
            file.set(&key, PASS)?;
        } else {
            file.remove(&key)?;
        }
    }
    Ok(file.text)
}

/// Return `target` to its standard shortcuts, including any set to `passthrough`. Those now used
/// for something else stay there; compare with `Bindings::default().shortcuts(target)` to find
/// them.
pub fn reset(source: &str, target: Binding) -> Result<String> {
    name(target)?;
    let mut file = File::parse(source)?;
    for key in file.bindings.own(target) {
        if standard(&key.0).is_some_and(|other| other != target) {
            file.set(&key, PASS)?;
        } else {
            file.remove(&key)?;
        }
    }
    for key in standard_keys(target) {
        if file.bindings.resolve(&key.0) == Binding::Pass {
            file.remove(&key)?;
        }
    }
    Ok(file.text)
}

/// keys.toml while it is edited. Every change is parsed again, so the text is always valid.
struct File {
    text: String,
    bindings: Bindings,
}

impl File {
    fn parse(text: &str) -> Result<Self> {
        Ok(Self {
            text: text.to_owned(),
            bindings: Bindings::parse(text)?,
        })
    }

    fn splice(&mut self, range: Range<usize>, with: &str) -> Result<()> {
        self.text.replace_range(range, with);
        self.bindings = Bindings::parse(&self.text)?;
        Ok(())
    }

    /// Where the key and value of `key`'s line are, however the key is spelled.
    fn entry(&self, key: &Shortcut) -> Option<(Range<usize>, Range<usize>)> {
        let document = Document::parse(self.text.as_str()).ok()?;
        document.iter().find_map(|(name, item)| {
            let found = keystroke(name).is_ok_and(|k| k == key.0);
            let (name, _) = document.get_key_value(name).filter(|_| found)?;
            Some((name.span()?, item.span()?))
        })
    }

    /// Change what `key` does on its line, or add a line at the end.
    fn set(&mut self, key: &Shortcut, name: &str) -> Result<()> {
        if let Some((_, value)) = self.entry(key) {
            return self.splice(value, &format!("{name:?}"));
        }
        let end = self.text.len();
        let newline = if self.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let before = if self.text.is_empty() || self.text.ends_with('\n') {
            ""
        } else {
            newline
        };
        self.splice(
            end..end,
            &format!("{before}{} = {name:?}{newline}", quoted(key)),
        )
    }

    fn rename(&mut self, from: &Shortcut, to: &Shortcut) -> Result<()> {
        let (key, _) = self.entry(from).context("The shortcut has no line")?;
        self.splice(key, &quoted(to))
    }

    /// Delete `key`'s line, if it has one. A comment at its end stays, on a line of its own.
    fn remove(&mut self, key: &Shortcut) -> Result<()> {
        let Some((key, value)) = self.entry(key) else {
            return Ok(());
        };
        let start = self.text[..key.start].trim_end_matches([' ', '\t']).len();
        let rest = &self.text[value.end..];
        let line = rest.find('\n').map_or(rest.len(), |at| at + 1);
        let end = value.end + rest[..line].find('#').unwrap_or(line);
        self.splice(start..end, "")
    }
}

fn quoted(key: &Shortcut) -> String {
    toml_edit::Key::new(key.to_string())
        .display_repr()
        .into_owned()
}

/// What `target` is called in keys.toml.
fn name(target: Binding) -> Result<String> {
    match target {
        Binding::Tab(n @ 1..=9) => Some(format!("tab-{n}")),
        Binding::Action(action) => action_name(action),
        _ => None,
    }
    .context("This command cannot have a shortcut")
}

fn standard_keys(target: Binding) -> Vec<Shortcut> {
    let tabs = (1..=9).map(|n| (format!("alt-{n}"), Binding::Tab(n)));
    STANDARD
        .iter()
        .map(|(spec, action)| (spec.to_string(), Binding::Action(*action)))
        .chain(tabs)
        .filter(|(_, binding)| *binding == target)
        .map(|(spec, _)| Shortcut(keystroke(&spec).expect("standard shortcuts are valid")))
        .collect()
}

fn standard(k: &Keystroke) -> Option<Binding> {
    shortcut(k).map(Binding::Action).or_else(|| {
        (1..=9)
            .find(|n| k.modifiers == gpui::Modifiers::alt() && k.key == n.to_string())
            .map(Binding::Tab)
    })
}

/// The keys `View::key_down` handles itself. Keep the two in step.
fn fixed(k: &Keystroke) -> Option<&'static str> {
    let m = k.modifiers;
    match k.key.as_str() {
        // Super makes no difference to these.
        "left" | "right" | "up" | "down" if m.control && m.alt => Some(if m.shift {
            "Swap with the neighboring pane"
        } else {
            "Go to the neighboring pane"
        }),
        key if m == gpui::Modifiers::shift() => match key {
            "pageup" | "pagedown" | "home" | "end" => Some("Scroll the terminal"),
            "insert" => Some("Paste the primary selection"),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests;
