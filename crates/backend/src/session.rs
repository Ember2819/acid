//! A session: its terminals and their layout, the agents in them, and what
//! they write to each other. It has no window and needs none.
//!
//! An embedded window or [`crate::remote::serve`] passes each wake from
//! [`Inbox::wait`] to [`Session::next`]. The session returns [`Event`]s
//! describing what to display or forget.
mod agents;
pub mod automation;
mod control;
mod far;
pub mod recovery;
mod restore;

pub use control::{Control, short_time};
pub use far::{Far, Files};
pub use restore::Restored;

use crate::{
    agents::Team,
    control::server::Incoming,
    layout::{Axis, Id, Layout},
    remote::{Answer, Ask, ToServer},
    settings::Settings,
    terminal::{Size, Terminal},
    theme::Theme,
};
use anyhow::Result;
use async_channel::{Receiver, Sender};
use std::{
    collections::{HashMap, HashSet},
    os::unix::process::ExitStatusExt,
    path::PathBuf,
    sync::Weak,
    time::{Duration, Instant},
};

/// Let fast writers coalesce while keeping interactive latency low.
const PAUSE: Duration = Duration::from_millis(4);
const REFRESH: Duration = Duration::from_millis(115);
/// The most that is handled before the owner can show it.
const BATCH: usize = 512;

/// What the owner of a session should know. Each of them is only about looks,
/// so a session that nobody watches can drop them.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Something that every window shows, such as a name or a task.
    Changed,
    Output(Id),
    Title(Id),
    /// A program copied something.
    Clipboard(Id, String),
    Primary(Id, String),
    /// These have paused, or were at it for a while.
    Refreshed(Vec<Id>),
    Exited(Id, Option<std::process::ExitStatus>),
    Closed(Id),
    /// The last terminal has closed.
    Ended,
}

/// Something that happened outside of the session.
pub enum Wake {
    Warning(String),
    Terminal(Id),
    Call(Incoming),
    /// The task runner of a team, unless that has started over since.
    Team {
        manager: Id,
        generation: u64,
        event: crate::agents::Event,
    },
    /// From the other side of a session that runs in another process.
    Remote(crate::remote::News),
    /// A job is due, or there is a new one.
    Timer,
}

enum Job {
    Checkpoint,
    /// Look at the processes of terminals that wrote something.
    Refresh,
    /// Deliver messages and answer whoever waits.
    Tick,
    Submit(control::Submission),
}

/// Where the news for a session arrive. Cheap to clone and to wait for.
#[derive(Clone)]
pub struct Inbox {
    terminals: Receiver<Id>,
    others: Receiver<Wake>,
}

impl Inbox {
    /// `until` is when the next job of the session is due.
    pub async fn wait(&self, until: Option<Instant>) -> Option<Wake> {
        let timer = async {
            match until {
                Some(time) => {
                    smol::Timer::at(time).await;
                }
                None => std::future::pending().await,
            }
            Some(Wake::Timer)
        };
        let terminal = async { self.terminals.recv().await.ok().map(Wake::Terminal) };
        let other = async { self.others.recv().await.ok() };
        smol::future::or(terminal, smol::future::or(other, timer)).await
    }

    fn more(&self) -> Option<Wake> {
        let terminal = || self.terminals.try_recv().ok().map(Wake::Terminal);
        terminal().or_else(|| self.others.try_recv().ok())
    }

    pub async fn pause(&self) {
        smol::Timer::after(PAUSE).await;
    }
}

pub struct Session {
    pub layout: Layout,
    pub teams: Vec<Team>,
    /// Agents that were opened from another one.
    pub agent_parents: HashMap<Id, Id>,
    pub control: Control,
    pub terms: HashMap<Id, Terminal>,
    pub name: String,
    pub directory: PathBuf,
    pub settings: Settings,
    pub theme: Theme,
    /// A problem that the user should know about.
    pub alert: Option<String>,
    /// Terminals on the screen.
    pub visible: HashSet<Id>,
    /// The map of a team is open, so times on it have to go on.
    pub map_shown: std::cell::Cell<bool>,
    /// Input for an interrupted terminal must not reach the next window to
    /// receive focus, even if the old window closed with its last shell.
    pub interrupted: bool,
    /// Keep the output of the command that the session was started for.
    pub hold_command: bool,
    /// How that command ended.
    pub result: Option<u8>,
    // Record the original launch path before a package update can unlink it.
    pub executable: Option<PathBuf>,
    pub next_id: Id,
    sender: Sender<Id>,
    wakes: Sender<Wake>,
    inbox: Inbox,
    jobs: Vec<(Instant, Job)>,
    refresh: HashSet<Id>,
    closing: Vec<Weak<()>>,
    closed_tabs: std::collections::VecDeque<(PathBuf, String)>,
    pub notifications: bool,
    pub cleanup: bool,
    events: Vec<Event>,
    far: Option<Far>,
    checkpoint: Option<recovery::Checkpoint>,
    monitor: automation::Monitor,
}

impl Session {
    pub fn new(name: String, directory: PathBuf, settings: Settings, theme: Theme) -> Self {
        let (sender, terminals) = async_channel::unbounded();
        let (wakes, others) = async_channel::bounded(256);
        Self {
            layout: Layout::default(),
            teams: vec![],
            agent_parents: HashMap::new(),
            control: Control::default(),
            terms: HashMap::new(),
            name,
            directory,
            settings,
            theme,
            alert: None,
            visible: HashSet::new(),
            map_shown: Default::default(),
            interrupted: false,
            hold_command: false,
            result: None,
            executable: std::env::current_exe().ok(),
            next_id: 1,
            sender,
            wakes,
            inbox: Inbox { terminals, others },
            jobs: vec![],
            refresh: HashSet::new(),
            closing: vec![],
            closed_tabs: Default::default(),
            notifications: false,
            cleanup: false,
            events: vec![],
            far: None,
            checkpoint: None,
            monitor: Default::default(),
        }
    }

    pub fn inbox(&self) -> Inbox {
        self.inbox.clone()
    }

    /// When to call [`Self::next`] again even if nothing happens.
    pub fn due(&self) -> Option<Instant> {
        self.jobs.iter().map(|(time, _)| *time).min()
    }

    /// Takes care of what happened, and of everything else that is waiting.
    pub fn next(&mut self, first: Wake) {
        // Do not dequeue the first message of the next batch. It can be a
        // terminal's only wake, or the snapshot for a newly opened pane.
        let mut first = Some(first);
        for _ in 0..BATCH {
            match first.take().or_else(|| self.inbox.more()) {
                Some(Wake::Terminal(id)) => self.terminal_changed(id),
                Some(Wake::Call(incoming)) => {
                    self.handle_call(incoming);
                    self.changed();
                }
                Some(Wake::Team {
                    manager,
                    generation,
                    event,
                }) => self.team_event(manager, generation, event),
                Some(Wake::Remote(news)) => self.learn(news),
                Some(Wake::Warning(msg)) => {
                    self.alert = Some(msg);
                    self.changed();
                }
                Some(Wake::Timer) => {}
                None => break,
            }
        }
        let now = Instant::now();
        while let Some(i) = self.jobs.iter().position(|(time, _)| *time <= now) {
            match self.jobs.remove(i).1 {
                Job::Checkpoint => self.checkpoint(),
                Job::Refresh => self.refresh_all(),
                Job::Tick => self.tick(),
                Job::Submit(submission) => self.submit(submission),
            }
        }
        self.update_activity();
    }

    fn later(&mut self, pause: Duration, job: Job) {
        self.jobs.push((Instant::now() + pause, job));
        // Whoever waits for the next job does not know about this one. If the
        // channel is full, the wait is over anyway.
        let _ = self.wakes.try_send(Wake::Timer);
    }

    fn emit(&mut self, event: Event) {
        if event != Event::Changed || self.events.last() != Some(&Event::Changed) {
            self.events.push(event);
        }
    }

    fn changed(&mut self) {
        self.emit(Event::Changed);
    }

    /// In the order in which they happened.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// Opens the first tabs. An explicit command can have side effects. Launch
    /// it last so failing to create any other tab cannot run it. Reserve the
    /// first pane ID for it regardless of spawn order.
    pub fn open_tabs(&mut self, count: usize, command: &[String], size: Size) -> Result<()> {
        crate::resources::batch(count)?;
        let first = self.next_id;
        self.next_id += count as Id;
        let mut staged = Vec::with_capacity(count);
        let skip = usize::from(!command.is_empty());
        for i in (skip..count).chain(0..skip) {
            let (args, size) = if i == 0 {
                (command, size)
            } else {
                // Hidden tabs don't need a full monitor's worth of cells.
                (&[][..], Size::default())
            };
            let id = first + i as Id;
            let term = self.spawn(id, self.directory.clone(), args, size)?;
            staged.push((id, term));
        }
        self.terms.extend(staged);
        for id in first..self.next_id {
            self.layout.new_tab(id);
        }
        self.layout.index = 0;
        Ok(())
    }

    /// The colors and options of every terminal.
    pub fn restyle(&mut self, settings: Settings, theme: Theme) {
        for t in self.terms.values_mut() {
            if self.theme != theme {
                t.set_theme(theme);
            }
            if self.settings.cursor != settings.cursor
                || self.settings.scrollback != settings.scrollback
            {
                t.configure(settings.terminal_options());
            }
        }
        self.theme = theme;
        self.settings = settings;
        self.send_style();
    }

    pub fn new_directory(&mut self) -> PathBuf {
        if self.far.is_some() {
            return match self.request(Ask::Directory) {
                Ok(Answer::Directory(directory)) => directory,
                _ => self.directory.clone(),
            };
        }
        let mut cwd = self.directory.clone();
        if self.settings.inherit_directory
            && let Some(parent) = self.terms.get_mut(&self.layout.focused())
        {
            parent.refresh_process();
            if parent.cwd.is_dir() {
                cwd = parent.cwd.clone();
            }
        }
        if !cwd.is_dir() {
            cwd = std::env::home_dir().unwrap_or_else(|| "/".into());
        }
        cwd
    }

    pub fn add(&mut self, split: Option<Axis>, size: Size) -> Result<Id> {
        if self.far.is_some() {
            return self.ask_for_terminal(Ask::Add(split, size));
        }
        let cwd = self.new_directory();
        let id = self.next_id;
        let term = self.spawn(id, cwd, &[], size)?;
        self.next_id += 1;
        self.terms.insert(id, term);
        match split {
            Some(axis) => self.layout.split(id, axis),
            None => self.layout.new_tab(id),
        }
        Ok(id)
    }

    fn spawn(&self, id: Id, cwd: PathBuf, command: &[String], size: Size) -> Result<Terminal> {
        self.spawn_in(id, cwd, command, None, size)
    }

    fn spawn_in(
        &self,
        id: Id,
        cwd: PathBuf,
        command: &[String],
        path: Option<String>,
        size: Size,
    ) -> Result<Terminal> {
        let env: Vec<_> = path.map(|path| ("PATH".into(), path)).into_iter().collect();
        self.spawn_with(id, cwd, command, &env, size)
    }

    pub fn spawn_with(
        &self,
        id: Id,
        cwd: PathBuf,
        command: &[String],
        env: &[(String, String)],
        size: Size,
    ) -> Result<Terminal> {
        let sender = self.sender.clone();
        let mut term = Terminal::spawn_in(id, cwd, command, env, size, self.theme, sender)?;
        term.configure(self.settings.terminal_options());
        Ok(term)
    }

    pub fn reopen(&mut self, size: Size) -> Result<Id> {
        if self.far.is_some() {
            return self.ask_for_terminal(Ask::Reopen(size));
        }
        let Some((dir, name)) = self.closed_tabs.back().cloned() else {
            anyhow::bail!("No recently closed terminal")
        };
        let id = self.next_id;
        let term = self.spawn(id, dir, &[], size)?;
        self.closed_tabs.pop_back();
        self.next_id += 1;
        self.terms.insert(id, term);
        self.layout.new_tab(id);
        self.layout.tabs.last_mut().unwrap().name = name;
        self.changed();
        Ok(id)
    }

    pub fn close(&mut self, id: Id) {
        if let Some(far) = &self.far {
            // It goes once its program has.
            far.link.send(&ToServer::Close(id));
            return;
        }
        let checkout = self.member(id).and_then(|m| m.checkout.clone());
        let cleanup = self.cleanup && !self.team(id).is_some_and(|t| t.running.is_some());
        if let Some(t) = self.terms.get(&id) {
            let name = self
                .layout
                .tab_for(id)
                .map(|i| self.layout.tabs[i].name.clone())
                .unwrap_or_default();
            let dir = if cleanup && let Some(tree) = &checkout {
                tree.root.clone()
            } else {
                t.cwd.clone()
            };
            if self.closed_tabs.len() == 16 {
                self.closed_tabs.pop_front();
            }
            self.closed_tabs.push_back((dir, name));
            self.agent_left(id);
        }
        self.remove_agent(id);
        self.terminal_closed(id);
        if let Some(mut terminal) = self.terms.remove(&id)
            && let Some(reader) = terminal.shutdown()
        {
            self.closing.retain(|r| r.strong_count() > 0);
            self.closing.push(reader);
        }
        if cleanup
            && let Some(tree) = checkout
            && !self.terms.values().any(|t| t.cwd.starts_with(&tree.path))
        {
            smol::spawn(async move {
                let _ = smol::unblock(move || tree.cleanup()).await;
            })
            .detach();
        }
        self.visible.remove(&id);
        self.layout.remove(id);
        self.emit(Event::Closed(id));
        if self.terms.is_empty() {
            self.forget_checkpoint();
            self.emit(Event::Ended);
        }
        self.changed();
    }

    /// Ends every program. Interactive shells get a moment to save their
    /// history, all of them together.
    pub fn shutdown(&mut self) -> impl Future<Output = ()> + use<> {
        let jobs: Vec<_> = self
            .teams
            .iter_mut()
            .filter_map(|t| t.running.take())
            .collect();
        let mut closing = std::mem::take(&mut self.closing);
        closing.extend(self.terms.values_mut().filter_map(Terminal::shutdown));
        async move {
            for job in jobs {
                job.cancel().await;
            }
            // Bound the whole session, regardless of the number of panes.
            let end = Instant::now() + Duration::from_millis(100);
            while closing.iter().any(|reader| reader.strong_count() > 0) && Instant::now() < end {
                smol::Timer::after(Duration::from_millis(2)).await;
            }
        }
    }

    /// Resume only the mailboxes that changed while there were no windows.
    pub fn attach_ui(&mut self) {
        for (&id, term) in &mut self.terms {
            if term.attach_ui() {
                let _ = self.sender.try_send(id);
            }
        }
    }

    pub fn detach_ui(&mut self) {
        self.visible.clear();
        self.terms.values().for_each(Terminal::detach_ui);
    }

    fn terminal_changed(&mut self, id: Id) {
        let Some(term) = self.terms.get_mut(&id) else {
            return;
        };
        let mut changes = term.take_changes();
        if term.is_mirror() {
            // The same output, but only the other side knows what it means.
            changes = crate::terminal::Changes {
                output: changes.output,
                clipboard: changes.clipboard,
                primary: changes.primary,
                ..Default::default()
            };
        }
        let mut launch_error = false;
        let waiting = !changes.exit
            && term.start_cli_if_ready().unwrap_or_else(|error| {
                self.alert = Some(error.to_string());
                launch_error = true;
                false
            });
        // Only the startup command (always pane 1) determines the session status.
        let (custom_command, hold) = (id == 1 && term.custom_command, term.hold);
        let interrupted = changes.exit && term.interrupted_input();
        let command_status = term.exited.filter(|_| custom_command);
        if changes.bell && term.activity.ring() || launch_error {
            self.events.push(Event::Changed);
        }
        if let Some(title) = changes.title
            && title != term.title
        {
            term.title = title;
            self.events.push(Event::Title(id));
        }
        if let Some(text) = changes.clipboard {
            self.events.push(Event::Clipboard(id, text));
        }
        if let Some(text) = changes.primary {
            self.events.push(Event::Primary(id, text));
        }
        if changes.exit {
            self.events.push(Event::Exited(id, term.exited));
            if hold {
                self.agent_left(id);
                return self.changed();
            }
            if let Some(status) = command_status {
                let code = status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
                self.result = Some(code as u8);
                if self.hold_command {
                    return self.changed();
                }
            } else if custom_command {
                // A terminal I/O error can end a pane without a wait status.
                // A caller must never mistake a lost command for success.
                self.result = Some(1);
            }
            self.interrupted |= interrupted;
            return self.close(id);
        }
        if changes.program && self.program_changed(id) {
            self.changed();
        }
        if waiting || changes.output {
            self.refresh_later(id);
        }
        if changes.output {
            self.events.push(Event::Output(id));
        }
    }

    /// Follow a busy terminal's process and preview. Until then only a visible
    /// terminal, whose screen is read for each frame, reports more output.
    pub fn refresh_later(&mut self, id: Id) {
        let needs_timer = self.refresh.is_empty();
        self.refresh.insert(id);
        if needs_timer {
            self.later(REFRESH, Job::Refresh);
        }
    }

    fn refresh_all(&mut self) {
        let mut changed = false;
        let ids: Vec<Id> = std::mem::take(&mut self.refresh).into_iter().collect();
        for &id in &ids {
            if let Some(t) = self.terms.get_mut(&id) {
                t.watch_output();
                changed |= t.refresh_process();
                if t.take_left() {
                    self.agent_left(id);
                }
            }
            if let Some(t) = self.terms.get_mut(&id) {
                match t.start_cli_if_ready() {
                    Ok(true) => self.refresh_later(id),
                    Ok(false) => {}
                    Err(error) => {
                        self.alert = Some(error.to_string());
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.changed();
        }
        self.emit(Event::Refreshed(ids));
    }
}
