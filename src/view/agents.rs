//! Agent controls live in the same focus, input and motion system as the
//! terminal. A draft belongs to a particular pane, never to the current tab.
mod composer;
mod graph;
mod launcher;

use super::*;
use crate::{
    agents::{MAX_WORKERS, Member, Phase, Provider, Setup, Start, Team},
    icons::Icon,
    motion::Pose,
    theme::{Theme, mix},
};
use gpui::FontWeight as W;
use std::{collections::HashMap, path::PathBuf};

#[derive(Default, Clone, Copy, Eq, PartialEq, Debug)]
pub(super) enum Page {
    #[default]
    Open,
    Setup,
    Map(Id),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Page(Page),
    Open(Provider),
    Provider(bool, Provider),
    Count(usize),
    Automated(bool),
    Edits(bool),
    Create,
    Focus(Id),
    Compose(Id),
    Submit(Id),
    Stop(Id),
    Map(Id),
}

#[derive(Default)]
pub(super) struct Ui {
    pub drafts: HashMap<Id, menu::Editor>,
    pub layouts: HashMap<Id, composer::Text>,
    page: Page,
    project: PathBuf,
    available: Vec<Provider>,
    setup: Setup,
    team: Option<Id>,
}

impl Ui {
    fn pages(&self) -> impl Iterator<Item = Page> {
        [Page::Open, Page::Setup]
            .into_iter()
            .chain(self.team.map(Page::Map))
    }

    fn missing(&self) -> Option<Provider> {
        [self.setup.manager, self.setup.worker]
            .into_iter()
            .find(|p| !self.available.contains(p))
    }
}

/// For the control socket.
impl View {
    pub(super) fn agent_reference(&self, hit: Hit) -> String {
        match hit {
            Hit::Page(Page::Open) => "agents:terminal".into(),
            Hit::Page(Page::Setup) => "agents:new-team".into(),
            Hit::Page(Page::Map(_)) => "agents:team-map".into(),
            Hit::Open(provider) => format!("agent:{}", provider.command()),
            Hit::Provider(true, provider) => format!("team:manager/{}", provider.command()),
            Hit::Provider(false, provider) => format!("team:worker/{}", provider.command()),
            Hit::Count(n) => format!("team:count/{n}"),
            Hit::Automated(true) => "team:mode/automated".into(),
            Hit::Automated(false) => "team:mode/cli-tabs".into(),
            Hit::Edits(true) => "team:access/edit".into(),
            Hit::Edits(false) => "team:access/read-only".into(),
            Hit::Create => "team:create".into(),
            Hit::Focus(id) => format!("member:{id}"),
            Hit::Compose(id) => format!("message:{id}"),
            Hit::Submit(id) => format!("send:{id}"),
            Hit::Stop(id) => format!("stop:{id}"),
            Hit::Map(id) => format!("team-map:{id}"),
        }
    }

    pub(super) fn agent_label(&self, hit: Hit, desk: &Workspace) -> String {
        match hit {
            Hit::Page(Page::Open) => "Open CLI".into(),
            Hit::Page(Page::Setup) => "New team".into(),
            Hit::Page(Page::Map(_)) | Hit::Map(_) => "Team map".into(),
            Hit::Open(provider) => format!("Open {}", provider.label()),
            Hit::Provider(true, provider) => format!("Manager: {}", provider.label()),
            Hit::Provider(false, provider) => format!("Workers: {}", provider.label()),
            Hit::Count(n) => format!("Workers: {n}"),
            Hit::Automated(true) => "Mode: Automated".into(),
            Hit::Automated(false) => "Mode: CLI tabs".into(),
            Hit::Edits(true) => "Access: Edit files".into(),
            Hit::Edits(false) => "Access: Read only".into(),
            Hit::Create if self.agents.setup.automated => "Create automated team".into(),
            Hit::Create => "Open terminals".into(),
            Hit::Focus(id) => desk.member(id).map_or_else(String::new, |member| {
                format!("{}: {}", member.title, member.phase.label())
            }),
            Hit::Compose(_) => "Message".into(),
            Hit::Submit(_) => "Send message".into(),
            Hit::Stop(_) => "Stop team".into(),
        }
    }

    pub(super) fn agent_selected(&self, hit: Hit) -> bool {
        let setup = self.agents.setup;
        match hit {
            Hit::Page(page) => self.agents.page == page,
            Hit::Provider(true, provider) => setup.manager == provider,
            Hit::Provider(false, provider) => setup.worker == provider,
            Hit::Count(n) => setup.count == n,
            Hit::Automated(automated) => setup.automated == automated,
            Hit::Edits(edits) => setup.edits == edits,
            _ => false,
        }
    }

    pub(super) fn agent_rows(&self) -> Vec<remote::Row> {
        if self.agents.page != Page::Open {
            return vec![];
        }
        self.agents
            .available
            .iter()
            .enumerate()
            .map(|(i, &provider)| remote::Row {
                reference: self.agent_reference(Hit::Open(provider)),
                label: provider.label().into(),
                detail: String::new(),
                selected: i == self.choice,
            })
            .collect()
    }

    pub(super) fn reveal_agent(&mut self, name: &str) -> bool {
        let mut available = self.agents.available.iter();
        let found = available.position(|p| p.command() == name);
        if self.menu != Some(Menu::Agents) || self.agents.page != Page::Open {
            return false;
        }
        self.choice = found.unwrap_or(self.choice);
        found.is_some()
    }
}

impl View {
    pub(super) fn open_launcher(&mut self, setup: bool, desk: &mut Workspace) {
        let selected = self.selected(desk);
        let manager = desk
            .team(selected)
            .filter(|t| t.setup.automated)
            .map(Team::manager);
        self.agents.team = manager.or_else(|| {
            desk.teams
                .iter()
                .rev()
                .find(|t| t.setup.automated)
                .map(Team::manager)
        });
        self.agents.project = desk.new_directory();
        self.agents.available = Provider::ALL
            .into_iter()
            .filter(|p| p.executable().is_some())
            .collect();
        let preferred = if self.agents.available.contains(&Provider::Codex) {
            Provider::Codex
        } else if self.agents.available.contains(&Provider::Claude) {
            Provider::Claude
        } else {
            Provider::Codex
        };
        self.agents.setup = Setup {
            manager: preferred,
            worker: preferred,
            ..Default::default()
        };
        self.show_menu(Menu::Agents, desk);
        self.agent_page(
            if setup {
                Page::Setup
            } else {
                manager.map_or(Page::Open, Page::Map)
            },
            desk,
        );
    }

    fn agent_page(&mut self, page: Page, desk: &Workspace) {
        self.agents.page = page;
        self.hover = None;
        self.menu_scroll = Default::default();
        self.choice = match page {
            Page::Map(manager) => desk
                .team(manager)
                .and_then(|team| {
                    team.members
                        .iter()
                        .position(|n| n.pane == self.selected(desk))
                })
                .unwrap_or(0),
            _ => 0,
        };
        self.motion.remove(Key::Choice);
    }

    pub(super) fn start_agent(&mut self, start: Start, w: &Window, desk: &mut Workspace) {
        let dir = if self.menu == Some(Menu::Agents) {
            self.agents.project.clone()
        } else {
            desk.new_directory()
        };
        let source = self.selected(desk);
        let link = matches!(start, Start::Interactive(_))
            && (desk.terms[&source].cli.is_some() || desk.member(source).is_some());
        self.hide_menu(desk);
        match desk.start_agent(start, dir, draw::viewport(desk, w)) {
            Ok(new) => {
                if link {
                    desk.agent_parents.insert(new, source);
                }
                self.change_tab(new, desk);
                self.zoomed = false;
                self.reveal_tab = true;
            }
            Err(e) => {
                self.hold = Some(Hold::Unavailable);
                desk.alert = Some(format!("{e:#}"));
            }
        }
    }

    pub(super) fn open_member(
        &mut self,
        id: Id,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        if desk.member(id).is_none() {
            return;
        }
        self.hide_menu(desk);
        if self.single.is_some() {
            return;
        }
        Self::bring_here(id, desk, cx);
        if matches!(self.mode, Mode::Grid(_) | Mode::Lift(..)) {
            self.lift(id, desk, cx);
        } else {
            self.change_tab(id, desk);
        }
    }

    pub(super) fn agent_click(
        &mut self,
        hit: Hit,
        w: &Window,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        match hit {
            Hit::Page(page) => self.agent_page(page, desk),
            Hit::Open(p) => self.start_agent(Start::Interactive(p), w, desk),
            Hit::Provider(manager, provider) => {
                if manager {
                    self.agents.setup.manager = provider;
                } else {
                    self.agents.setup.worker = provider;
                }
                self.choice = usize::from(!manager);
            }
            Hit::Count(n) => {
                self.agents.setup.count = n.clamp(1, MAX_WORKERS);
                self.choice = 2;
            }
            Hit::Automated(value) => {
                self.agents.setup.automated = value;
                self.agents.setup.edits = false;
                self.choice = 3;
            }
            Hit::Edits(value) => {
                self.agents.setup.edits = value;
                self.choice = 4;
            }
            Hit::Create => {
                if let Some(missing) = self.agents.missing() {
                    self.flash(format!("Install {} on PATH first", missing.command()), cx);
                } else {
                    self.start_agent(Start::Team(self.agents.setup), w, desk);
                }
            }
            Hit::Focus(id) => self.open_member(id, desk, cx),
            Hit::Compose(id) | Hit::Submit(id) => {
                if desk.managed_member(id).is_none() {
                    return;
                }
                if self.single.is_none() && self.mode == Mode::Tabs {
                    desk.focus(id);
                }
                if self.selected(desk) != id {
                    return;
                }
                if let Some(t) = desk.terms.get_mut(&id)
                    && t.copy_status().is_some()
                {
                    t.toggle_copy();
                }
                if self.menu != Some(Menu::Message(id)) {
                    self.show_menu(Menu::Message(id), desk);
                }
                if let Hit::Submit(_) = hit {
                    self.send_draft(id, desk, cx);
                }
            }
            Hit::Stop(id) => desk.stop_team(id, cx),
            Hit::Map(id) => {
                if self.single.is_some() {
                    return;
                }
                if let Some(manager) = desk.team(id).map(Team::manager) {
                    self.open_launcher(false, desk);
                    self.agents.team = Some(manager);
                    self.agent_page(Page::Map(manager), desk);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn launcher_key(
        &mut self,
        k: &Keystroke,
        w: &Window,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let key = k.key.as_str();
        if key == "escape" || (key == "g" && k.modifiers.control) {
            self.hide_menu(desk);
            return;
        }
        if key == "tab" || (matches!(key, "left" | "right") && self.agents.page != Page::Setup) {
            let pages: Vec<_> = self.agents.pages().collect();
            let i = pages
                .iter()
                .position(|&page| self.agents.page == page)
                .unwrap_or(0);
            let next = if k.modifiers.shift || key == "left" {
                pages.len() - 1
            } else {
                1
            };
            self.agent_page(pages[(i + next) % pages.len()], desk);
            return;
        }
        let team = self.agents.team.and_then(|id| desk.team(id));
        let count = match self.agents.page {
            Page::Open => self.agents.available.len(),
            Page::Setup => 5 + usize::from(self.agents.setup.automated),
            Page::Map(_) => team.map_or(0, |t| t.members.len()),
        };
        if count == 0 {
            return;
        }
        match key {
            "up" => self.choice = (self.choice + count - 1) % count,
            "down" => self.choice = (self.choice + 1) % count,
            "home" => self.choice = 0,
            "end" => self.choice = count - 1,
            "enter" | "space" | "left" | "right" => {
                let setup = self.agents.setup;
                let action = match self.agents.page {
                    Page::Open => self
                        .agents
                        .available
                        .get(self.choice)
                        .copied()
                        .map(Hit::Open),
                    Page::Setup if key == "enter" && k.modifiers.control => Some(Hit::Create),
                    Page::Setup => match self.choice {
                        0 => Some(Hit::Provider(true, setup.manager.other())),
                        1 => Some(Hit::Provider(false, setup.worker.other())),
                        2 => Some(Hit::Count(if key == "left" {
                            (setup.count + MAX_WORKERS - 2) % MAX_WORKERS + 1
                        } else {
                            setup.count % MAX_WORKERS + 1
                        })),
                        3 => Some(Hit::Automated(!setup.automated)),
                        4 if setup.automated => Some(Hit::Edits(!setup.edits)),
                        _ if key == "enter" || key == "space" => Some(Hit::Create),
                        _ => None,
                    },
                    Page::Map(_) => team
                        .and_then(|t| t.members.get(self.choice))
                        .map(|n| Hit::Focus(n.pane)),
                };
                if let Some(action) = action {
                    self.agent_click(action, w, desk, cx);
                }
            }
            _ => {}
        }
    }
}

fn status(node: &Member, t: Theme) -> u32 {
    match node.phase {
        Phase::Failed => mix(t.text(), t.ansi[1], 0.7),
        Phase::Done => mix(t.text(), t.ansi[2], 0.74),
        phase if phase.active() => t.accent,
        _ => t.secondary(0.56),
    }
}
