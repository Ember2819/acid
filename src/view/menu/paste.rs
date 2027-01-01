//! Keep a field's pending paste and subsequent keys with that field. A
//! closed dialog can never complete an action in a new one, or in a shell.
use super::*;
use crate::paste::{self, Read};
use gpui::Task;
use std::collections::VecDeque;

enum Edit {
    Key(Keystroke),
    Paste(Read),
}

pub(super) struct Pending {
    _task: Task<()>,
    later: VecDeque<Edit>,
    slow: bool,
}

impl Editor {
    pub(in crate::view) fn draw_paste_status(&self, p: &mut Paint, r: Rect) -> Rect {
        let note = if self.paste_failed {
            "Paste failed"
        } else if self.paste.as_ref().is_some_and(|read| read.slow) {
            "Pasting…"
        } else {
            return r;
        };
        let width = (p.measure(note, 12., W::MEDIUM) + 2.).ceil().min(r.w);
        p.text(
            Rect::new(r.right() - width, r.y, width, r.h),
            note,
            12.,
            W::MEDIUM,
            p.theme.accent,
        );
        Rect::new(r.x, r.y, (r.w - width - 10.).max(0.), r.h)
    }
}

impl View {
    fn field(&mut self) -> Option<&mut Editor> {
        if self.saving.is_some() || self.restoring.is_some() || self.catalog.submitting() {
            return None;
        }
        match self.menu? {
            Menu::Review if self.review.typing() => Some(&mut self.edit),
            Menu::Agents if self.agents.typing() => Some(&mut self.edit),
            Menu::Preferences => self.option_filter(),
            Menu::Inventory if self.inventory.locked() => None,
            Menu::Commands
            | Menu::Shortcuts
            | Menu::Switch
            | Menu::Rename(_)
            | Menu::Layouts
            | Menu::Projects
            | Menu::Sessions
            | Menu::Hub
            | Menu::Inventory
            | Menu::SaveLayout
            | Menu::Find(_)
            | Menu::History => Some(&mut self.edit),
            _ => None,
        }
    }

    pub(in crate::view) fn cancel_field_paste(&mut self) {
        if let Some(field) = self.field() {
            field.paste = None;
            field.paste_failed = false;
        }
    }

    pub(in crate::view) fn menu_key(
        &mut self,
        k: &Keystroke,
        w: &mut Window,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        // Text fields use the same editing operations on both platforms.
        #[cfg(target_os = "macos")]
        let edit_key = (k.modifiers == gpui::Modifiers::command()
            && matches!(k.key.as_str(), "a" | "c" | "v" | "x")
            && self.field().is_some())
        .then(|| Keystroke {
            modifiers: gpui::Modifiers::control(),
            ..k.clone()
        });
        #[cfg(target_os = "macos")]
        let k = edit_key.as_ref().unwrap_or(k);
        if self.restoring.is_some() || self.catalog.submitting() {
            if k.key == "escape" || k.key == "g" && k.modifiers.control {
                self.hide_menu(desk);
            }
            return;
        }
        if let Some(field) = self.field() {
            let paste =
                k.key == "v" && k.modifiers.control && !(k.modifiers.alt || k.modifiers.platform);
            // Select All replaces the entire field, including any delayed
            // paste. Let the user start typing again immediately.
            if k.key == "escape" || (k.modifiers.control && k.key == "a") {
                field.paste = None;
            } else if let Some(pending) = &mut field.paste {
                if pending.later.len() >= 512
                    || (paste
                        && pending
                            .later
                            .iter()
                            .filter(|e| matches!(e, Edit::Paste(_)))
                            .count()
                            >= paste::MAX_PENDING - 1)
                {
                    field.paste = None;
                    field.paste_failed = true;
                } else {
                    pending.later.push_back(if paste {
                        Edit::Paste(cx.read_from_clipboard_async())
                    } else {
                        Edit::Key(k.clone())
                    });
                }
                return;
            } else if paste {
                self.await_paste(cx.read_from_clipboard_async(), VecDeque::new(), w, cx);
                return;
            } else if field.paste_failed && k.key == "enter" {
                return;
            }
            field.paste_failed = false;
        }
        self.apply_menu_key(k, w, desk, cx);
    }

    fn await_paste(
        &mut self,
        read: Read,
        later: VecDeque<Edit>,
        w: &Window,
        cx: &mut Context<Workspace>,
    ) {
        let Some(window) = w.window_handle().downcast::<Self>() else {
            return;
        };
        let menu = self.menu;
        let Some(field) = self.field() else { return };
        field.paste_failed = false;
        let task = cx.spawn(async move |_, cx| {
            let text = paste::receive(
                read,
                |s| clean_label(&s),
                cx,
                |cx| {
                    let _ = window.update(cx, |view, _, cx| {
                        if let Some(pending) = view.field().and_then(|f| f.paste.as_mut()) {
                            pending.slow = true;
                            cx.notify();
                        }
                    });
                },
            )
            .await;
            let _ = window.update(cx, |view, w, cx| {
                let Some(field) = view.field() else { return };
                let Some(mut pending) = field.paste.take() else {
                    return;
                };
                cx.notify();
                let Ok(text) = text else {
                    field.paste_failed = true;
                    return;
                };
                let len = if field.all { 0 } else { field.text.len() };
                if text.is_empty() || len + text.len() > Editor::LIMIT {
                    field.paste_failed = true;
                    return;
                }
                // Text is never a key name, even when it spells "enter".
                let insert = Keystroke {
                    modifiers: Default::default(),
                    key: String::new(),
                    key_char: Some(text),
                };
                view.workspace.clone().update(cx, |desk, cx| {
                    view.apply_menu_key(&insert, w, desk, cx);
                    while let Some(edit) = pending.later.pop_front() {
                        if view.menu != menu || view.field().is_none() {
                            view.repeats.mute();
                            return;
                        }
                        match edit {
                            Edit::Key(key) => view.apply_menu_key(&key, w, desk, cx),
                            Edit::Paste(read) => {
                                view.await_paste(read, pending.later, w, cx);
                                return;
                            }
                        }
                    }
                    if view.menu != menu {
                        view.repeats.mute();
                    }
                });
            });
        });
        field.paste = Some(Pending {
            _task: task,
            later,
            slow: false,
        });
    }
}
