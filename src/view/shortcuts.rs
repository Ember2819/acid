//! Editing a command keeps the palette's query and selection. A captured
//! key doesn't change anything until the user accepts the preview.
mod draw;
use super::*;
use crate::{
    bindings::{
        Binding, Bindings,
        rebind::{self, Owner, Shortcut},
    },
    commands::{Command, shortcut_commands},
    settings::atomic_update,
};
use anyhow::{Result, ensure};
use gpui::Keystroke;

pub(super) use rebind::target;

#[derive(Clone)]
enum Change {
    Assign(Shortcut, Owner),
    Clear,
    Restore(Vec<Shortcut>),
}

impl Change {
    fn apply(&self, source: &str, target: Binding, before: &[Shortcut]) -> Result<String> {
        let current = Bindings::parse(source)?;
        ensure!(
            current.own(target) == before,
            "Shortcuts changed on disk. Cancel to reload."
        );
        match self {
            Self::Assign(key, owner) => rebind::assign(source, target, key, *owner),
            Self::Clear => rebind::clear(source, target),
            Self::Restore(defaults) => {
                ensure!(
                    &current.available_defaults(target) == defaults,
                    "The defaults just changed. Choose Default again."
                );
                rebind::reset(source, target)
            }
        }
    }
}

pub(super) struct Recorder {
    menu: Menu,
    index: usize,
    title: String,
    target: Binding,
    before: Vec<Shortcut>,
    change: Option<Change>,
    display: String,
    detail: String,
    conflict: bool,
}

impl Recorder {
    fn new(menu: Menu, index: usize, item: &Command, bindings: &Bindings) -> Option<Self> {
        let target = target(item.action)?;
        let before = bindings.own(target);
        let detail = if before.is_empty()
            && target == Binding::Action(Action::Dock)
            && let Some(key) = bindings.shortcuts(target).first()
        {
            format!("{} also returns a floating window.", key.label())
        } else {
            "Use Ctrl, Alt, Super or a function key.".to_owned()
        };
        Some(Self {
            menu,
            index,
            title: item.title.clone(),
            target,
            before,
            change: None,
            display: "Press a shortcut".into(),
            detail,
            conflict: false,
        })
    }

    pub(super) fn summary(&self) -> String {
        format!("{}: {}. {}", self.title, self.display, self.detail)
    }

    fn capture(&mut self, k: &Keystroke, bindings: &Bindings) {
        if k.is_modifier_key() {
            return;
        }
        self.conflict = false;
        self.change = None;
        let Ok(key) = Shortcut::capture(k) else {
            self.display = "Try another shortcut".into();
            self.detail = if k.modifiers == gpui::Modifiers::default()
                || k.modifiers == gpui::Modifiers::shift()
            {
                "Keep typing keys free. Add Ctrl, Alt or Super.".into()
            } else {
                "Use a letter, symbol, navigation or function key.".into()
            };
            return;
        };
        self.display = key.label();
        if self.before.first() == Some(&key) {
            self.detail = "Already the primary shortcut.".into();
            return;
        }
        let owner = bindings.owner(&key);
        let other = match owner {
            Owner::Free => None,
            Owner::Standard(action) | Owner::User(action) if action == self.target => None,
            Owner::User(Binding::Pass) => Some("Currently sent directly to the terminal.".into()),
            Owner::Fixed(name) => Some(format!("Currently used for “{name}”.")),
            Owner::Standard(action) | Owner::User(action) => {
                let name = shortcut_commands()
                    .into_iter()
                    .find(|item| target(item.action) == Some(action))
                    .map(|item| item.title)
                    .unwrap_or_else(|| "another command".into());
                Some(format!("Currently assigned to “{name}”."))
            }
        };
        self.conflict = other.is_some();
        self.detail = other.unwrap_or_else(|| match self.before.first() {
            Some(old) => format!("Replaces {}.", old.label()),
            None => "Press Enter to save.".into(),
        });
        self.change = Some(Change::Assign(key, owner));
    }

    fn clear_or_restore(&mut self, restore: bool, bindings: &Bindings) {
        self.conflict = false;
        if restore {
            let defaults = bindings.available_defaults(self.target);
            self.display = labels(&defaults);
            if self.before == defaults {
                self.change = None;
                self.detail = "Already using the available defaults.".into();
            } else {
                self.change = Some(Change::Restore(defaults));
                self.detail = "Restore defaults that are free to use.".into();
            }
        } else {
            self.display = "No shortcut".into();
            self.detail = match self.before.len() {
                0 => "No shortcut to clear.".into(),
                1 => format!("Remove {} from this command.", self.before[0].label()),
                n => format!("Remove all {n} shortcuts from this command."),
            };
            self.change = (!self.before.is_empty()).then_some(Change::Clear);
        }
    }
}

fn labels(keys: &[Shortcut]) -> String {
    if keys.is_empty() {
        return "No shortcut".into();
    }
    let mut names = keys.iter().take(3).map(Shortcut::label).collect::<Vec<_>>();
    if keys.len() > names.len() {
        names.push(format!("+{}", keys.len() - names.len()));
    }
    names.join("   ·   ")
}

impl View {
    pub(super) fn record_shortcut(&mut self, index: usize, desk: &Workspace) {
        let Some(menu @ (Menu::Commands | Menu::Shortcuts)) = self.menu else {
            return;
        };
        let items = self.items(desk);
        let Some(item) = items.get(index) else { return };
        let Some(recorder) = Recorder::new(menu, index, item, &desk.bindings) else {
            return;
        };
        self.cancel_field_paste();
        self.save_error = None;
        self.recorder = Some(recorder);
        self.menu = Some(Menu::Record);
        self.hover = None;
        self.motion.remove(Key::Menu);
        self.motion.remove(Key::Choice);
    }

    pub(super) fn end_recording(&mut self) {
        let Some(recorder) = self.recorder.take() else {
            return;
        };
        self.menu = Some(recorder.menu);
        self.choice = recorder.index;
        self.hover = None;
        self.save_error = None;
        self.motion.remove(Key::Menu);
        self.motion.remove(Key::Choice);
    }

    pub(super) fn prepare_removal(&mut self, restore: bool, desk: &Workspace) {
        if let Some(recorder) = &mut self.recorder {
            self.save_error = None;
            recorder.clear_or_restore(restore, &desk.bindings);
        }
    }

    pub(super) fn recorder_key(
        &mut self,
        k: &Keystroke,
        desk: &Workspace,
        cx: &mut Context<Workspace>,
    ) {
        if k.modifiers == gpui::Modifiers::default() {
            match k.key.as_str() {
                "escape" => return self.end_recording(),
                "enter" => return self.save_shortcut(cx),
                "backspace" => return self.prepare_removal(false, desk),
                "delete" => return self.prepare_removal(true, desk),
                _ => {}
            }
        }
        if let Some(recorder) = &mut self.recorder {
            self.save_error = None;
            recorder.capture(k, &desk.bindings);
        }
    }

    pub(super) fn save_shortcut(&mut self, cx: &mut Context<Workspace>) {
        let Some(recorder) = &self.recorder else {
            return;
        };
        let Some(change) = recorder.change.clone() else {
            return;
        };
        let target = recorder.target;
        let before = recorder.before.clone();
        self.save_edit(
            move || {
                atomic_update(&Workspace::keys_path(), |text| {
                    change.apply(text, target, &before)
                })
            },
            |this, _, _| this.end_recording(),
            cx,
        );
    }
}

#[cfg(test)]
mod tests;
