//! Teams share the ordinary terminal input path. The map only navigates and inspects.
mod graph;
mod launcher;
mod map;
mod project;
mod tasks;
pub(super) use project::{MIN_HEIGHT, MIN_WIDTH};
use tasks::{Sheet, Tool};

use super::parts::{BUTTON, FIELD, GUTTER, INSET, NOTE, ROW, TEXT, Tone};
use super::*;
use crate::{
    agents::{MAX_WORKERS, Member, Phase, Provider, Setup, Start, Team},
    icons::Icon,
    motion::Pose,
    theme::{Theme, mix},
};
use alacritty_terminal::term::State;
use gpui::FontWeight as W;
use std::path::PathBuf;

pub(super) use graph::{sign, tint};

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
    Tool(Tool),
    Open(Provider),
    /// A row in the builder for a new team. The manager is number 0.
    Member(usize),
    /// Teach every agent on this computer the `acid` command.
    Skill,
    Inventory,
    /// The CLI of the selected member.
    Assign(Provider),
    AddWorker,
    RemoveWorker(usize),
    Automated(bool),
    Edits(bool),
    Worktrees(bool),
    AutoApprove(bool),
    Create,
    Focus(Id),
    Stop(Id),
    Map(Id),
    Feed(Id),
    ChooseWorker(Id),
    ToggleFeed,
    ToggleWorkspace,
    /// One more worker for the team on the map.
    Hire(Provider),
}

/// The controls of the team builder in the order of the arrow keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Member(usize),
    Add,
    Mode,
    Access,
    Worktrees,
    AutoApprove,
    Create,
}

fn spots(setup: &Setup) -> Vec<Spot> {
    let mut spots: Vec<_> = (0..setup.members().len()).map(Spot::Member).collect();
    if setup.workers().len() < MAX_WORKERS {
        spots.push(Spot::Add);
    }
    if setup.can_automate() {
        spots.push(Spot::Mode);
    }
    if setup.automated {
        spots.push(Spot::Access);
    }
    spots.push(Spot::Worktrees);
    if setup.has_codex_workers() {
        spots.push(Spot::AutoApprove);
    }
    spots.push(Spot::Create);
    spots
}

#[derive(Default)]
pub(super) struct Ui {
    page: Page,
    sheet: Option<Sheet>,
    lines: tasks::TaskLines,
    presets: Vec<(String, Setup)>,
    notice: String,
    project: PathBuf,
    available: Vec<Provider>,
    setup: Setup,
    /// The member that the list of CLIs changes.
    member: usize,
    /// Start from the last team instead of the defaults.
    created: bool,
    team: Option<Id>,
    map: map::Map,
    skill: Skill,
    pub(super) hide_workspace: bool,
}

/// Whether agents outside of a team know the `acid` command.
#[derive(Clone, Copy, Default, PartialEq)]
enum Skill {
    #[default]
    Known,
    Offered,
    /// The launcher confirms it until it closes.
    Added,
}

impl Ui {
    fn pages(&self) -> impl Iterator<Item = Page> {
        [Page::Open, Page::Setup]
            .into_iter()
            .chain(self.team.map(Page::Map))
    }

    pub(super) fn on_map(&self) -> bool {
        self.sheet.is_none() && matches!(self.page, Page::Map(_))
    }

    pub(super) fn typing(&self) -> bool {
        self.sheet.is_some()
    }

    fn missing(&self) -> Option<Provider> {
        let mut members = self.setup.members();
        members.find(|p| !self.available.contains(p))
    }
}

/// For the control socket.
impl View {
    pub(super) fn agent_reference(&self, hit: Hit) -> String {
        match hit {
            Hit::Tool(tool) => format!("team:{tool:?}").to_lowercase(),
            Hit::Page(Page::Open) => "agents:terminal".into(),
            Hit::Page(Page::Setup) => "agents:new-team".into(),
            Hit::Page(Page::Map(_)) => "agents:team-map".into(),
            Hit::Open(provider) => format!("agent:{}", provider.command()),
            Hit::Member(n) => format!("team:member/{n}"),
            Hit::Assign(p) => format!("team:assign/{}", p.command()),
            Hit::AddWorker => "team:add-worker".into(),
            Hit::RemoveWorker(n) => format!("team:remove/{n}"),
            Hit::Worktrees(b) => format!("team:worktrees/{b}"),
            Hit::AutoApprove(b) => format!("team:auto-approve/{b}"),
            Hit::Skill => "agents:skill".into(),
            Hit::Inventory => "agents:inventory".into(),
            Hit::Automated(true) => "team:mode/automated".into(),
            Hit::Automated(false) => "team:mode/cli-tabs".into(),
            Hit::Edits(true) => "team:access/edit".into(),
            Hit::Edits(false) => "team:access/read-only".into(),
            Hit::Create => "team:create".into(),
            Hit::Focus(id) => format!("member:{id}"),
            Hit::Feed(id) => format!("feed:{id}"),
            Hit::ChooseWorker(id) => format!("worker:{id}"),
            Hit::ToggleFeed => "team:feed".into(),
            Hit::ToggleWorkspace => "team:workspace".into(),
            Hit::Hire(p) => format!("team:hire/{}", p.command()),
            Hit::Stop(id) => format!("stop:{id}"),
            Hit::Map(id) => format!("team-map:{id}"),
        }
    }

    pub(super) fn agent_label(&self, hit: Hit, desk: &Workspace) -> String {
        match hit {
            Hit::Tool(tool) => format!("{tool:?}"),
            Hit::Page(Page::Open) => "Open CLI".into(),
            Hit::Page(Page::Setup) => "New team".into(),
            Hit::Page(Page::Map(_)) | Hit::Map(_) => "Team map".into(),
            Hit::Open(provider) => format!("Open {}", provider.label()),
            Hit::Member(0) => "Manager".into(),
            Hit::Member(n) => format!("Worker {n}"),
            Hit::Assign(p) => format!("Assign {}", p.label()),
            Hit::AddWorker => "Add worker".into(),
            Hit::RemoveWorker(n) => format!("Remove worker {n}"),
            Hit::Worktrees(_) => "Separate worktrees".into(),
            Hit::AutoApprove(_) => "Auto-approve".into(),
            Hit::Skill => "Install Acid skill".into(),
            Hit::Inventory => "Skills & MCP".into(),
            Hit::Automated(true) => "Mode: Automated".into(),
            Hit::Automated(false) => "Mode: CLI tabs".into(),
            Hit::Edits(true) => "Access: Edit files".into(),
            Hit::Edits(false) => "Access: Read only".into(),
            Hit::Create if self.agents.setup.automated => "Create automated team".into(),
            Hit::Create => "Open terminals".into(),
            Hit::Focus(id) => desk.member(id).map_or_else(String::new, |member| {
                format!("{}: {}", member.title, member.phase.label())
            }),
            Hit::Feed(_) | Hit::ToggleFeed => "Team feed".into(),
            Hit::ChooseWorker(_) => "Choose worker".into(),
            Hit::ToggleWorkspace => "Workspace".into(),
            Hit::Hire(p) => format!("Add {}", p.label()),
            Hit::Stop(_) => "Stop team".into(),
        }
    }

    pub(super) fn agent_selected(&self, hit: Hit) -> bool {
        let setup = self.agents.setup;
        match hit {
            Hit::Page(page) => self.agents.page == page,
            Hit::Member(n) => self.agents.member == n,
            Hit::Assign(p) => setup.member(self.agents.member) == p,
            Hit::Worktrees(b) => setup.worktrees == b,
            Hit::AutoApprove(b) => setup.auto_approve == b,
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
    pub(super) fn open_tasks(&mut self, id: Id, desk: &mut Workspace) {
        if let Some(manager) = desk
            .team(id)
            .or_else(|| desk.teams.last())
            .map(Team::manager)
        {
            self.team_tool(Tool::Tasks(manager), desk);
        } else {
            self.open_launcher(true, desk)
        }
    }
    pub(super) fn open_launcher(&mut self, setup: bool, desk: &mut Workspace) {
        let selected = self.selected(desk);
        let manager = desk.team(selected).map(Team::manager);
        self.agents.team = manager.or_else(|| desk.teams.last().map(Team::manager));
        self.agents.project = desk.new_directory();
        // Remember the roster, but never preselect trust for a new team.
        self.agents.setup.auto_approve = false;
        self.agents.available = desk.providers();
        if !self.agents.created || self.agents.missing().is_some() {
            let first = self.agents.available.first().copied();
            let first = first.unwrap_or(Provider::Codex);
            self.agents.setup = Setup::new(first, &[first; 2]);
        }
        self.agents.member = 0;
        self.agents.skill = if self.agents.available.is_empty() || desk.has_skill() {
            Skill::Known
        } else {
            Skill::Offered
        };
        self.show_menu(Menu::Agents, desk);
        // Whatever was written there is saved by now.
        self.agents.page = Page::Open;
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
        self.agents.sheet = None;
        self.agents.page = page;
        self.agents.available = desk.providers();
        if let Page::Map(manager) = page {
            if desk.managed_member(manager).is_some() {
                self.agents.available.retain(|p| p.managed());
            }
            self.reset_map();
        }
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
        let parent = link.then_some(source);
        match desk.start_agent(start, parent, dir, draw::viewport(desk, w)) {
            Ok(new) => {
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
            Hit::Tool(tool) => self.team_tool(tool, desk),
            Hit::Page(page) => self.agent_page(page, desk),
            Hit::Open(p) => self.start_agent(Start::Interactive(p), w, desk),
            Hit::Inventory => {
                let mut id = self.selected(desk);
                let provider = match self.agents.page {
                    Page::Open => self.agents.available.get(self.choice).copied(),
                    Page::Setup => Some(self.agents.setup.member(self.agents.member)),
                    Page::Map(manager) => {
                        if let Some(m) = desk.team(manager).and_then(|t| t.members.get(self.choice))
                        {
                            id = m.pane;
                        }
                        None
                    }
                };
                self.open_inventory(id, provider, desk);
            }
            Hit::Skill => match desk.install_skill() {
                Ok(()) => self.agents.skill = Skill::Added,
                Err(error) => {
                    desk.alert = Some(error.to_string());
                    self.hide_menu(desk);
                }
            },
            Hit::Member(number) => self.select_spot(Spot::Member(number)),
            Hit::Assign(provider) => {
                let member = self.agents.member;
                self.agents.setup.assign(member, provider);
                self.select_spot(Spot::Member(member));
            }
            Hit::AddWorker => {
                if self.agents.setup.add_worker() {
                    self.select_spot(Spot::Member(self.agents.setup.workers().len()));
                }
            }
            Hit::RemoveWorker(number) => {
                if self.agents.setup.remove_worker(number) {
                    let last = self.agents.setup.workers().len();
                    self.select_spot(Spot::Member(number.min(last)));
                }
            }
            Hit::Automated(value) => {
                self.agents.setup.automated = value;
                self.agents.setup.edits = false;
                self.select_spot(Spot::Mode);
            }
            Hit::Edits(value) => {
                self.agents.setup.edits = value;
                self.select_spot(Spot::Access);
            }
            Hit::Worktrees(value) => {
                self.agents.setup.worktrees = value;
                self.select_spot(Spot::Worktrees);
            }
            Hit::AutoApprove(value) => {
                self.agents.setup.auto_approve = value;
                self.select_spot(Spot::AutoApprove);
            }
            Hit::Create => {
                if let Some(missing) = self.agents.missing() {
                    self.flash(format!("Install {} on PATH first", missing.command()), cx);
                } else {
                    self.agents.created = true;
                    self.start_agent(Start::Team(self.agents.setup), w, desk);
                }
            }
            Hit::Focus(id) => self.open_member(id, desk, cx),
            Hit::Stop(id) => desk.stop_team(id, cx),
            Hit::ToggleWorkspace => self.agents.hide_workspace = !self.agents.hide_workspace,
            Hit::Hire(provider) => self.hire(provider, desk, cx),
            Hit::ToggleFeed => self.toggle_feed(),
            Hit::Map(id) | Hit::Feed(id) | Hit::ChooseWorker(id) => {
                if self.single.is_some() {
                    return;
                }
                if let Some(manager) = desk.team(id).map(Team::manager) {
                    self.open_launcher(false, desk);
                    self.agents.team = Some(manager);
                    self.agent_page(Page::Map(manager), desk);
                    if matches!(hit, Hit::Feed(_)) {
                        self.toggle_feed();
                    } else if matches!(hit, Hit::ChooseWorker(_)) && desk.can_add_worker(manager) {
                        self.choice = desk.team(id).unwrap().members.len();
                    } else if let Some(team) = desk.team(id) {
                        self.choice = team.members.iter().position(|m| m.pane == id).unwrap_or(0);
                    }
                }
            }
        }
        cx.notify();
    }

    fn select_spot(&mut self, spot: Spot) {
        let spots = spots(&self.agents.setup);
        self.choice = spots.iter().position(|&s| s == spot).unwrap_or(0);
        if let Spot::Member(number) = spot {
            self.agents.member = number;
        }
    }

    /// The next CLI on this computer for the selected member.
    fn next_provider(&self, back: bool) -> Option<Provider> {
        let now = self.agents.setup.member(self.agents.member);
        self.other_provider(Some(now), back)
    }

    fn other_provider(&self, now: Option<Provider>, back: bool) -> Option<Provider> {
        let list = &self.agents.available;
        let at = list.iter().position(|&p| Some(p) == now);
        let step = if back { list.len().checked_sub(1)? } else { 1 };
        list.get(at.map_or(0, |i| (i + step) % list.len())).copied()
    }

    /// Enter opens the team from anywhere but the row that adds a worker.
    fn setup_key(&self, k: &Keystroke) -> Option<Hit> {
        let setup = self.agents.setup;
        let spot = *spots(&setup).get(self.choice)?;
        match (k.key.as_str(), spot) {
            ("enter", Spot::Add) if !k.modifiers.control => Some(Hit::AddWorker),
            ("enter", _) => Some(Hit::Create),
            ("left" | "right" | "space", Spot::Member(_)) => {
                self.next_provider(k.key == "left").map(Hit::Assign)
            }
            ("right" | "space", Spot::Add) => Some(Hit::AddWorker),
            ("left" | "right" | "space", Spot::Mode) => Some(Hit::Automated(!setup.automated)),
            ("left" | "right" | "space", Spot::Access) => Some(Hit::Edits(!setup.edits)),
            ("w", _) | ("left" | "right" | "space", Spot::Worktrees) => {
                Some(Hit::Worktrees(!setup.worktrees))
            }
            ("a", _) | ("left" | "right" | "space", Spot::AutoApprove)
                if setup.has_codex_workers() =>
            {
                Some(Hit::AutoApprove(!setup.auto_approve))
            }
            ("space", Spot::Create) => Some(Hit::Create),
            ("backspace" | "delete", Spot::Member(number)) if number > 0 => {
                Some(Hit::RemoveWorker(number))
            }
            ("+" | "=", _) => Some(Hit::AddWorker),
            _ => None,
        }
    }

    pub(super) fn launcher_key(
        &mut self,
        k: &Keystroke,
        w: &Window,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        if let Some(sheet) = self.agents.sheet {
            return self.sheet_key(sheet, k, desk, cx);
        }
        let key = k.key.as_str();
        if key == "p" && self.agents.page == Page::Setup {
            return self.team_tool(Tool::Presets, desk);
        }
        if key == "m" && k.modifiers == gpui::Modifiers::default() {
            return self.agent_click(Hit::Inventory, w, desk, cx);
        }
        if self.agents.on_map() && self.map_key(k, w, desk, cx) {
            return;
        }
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
            Page::Setup => spots(&self.agents.setup).len(),
            Page::Map(manager) => team.map_or(0, |t| {
                t.members.len() + usize::from(desk.can_add_worker(manager))
            }),
        };
        if count == 0 {
            return;
        }
        match key {
            "up" | "down" if self.agents.on_map() => {
                let step = if key == "up" { count - 1 } else { 1 };
                self.choice = (self.choice + step) % count;
                self.scroll_talk(f32::MIN);
            }
            "up" => self.choice = (self.choice + count - 1) % count,
            "down" => self.choice = (self.choice + 1) % count,
            "home" => self.choice = 0,
            "end" => self.choice = count - 1,
            _ => {
                let open = matches!(key, "enter" | "space");
                let action = match self.agents.page {
                    Page::Setup => self.setup_key(k),
                    Page::Open if key == "t" => Some(Hit::Page(Page::Setup)),
                    Page::Open if key == "s" && self.agents.skill == Skill::Offered => {
                        Some(Hit::Skill)
                    }
                    Page::Open if open => {
                        let provider = self.agents.available.get(self.choice);
                        provider.copied().map(Hit::Open)
                    }
                    _ => None,
                };
                if let Some(action) = action {
                    self.agent_click(action, w, desk, cx);
                }
            }
        }
        if self.agents.page == Page::Setup
            && let Some(&Spot::Member(number)) = spots(&self.agents.setup).get(self.choice)
        {
            self.agents.member = number;
        }
    }
}

/// What an agent is doing, whichever way it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Doing {
    Absent,
    Ready,
    Done,
    Working,
    Failed,
    /// Only the user can continue this.
    Waiting,
}

fn doing(desk: &Workspace, id: Id) -> Doing {
    if let Some(member) = desk.batch_status(id) {
        return match member.phase {
            Phase::Done => Doing::Done,
            Phase::Blocked => Doing::Waiting,
            Phase::Failed | Phase::Skipped | Phase::Incomplete => Doing::Failed,
            phase if phase.active() => Doing::Working,
            _ => Doing::Ready,
        };
    }
    let Some(term) = desk.terms.get(&id).filter(|t| t.cli.is_some()) else {
        return Doing::Absent;
    };
    if term.refuses() {
        return Doing::Waiting;
    }
    match term.program.state {
        Some(State::Blocked) => Doing::Waiting,
        Some(State::Working) => Doing::Working,
        Some(State::Done) => Doing::Done,
        Some(State::Error) => Doing::Failed,
        _ => Doing::Ready,
    }
}

/// The same with words.
fn activity(desk: &Workspace, member: &Member) -> (Doing, String) {
    let doing = doing(desk, member.pane);
    let text = if desk.batch_status(member.pane).is_some() {
        if member.detail.is_empty() || !member.phase.active() {
            member.phase.label().into()
        } else {
            member.detail.clone()
        }
    } else if doing == Doing::Absent {
        "Not running".into()
    } else {
        desk.agent_status(member.pane)
    };
    (doing, text)
}

fn status_color(doing: Doing, t: Theme, selected: bool) -> u32 {
    match doing {
        Doing::Absent | Doing::Ready => t.dim(selected),
        Doing::Done => mix(t.text(), t.ansi[2], 0.74),
        Doing::Working => t.accent,
        Doing::Failed => mix(t.text(), t.ansi[1], 0.7),
        Doing::Waiting => mix(t.text(), t.ansi[3], 0.8),
    }
}
