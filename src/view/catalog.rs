//! Sessions and layouts are snapshots. Neither a large /proc nor a slow
//! filesystem should stall the window, including while filtering a list.
use super::*;
use crate::{
    blueprint::Blueprint,
    commands::{Command, filter},
    icons::Icon,
};
use std::rc::Rc;

#[derive(Default)]
pub(super) struct Catalog {
    pub names: Vec<String>,
    pub preview: layout_preview::Preview,
    pub pending: Option<Pending>,
    matches: Option<(String, Rc<Vec<Command>>)>,
}

pub(super) struct Pending {
    _task: gpui::Task<()>,
    pub moves: Vec<menu::Step>,
    pub submit: bool,
}

impl Catalog {
    pub fn submitting(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.submit)
    }

    pub fn items(&mut self, sessions: bool, query: &str, desk: &Workspace) -> Rc<Vec<Command>> {
        if self.pending.is_some() {
            return Rc::default();
        }
        let query = query.trim();
        if let Some((previous, items)) = &self.matches
            && previous == query
        {
            return items.clone();
        }
        // Both the names and the current session are fixed for the life of
        // this picker. Reuse the filtered order while terminals are redrawing.
        let names = self
            .names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                if sessions {
                    let current = !desk.ephemeral && name == &desk.name;
                    Command::new(
                        Action::Session(i),
                        name,
                        if current { "Current" } else { "" },
                        if current { Icon::Check } else { Icon::Sessions },
                    )
                } else {
                    Command::new(Action::ApplyLayout(i), name, "", Icon::Layout)
                }
            })
            .collect();
        let mut matches = filter(names, query);
        if sessions
            && !query.is_empty()
            && crate::launch::validate_name(query).is_ok()
            && !self.names.iter().any(|n| n == query)
        {
            matches.push(Command::new(
                Action::CreateSession,
                format!("New session “{query}”"),
                "",
                Icon::Plus,
            ));
        }
        let matches = Rc::new(matches);
        self.matches = Some((query.to_string(), matches.clone()));
        matches
    }
}

impl View {
    pub(super) fn show_catalog(
        &mut self,
        menu: Menu,
        desk: &Workspace,
        cx: &mut Context<Workspace>,
    ) {
        self.show_menu(menu, desk);
        let window = self.handle;
        let task = cx.spawn(async move |_, cx| {
            let result = smol::unblock(move || {
                if menu == Menu::Sessions {
                    crate::launch::sessions().map_err(anyhow::Error::from)
                } else {
                    Blueprint::names()
                }
            })
            .await;
            let _ = window.update(cx, |this, w, cx| {
                let Some(pending) = this.catalog.pending.take() else {
                    return;
                };
                this.workspace.clone().update(cx, |desk, cx| {
                    match result {
                        Ok(names) => {
                            this.catalog.names = names;
                            // Arrow keys and Enter can arrive before the first
                            // frame. Apply them against the final filtered list.
                            if !pending.moves.is_empty() {
                                let n = this.items(desk).len();
                                for step in pending.moves {
                                    step.apply(&mut this.choice, n);
                                }
                            }
                            if pending.submit {
                                this.accept_menu(w, desk, cx);
                            }
                        }
                        Err(e) => {
                            this.hide_menu(desk);
                            desk.alert = Some(e.to_string());
                        }
                    }
                    cx.notify();
                });
                cx.notify();
            });
        });
        self.catalog.pending = Some(Pending {
            _task: task,
            moves: Vec::new(),
            submit: false,
        });
    }
}
