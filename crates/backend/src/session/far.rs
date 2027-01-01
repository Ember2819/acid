//! A session that runs in another process, see [`crate::remote`].
//!
//! Its fields are copies, so everything that only reads them works as usual.
//! What changes something asks the other side, and waits until the result has
//! arrived here. Only the layout is changed on both sides: a tab that is dragged
//! or a pane that gets the focus must not wait for the network.
use super::{Event, Job, Session, Wake};
use crate::{
    agents::Provider,
    layout::{Id, Layout},
    remote::{
        Answer, Ask, Link, News, State, Style, ToServer, Welcome,
        link::{Connected, Place},
    },
    settings::Settings,
    theme::Theme,
};
use anyhow::{Result, bail};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

const PATIENCE: Duration = Duration::from_secs(10);
/// Times on the map of a team go on.
const TICK: Duration = Duration::from_secs(1);

pub struct Far {
    pub link: Link,
    pub welcome: Welcome,
    /// The latest layout that the other side has or will get, and its number.
    sent: (u64, Layout),
    /// Refers to terminals that are still on their way.
    state: Option<Box<State>>,
    alert: Option<String>,
    visible: HashSet<Id>,
    lost: bool,
}

fn style(settings: &Settings, theme: Theme) -> Style {
    Style {
        theme,
        cursor: settings.cursor,
        scrollback: settings.scrollback,
        inherit_directory: settings.inherit_directory,
    }
}

/// Says that this is not the session of the same name on this computer.
fn name(welcome: &Welcome, place: &Place) -> String {
    let display;
    let host = match place {
        Place::Here => "local",
        Place::Ssh(host) => host,
        Place::Tailnet(host) => {
            display = crate::remote::tailnet::label(host);
            display.as_deref().unwrap_or(host)
        }
    };
    format!("{host} · {}", welcome.name)
}

impl Session {
    /// Takes over a connection. Every terminal is there when this returns.
    pub fn remote(connected: Connected, settings: Settings, theme: Theme) -> Result<Self> {
        let welcome = connected.welcome.clone();
        let mut session = Self::new(
            name(&welcome, connected.link.place()),
            welcome.directory.clone(),
            settings,
            theme,
        );
        let (wakes, others) = async_channel::unbounded();
        session.wakes = wakes.clone();
        session.inbox.others = others;
        session.far = Some(Far {
            link: connected.link.clone(),
            welcome,
            sent: Default::default(),
            state: None,
            alert: None,
            visible: HashSet::new(),
            lost: false,
        });
        let hello = ToServer::Hello(style(&session.settings, theme));
        connected.run(hello, session.sender.clone(), wakes);
        session.settle(|session| !session.layout.tabs.is_empty())?;
        Ok(session)
    }

    pub fn far(&self) -> Option<&Far> {
        self.far.as_ref()
    }

    /// The session picker uses the name without the host suffix.
    pub fn session_name(&self) -> &str {
        self.far
            .as_ref()
            .map_or(&self.name, |far| &far.welcome.name)
    }

    /// Handles news until something is here that the other side has already sent.
    fn settle(&mut self, done: impl Fn(&Self) -> bool) -> Result<()> {
        let deadline = Instant::now() + PATIENCE;
        while !done(self) {
            let news = async { self.inbox.others.recv().await.ok() };
            let timer = async {
                smol::Timer::at(deadline).await;
                None
            };
            match smol::block_on(smol::future::or(news, timer)) {
                Some(Wake::Remote(news)) => self.learn(news),
                Some(_) => {}
                None => bail!("The other side does not answer"),
            }
        }
        Ok(())
    }

    pub(super) fn request(&mut self, question: Ask) -> Result<Answer> {
        // The question can be about the layout.
        self.sync();
        let Some(far) = &self.far else {
            bail!("This session has no other side");
        };
        let answer = far.link.ask(question);
        // Everything that the answer refers to was sent before it.
        while let Ok(wake) = self.inbox.others.try_recv() {
            if let Wake::Remote(news) = wake {
                self.learn(news);
            }
        }
        answer
    }

    /// For something that opens a terminal.
    pub(super) fn ask_for_terminal(&mut self, question: Ask) -> Result<Id> {
        let Answer::Id(id) = self.request(question)? else {
            bail!("The other side gave an unexpected answer");
        };
        self.settle(|session| {
            session.terms.contains_key(&id) && session.layout.tab_for(id).is_some()
        })?;
        Ok(id)
    }

    /// Tells the other side what this window did. Call it once per frame.
    pub fn sync(&mut self) {
        let Some(far) = &mut self.far else {
            return;
        };
        if far.lost {
            return;
        }
        if self.layout != far.sent.1 && !self.layout.tabs.is_empty() {
            far.sent = (far.sent.0 + 1, self.layout.clone());
            far.link
                .send(&ToServer::Layout(far.sent.0, self.layout.clone()));
        }
        if self.visible != far.visible {
            far.visible.clone_from(&self.visible);
            let ids = self.visible.iter().copied().collect();
            far.link.send(&ToServer::Visible(ids));
        }
        if self.alert.is_none() && far.alert.take().is_some() {
            far.link.send(&ToServer::Dismiss);
        }
    }

    pub(super) fn send_style(&self) {
        if let Some(far) = &self.far {
            let style = style(&self.settings, self.theme);
            far.link.send(&ToServer::Style(style));
        }
    }

    pub(super) fn learn(&mut self, news: News) {
        let Some(far) = &mut self.far else {
            return;
        };
        match news {
            News::Welcome(welcome) => {
                self.name = name(&welcome, far.link.place());
                self.directory.clone_from(&welcome.directory);
                far.welcome = welcome;
                far.sent = (0, self.layout.clone());
                far.state = None;
                far.visible.clear();
                if std::mem::take(&mut far.lost) {
                    self.alert = None;
                    far.alert = None;
                    self.terms.values_mut().for_each(|term| term.found());
                    self.send_style();
                }
                self.changed();
            }
            News::Terminal(id, mut term) => {
                term.configure(self.settings.terminal_options());
                term.set_theme(self.theme);
                self.terms.insert(id, *term);
                // It could have written something before anyone listened.
                let _ = self.sender.try_send(id);
                self.adopt();
            }
            News::Facts(id, facts) => {
                if self.terms.get_mut(&id).is_some_and(|t| t.learn(*facts)) {
                    self.changed();
                }
            }
            News::State(state) => {
                far.state = Some(state);
                self.adopt();
            }
            News::Mail(mail) => {
                self.control.mail.show(mail);
                self.tick_later();
                self.changed();
            }
            News::Closed(id, interrupted) => {
                self.interrupted |= interrupted;
                far.sent.1.remove(id);
                self.layout.remove(id);
                self.forget(id);
                self.adopt();
            }
            News::Lost => {
                far.lost = true;
                self.terms.values_mut().for_each(|term| term.lose());
                self.alert = Some(format!(
                    "The connection to {} was lost · Trying again",
                    far.link.place().label()
                ));
                self.changed();
            }
            News::Ended => self.emit(Event::Ended),
        }
    }

    fn forget(&mut self, id: Id) {
        self.terms.remove(&id);
        self.visible.remove(&id);
        self.emit(Event::Closed(id));
        self.changed();
    }

    /// Everything reads the terminals of the layout without a second thought,
    /// so a new one waits for all of them.
    fn adopt(&mut self) {
        let Some(far) = &mut self.far else {
            return;
        };
        let known = |state: &mut Box<State>| {
            let ids = state.layout.all();
            state.echo < far.sent.0 || ids.iter().all(|id| self.terms.contains_key(id))
        };
        let Some(state) = far.state.take_if(known) else {
            return;
        };
        if state.echo < far.sent.0 {
            // The other side does not have our latest layout, and answers it.
            return;
        }
        let ids: HashSet<Id> = state.layout.all().into_iter().collect();
        far.sent.1.clone_from(&state.layout);
        self.layout = state.layout;
        self.teams = state.teams;
        self.agent_parents = state.parents.into_iter().collect();
        if state.alert != far.alert {
            far.alert.clone_from(&state.alert);
            self.alert = state.alert;
        }
        // Closed while there was no connection.
        let gone: Vec<_> = self
            .terms
            .keys()
            .filter(|id| !ids.contains(id))
            .copied()
            .collect();
        gone.into_iter().for_each(|id| self.forget(id));
        self.changed();
    }

    fn tick_later(&mut self) {
        if !self.control.ticking && self.control.mail.pending() {
            self.control.ticking = true;
            self.later(TICK, Job::Tick);
        }
    }

    pub(super) fn far_tick(&mut self) {
        if self.map_shown.take() {
            self.changed();
        }
        self.tick_later();
    }

    /// Agents that can be started where the session runs.
    pub fn providers(&self) -> Vec<Provider> {
        match &self.far {
            Some(far) => far.welcome.providers.clone(),
            None => Provider::installed(),
        }
    }

    pub fn has_skill(&self) -> bool {
        match &self.far {
            Some(far) => far.welcome.skill,
            None => crate::control::skill::is_installed(),
        }
    }

    pub fn update_skill_status(&mut self, installed: bool) {
        if let Some(far) = &mut self.far {
            far.welcome.skill = installed;
        }
    }

    pub fn install_skill(&mut self) -> Result<()> {
        if self.far.is_some() {
            self.request(Ask::InstallSkill)?;
            self.update_skill_status(true);
            return Ok(());
        }
        crate::control::skill::install().map(|_| ())
    }

    /// Ends every program, also those on another computer.
    pub fn end(&mut self) {
        self.forget_checkpoint();
        if self.far.is_some() {
            let _ = self.request(Ask::End);
        }
    }

    /// Bind project discovery to a real pane. A remote client supplies an
    /// identifier, never a host path to scan or to modify.
    pub fn inventory_task(
        &self,
        id: Id,
        provider: Provider,
        change: crate::inventory::Change,
    ) -> impl FnOnce() -> Result<crate::inventory::Report> + Send + 'static + use<> {
        let link = self.far.as_ref().map(|far| far.link.clone());
        let context = self.terms.get(&id).map(|term| {
            let active = term.cli == Some(provider);
            let strict_mcp = active
                && provider == Provider::Claude
                && self.team(id).is_some_and(|team| {
                    team.setup.automated && (id == team.manager() || !team.setup.edits)
                });
            crate::inventory::ContextInfo {
                directory: term.cwd.clone(),
                provider,
                joined: active && self.control.joined.contains(&id),
                strict_mcp,
            }
        });
        move || {
            if let Some(link) = link {
                return match link.ask(Ask::Inventory(id, provider, change))? {
                    Answer::Inventory(report) => Ok(*report),
                    _ => bail!("Unexpected response to agent inventory"),
                };
            }
            let Some(context) = context else {
                bail!("This terminal has closed")
            };
            crate::inventory::run(context, change)
        }
    }

    pub fn files(&self) -> Files {
        Files(self.far.as_ref().map(|far| far.link.clone()))
    }
}

/// Reads what is stored where the session runs. This can take a while, so it
/// is made to be sent to another thread.
#[derive(Clone)]
pub struct Files(Option<Link>);

impl Files {
    pub fn review(
        &self,
        id: Id,
        tree: &crate::worktree::Checkout,
        approved: Option<crate::worktree::Selection>,
    ) -> Result<String> {
        match &self.0 {
            None => tree.review(approved),
            Some(link) => match link.ask(Ask::Review(id, approved))? {
                Answer::Diff(diff) => Ok(diff),
                _ => bail!("Unexpected response to review"),
            },
        }
    }
    pub fn sessions(&self) -> Result<Vec<String>> {
        match &self.0 {
            None => Ok(crate::launch::sessions()?),
            Some(link) => match link.ask(Ask::Sessions)? {
                Answer::Names(names) => Ok(names),
                _ => bail!("The other side gave an unexpected answer"),
            },
        }
    }

    pub fn layouts(&self) -> Result<Vec<String>> {
        use crate::blueprint::Blueprint;
        match &self.0 {
            None => Blueprint::names(),
            Some(link) => match link.ask(Ask::Layouts)? {
                Answer::Names(names) => Ok(names),
                _ => bail!("The other side gave an unexpected answer"),
            },
        }
    }

    pub fn layout(&self, name: &str) -> Result<crate::blueprint::Blueprint> {
        use crate::blueprint::Blueprint;
        match &self.0 {
            None => Blueprint::load(name),
            Some(link) => match link.ask(Ask::LoadLayout(name.into()))? {
                Answer::Layout(text) => Blueprint::from_json(&text),
                _ => bail!("The other side gave an unexpected answer"),
            },
        }
    }

    pub fn usage(&self, progress: &crate::usage::Progress) -> Result<crate::usage::Report> {
        match &self.0 {
            None => crate::usage::scan(progress),
            Some(link) => match link.ask(Ask::Usage)? {
                Answer::Usage(report) => Ok(*report),
                _ => bail!("The other side gave an unexpected answer"),
            },
        }
    }
}
