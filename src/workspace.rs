//! Session ownership stays here, independent of the number of GPUI windows.
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    os::unix::process::ExitStatusExt,
    path::PathBuf,
    process::ExitCode,
    rc::Rc,
    sync::Weak,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use gpui::{AnyWindowHandle, App, AppContext, ClipboardItem, Context, Entity, WindowId};

use crate::{
    bindings::Bindings,
    blueprint::Blueprint,
    launch::Options,
    layout::{Axis, Edge, Id, Layout},
    paint::{Fonts, Metrics},
    previews::Previews,
    settings::Settings,
    terminal::{Size, Terminal},
    theme::Theme,
    viewport::Viewport,
};

mod agents;
mod caption;
mod documents;

pub use documents::Documents;

pub struct Workspace {
    pub layout: Layout,
    pub teams: Vec<crate::agents::Team>,
    pub agent_parents: HashMap<Id, Id>,
    pub terms: HashMap<Id, Terminal>,
    closing: Vec<Weak<()>>,
    pub main: Option<AnyWindowHandle>,
    pub detached: HashMap<Id, AnyWindowHandle>,
    /// Retain the original surface until the compositor has focused the destination.
    pub docking: Option<Id>,
    /// Windows requested but not created yet. `None` is the main window.
    pub opening: HashSet<Option<Id>>,
    /// Whether any window has opened yet.
    pub opened: bool,
    pub session: Option<crate::display::Session>,
    pub fonts: Fonts,
    pub font_size: f32,
    pub theme: Theme,
    pub settings: Settings,
    pub bindings: Bindings,
    pub editing: Option<WindowId>,
    pub name: String,
    // Record the original launch path before a package update can unlink it.
    pub(crate) executable: Option<PathBuf>,
    pub sidebar: bool,
    pub overview_on_open: bool,
    pub alert: Option<String>,
    /// Input for an interrupted terminal must not reach the next window to
    /// receive focus, even if the old window closed with its last shell.
    pub interrupted: bool,
    file_error: Option<String>,
    reload: async_channel::Sender<()>,
    /// A slow background read must never undo a more recent save.
    saved_version: u64,
    pub ephemeral: bool,
    hold_command: bool,
    command_result: Rc<Cell<ExitCode>>,
    pub reduced_motion: bool,
    pub(crate) sender: async_channel::Sender<Id>,
    pub(crate) next_id: Id,
    refresh: HashSet<Id>,
    /// A hidden terminal has a new title, shown with the next refresh.
    renamed: bool,
    pub visible: HashSet<Id>,
    pub previews: Previews,
    directory: PathBuf,
    /// Panes and callers of the control socket.
    pub remote: crate::control::Remote,
}

/// As a shell reports it, with 128 and the signal's number for a killed program.
pub fn exit_code(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

/// Validated input for the very first window. No child can run until GPUI
/// has successfully created the native surface and its renderer.
pub enum Startup {
    Layout(Blueprint),
    Agent(crate::agents::Start),
    Tabs { count: usize, command: Vec<String> },
}

impl Workspace {
    pub fn prepare(
        opts: Options,
        command_result: Rc<Cell<ExitCode>>,
        cx: &mut App,
    ) -> Result<(Entity<Self>, Startup)> {
        let startup = match opts.layout {
            Some(name) => Startup::Layout(Blueprint::load(&name)?),
            None if opts.agent.is_some() => Startup::Agent(opts.agent.unwrap()),
            None => Startup::Tabs {
                count: opts.count,
                command: opts.command,
            },
        };
        let (sender, rx) = async_channel::unbounded();
        let (settings, mut alert) = match Settings::load() {
            Ok(s) => (s, None),
            Err(e) => (Settings::default(), Some(e.to_string())),
        };
        let theme = settings.palette().unwrap_or_else(|e| {
            alert = Some(e.to_string());
            settings.styled(Theme::default())
        });
        let bindings = Bindings::load(&Self::keys_path()).unwrap_or_else(|error| {
            // The first background read reports a config error first, too.
            alert.get_or_insert(error.to_string());
            Bindings::default()
        });
        let (previews, results) = Previews::new()?;
        let (reload, reloads) = async_channel::bounded(1);
        let desk = Self {
            previews,
            bindings,
            layout: Layout::default(),
            teams: Vec::new(),
            agent_parents: HashMap::new(),
            terms: HashMap::new(),
            closing: Vec::new(),
            main: None,
            detached: HashMap::new(),
            docking: None,
            opening: HashSet::new(),
            opened: false,
            session: None,
            theme,
            fonts: Fonts::load(cx, &settings.font),
            name: opts.name,
            executable: std::env::current_exe().ok(),
            font_size: settings.font_size as f32,
            sidebar: settings.vertical_tabs,
            overview_on_open: opts.overview,
            ephemeral: opts.ephemeral,
            hold_command: opts.hold,
            command_result,
            reduced_motion: settings.motion == crate::settings::Motion::Off,
            editing: None,
            reload,
            saved_version: 0,
            settings,
            sender,
            next_id: 1,
            directory: opts.directory,
            remote: Default::default(),
            refresh: HashSet::new(),
            renamed: false,
            visible: HashSet::new(),
            alert: None,
            interrupted: false,
            file_error: alert,
        };
        let workspace = cx.new(|cx: &mut Context<Self>| {
            Previews::listen(results, cx);
            cx.spawn(async move |weak, cx| {
                while let Ok(first) = rx.recv().await {
                    let _ = weak.update(cx, |desk, cx| {
                        let mut repaint = false;
                        for id in std::iter::once(first)
                            .chain(std::iter::from_fn(|| rx.try_recv().ok()).take(512))
                        {
                            repaint |= desk.handle_changes(id, cx);
                        }
                        if repaint && (desk.main.is_some() || !desk.detached.is_empty()) {
                            cx.notify();
                        }
                    });
                    // Let fast writers coalesce while keeping interactive latency low.
                    cx.background_executor()
                        .timer(Duration::from_millis(4))
                        .await;
                }
            })
            .detach();
            cx.on_app_quit(|desk, cx| {
                let jobs: Vec<_> = desk
                    .teams
                    .iter_mut()
                    .filter_map(|t| t.running.take())
                    .collect();
                let mut closing = std::mem::take(&mut desk.closing);
                closing.extend(desk.terms.values_mut().filter_map(Terminal::shutdown));
                let replies = desk.remote.finish();
                let executor = cx.background_executor().clone();
                async move {
                    for job in jobs {
                        job.cancel().await;
                    }
                    // Bound the whole session, regardless of the number of panes.
                    let end = Instant::now() + Duration::from_millis(100);
                    while (closing.iter().any(|reader| reader.strong_count() > 0)
                        || replies.pending())
                        && Instant::now() < end
                    {
                        executor.timer(Duration::from_millis(2)).await;
                    }
                }
            })
            .detach();
            desk.watch_files(reloads, cx);
            desk
        });
        let owner = workspace.clone();
        cx.on_window_closed(move |cx, id| {
            owner.update(cx, |desk, cx| desk.window_closed(id, cx));
        })
        .detach();
        Ok((workspace, startup))
    }

    pub fn start(&mut self, startup: Startup, viewport: Viewport) -> Result<()> {
        match startup {
            Startup::Layout(saved) => {
                let stage = self.stage_layout(saved, viewport, Default::default());
                self.append_layout(stage()?);
            }
            Startup::Agent(agent) => {
                self.start_agent(agent, self.directory.clone(), viewport)?;
            }
            Startup::Tabs { count, command } => {
                crate::resources::batch(count)?;
                let first = self.next_id;
                self.next_id += count as Id;

                // An explicit command can have side effects. Launch it last
                // so failing to create any other tab cannot run it. Reserve
                // the first pane ID for it regardless of spawn order.
                let mut staged = Vec::with_capacity(count);
                let skip = usize::from(!command.is_empty());
                for i in (skip..count).chain(0..skip) {
                    let (args, size) = if i == 0 {
                        (command.as_slice(), viewport.tab())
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
            }
        }
        Ok(())
    }

    /// Windows on different outputs may each have their own scale.
    pub fn metrics(&self, scale: f32) -> Metrics {
        self.fonts
            .metrics(self.font_size, self.settings.line_height, scale)
    }

    pub fn apply(&mut self, settings: Settings, theme: Theme, cx: &App) {
        let theme = settings.styled(theme);
        if self.settings.font != settings.font {
            self.fonts.select(&settings.font, cx);
        }
        if self.settings.font_size != settings.font_size {
            self.font_size = settings.font_size as f32;
        }
        if self.settings.motion != settings.motion {
            self.reduced_motion = settings.motion == crate::settings::Motion::Off;
        }
        if self.settings.vertical_tabs != settings.vertical_tabs {
            self.sidebar = settings.vertical_tabs;
        }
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
    }

    pub fn keys_path() -> PathBuf {
        crate::settings::config_dir().join("keys.toml")
    }

    pub fn message(&self) -> Option<&str> {
        self.alert.as_deref().or(self.file_error.as_deref())
    }

    pub fn dismiss_message(&mut self) -> bool {
        self.alert.take().is_some() || self.file_error.take().is_some()
    }

    /// Read the documents again soon, without waiting for the filesystem here.
    pub fn reload_later(&self) {
        let _ = self.reload.try_send(());
    }

    pub fn saved(&mut self, documents: Documents, cx: &mut Context<Self>) {
        self.saved_version += 1;
        self.adopt(documents, cx);
        // An editor could have replaced either file while the save worker
        // was reading the other one. Reconcile even if that notification
        // has already been consumed by the watcher.
        self.reload_later();
    }

    fn adopt(&mut self, documents: Documents, cx: &mut Context<Self>) {
        // These are independent documents. A typo in either one should keep
        // its last working version without blocking edits to the other.
        let mut error = None;
        match documents.bindings {
            Ok(bindings) if bindings != self.bindings => {
                self.bindings = bindings;
                cx.notify();
            }
            Ok(_) => {}
            Err(e) => error = Some(e.to_string()),
        }
        if self.editing.is_none() {
            match documents.settings {
                Ok((next, theme)) => {
                    if self.settings != next || self.theme != theme {
                        self.apply(next, theme, cx);
                        cx.notify();
                    }
                }
                Err(e) => error = Some(e.to_string()),
            }
        }
        if self.file_error != error {
            self.file_error = error;
            cx.notify();
        }
    }

    fn watch_files(&self, events: async_channel::Receiver<()>, cx: &mut Context<Self>) {
        cx.spawn(async move |weak, cx| {
            loop {
                let Ok(version) = weak.read_with(cx, |desk, _| desk.saved_version) else {
                    break;
                };
                let (watcher, documents) = smol::unblock(Documents::observe).await;
                let current = weak.update(cx, |desk, cx| {
                    // A save may already have adopted newer documents.
                    if desk.saved_version != version {
                        return false;
                    }
                    desk.adopt(documents, cx);
                    true
                });
                match current {
                    Err(_) => break,
                    Ok(false) => continue,
                    Ok(true) => {}
                }

                let reload = async {
                    let _ = events.recv().await;
                };
                smol::future::or(watcher.changed(), reload).await;
                // Coalesce atomic renames, editor backups and rapid saves. The
                // next watch is installed before reading the new documents.
                drop(watcher);
                cx.background_executor()
                    .timer(Duration::from_millis(95))
                    .await;
                while events.try_recv().is_ok() {}
            }
        })
        .detach();
    }

    pub fn new_directory(&mut self) -> PathBuf {
        let mut cwd = self.directory.clone();
        if self.settings.inherit_directory {
            let parent = self.terms.get_mut(&self.layout.focused()).unwrap();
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

    pub fn add(&mut self, split: Option<Axis>, viewport: Viewport) -> Result<Id> {
        let cwd = self.new_directory();
        let id = self.next_id;
        self.next_id += 1;
        let size = if let Some(axis) = split {
            let mut tree = self.layout.current().tree.clone();
            tree.split(self.layout.focused(), id, axis);
            viewport
                .panes(&tree)
                .find(|(pane, _)| *pane == id)
                .unwrap()
                .1
        } else {
            viewport.tab()
        };
        let term = self.spawn(id, cwd, &[], size)?;
        self.terms.insert(id, term);
        match split {
            Some(axis) => self.layout.split(id, axis),
            None => self.layout.new_tab(id),
        }
        Ok(id)
    }

    fn spawn(&self, id: Id, cwd: PathBuf, command: &[String], size: Size) -> Result<Terminal> {
        self.spawn_with(id, cwd, command, &[], size)
    }

    fn spawn_with(
        &self,
        id: Id,
        cwd: PathBuf,
        command: &[String],
        env: &[(String, String)],
        size: Size,
    ) -> Result<Terminal> {
        let (theme, sender) = (self.theme, self.sender.clone());
        let mut term = Terminal::spawn_with(id, cwd, command, env, size, theme, sender)?;
        term.configure(self.settings.terminal_options());
        Ok(term)
    }

    /// Open a pane for a caller outside the window. It takes a share of another
    /// pane's place, or a new tab. The selection stays where it is.
    pub fn open_pane(
        &mut self,
        split: Option<(Id, Edge, f32)>,
        cwd: PathBuf,
        command: &[String],
        env: &[(String, String)],
        viewport: Viewport,
    ) -> Result<Id> {
        let id = self.next_id;
        let size = match split {
            Some((target, edge, share)) => {
                let tab = self.layout.tab_for(target).context("The pane has closed")?;
                let mut tree = self.layout.tabs[tab].tree.clone();
                tree.insert_share(target, id, edge, share);
                viewport
                    .panes(&tree)
                    .find(|(pane, _)| *pane == id)
                    .context("The pane has closed")?
                    .1
            }
            None => viewport.tab(),
        };
        let term = self.spawn_with(id, cwd, command, env, size)?;
        self.next_id += 1;
        self.terms.insert(id, term);
        match split {
            Some((target, edge, share)) => {
                self.layout.insert(target, id, edge, share);
            }
            None => {
                let index = self.layout.index;
                self.layout.new_tab(id);
                self.layout.index = index;
            }
        }
        Ok(id)
    }

    pub fn focus(&mut self, id: Id) {
        self.layout.focus(id);
        // A request to activate a separate window may be declined by the
        // compositor. Its mark stays until that window really has focus.
        if !self.detached.contains_key(&id)
            && let Some(t) = self.terms.get_mut(&id)
        {
            t.activity.acknowledge();
        }
    }

    pub fn close(&mut self, id: Id, cx: &mut Context<Self>) {
        self.remove_agent(id, cx);
        self.remote.closed(id);
        if let Some(mut terminal) = self.terms.remove(&id)
            && let Some(reader) = terminal.shutdown()
        {
            self.closing.retain(|r| r.strong_count() > 0);
            self.closing.push(reader);
        }
        self.previews.remove(id);
        self.layout.remove(id);
        self.docking.take_if(|pending| *pending == id);
        if let Some(win) = self.detached.remove(&id) {
            cx.defer(move |cx| {
                let _ = win.update(cx, |_, w, _| w.remove_window());
            });
        }
        if self.terms.is_empty() {
            self.quit(cx);
        }
        cx.notify();
    }

    pub fn quit(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.end();
        }
        cx.quit();
    }

    /// Resume only the mailboxes that changed while there were no windows.
    pub fn attach_ui(&mut self) {
        for (&id, term) in &mut self.terms {
            if term.attach_ui() {
                let _ = self.sender.try_send(id);
            }
        }
    }

    fn window_closed(&mut self, id: WindowId, cx: &mut Context<Self>) {
        // A startup failure removes its unfinished window before the open
        // task reports the error. Let the launcher set the exit status.
        if !self.opened {
            return;
        }
        if self.main.is_some_and(|h| h.window_id() == id) {
            self.main = None;
            self.docking = None;
            self.visible.clear();
            self.previews.begin();
            if let Some(tab) = self.layout.tabs.get(self.layout.index)
                && !self.detached.contains_key(&tab.active)
                && let Some(t) = self.terms.get_mut(&tab.active)
            {
                t.focus(false);
            }
        }
        self.detached.retain(|pane, handle| {
            let closed = handle.window_id() == id;
            if closed && let Some(t) = self.terms.get_mut(pane) {
                t.focus(false);
            }
            !closed
        });
        self.docking = self.docking.filter(|id| self.detached.contains_key(id));
        if self.main.is_none() && self.detached.is_empty() && self.opening.is_empty() {
            if self.ephemeral {
                self.quit(cx);
            } else if let Some(session) = &self.session {
                for t in self.terms.values() {
                    t.detach_ui();
                }
                session.last_window_closed(cx);
            }
        }
        if self.editing == Some(id) {
            self.editing = None;
            self.reload_later();
        }
        cx.notify();
    }

    /// Returns whether an open window may look different.
    fn handle_changes(&mut self, id: Id, cx: &mut Context<Self>) -> bool {
        let Some(term) = self.terms.get_mut(&id) else {
            return false;
        };
        let changes = term.take_changes();
        let mut launch_error = false;
        let waiting = !changes.exit
            && term.start_cli_if_ready().unwrap_or_else(|error| {
                self.alert = Some(error.to_string());
                launch_error = true;
                false
            });
        // Only the program a session was started for decides its exit status.
        let launched = self.remote.launched(id);
        let custom_command = term.custom_command && launched.is_none();
        let interrupted = changes.exit && term.interrupted_input();
        let command_status = term.exited.filter(|_| custom_command);
        if changes.exit {
            self.remote.exited(id, term.exited);
        }
        let visible = self.visible.contains(&id) || self.detached.contains_key(&id);
        let mut repaint = changes.bell && term.activity.ring() || launch_error;
        if let Some(title) = changes.title
            && !term.is_transcript()
            && title != term.title
        {
            term.title = title;
            if visible {
                repaint = true;
            } else {
                self.renamed = true;
                self.refresh_later(id, cx);
            }
        }
        if self.main.is_some() || self.detached.contains_key(&id) {
            if let Some(text) = changes.clipboard {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            if let Some(text) = changes.primary {
                cx.write_to_primary(ClipboardItem::new_string(text));
            }
        }
        if changes.exit {
            if launched.is_some_and(|keep_open| keep_open) {
                return true;
            }
            if let Some(status) = command_status {
                self.command_result
                    .set(ExitCode::from(exit_code(status) as u8));
                if self.hold_command {
                    return true;
                }
            } else if custom_command {
                // A terminal I/O error can end a pane without a wait status.
                // A caller must never mistake a lost command for success.
                self.command_result.set(ExitCode::FAILURE);
            }
            self.interrupted |= interrupted;
            self.close(id, cx);
            return true;
        }
        if waiting || changes.output {
            self.refresh_later(id, cx);
        }
        if changes.output {
            if self.previews.visible(id) {
                self.invalidate_preview(id, cx);
            }
            repaint |= visible;
        }
        repaint
    }

    /// Follow a busy terminal's process and preview. Until then only a visible
    /// terminal, whose screen is read for each frame, reports more output.
    fn refresh_later(&mut self, id: Id, cx: &mut Context<Self>) {
        let needs_timer = self.refresh.is_empty();
        self.refresh.insert(id);
        if !needs_timer {
            return;
        }
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(115))
                .await;
            let _ = weak.update(cx, |desk, cx| {
                let mut changed = std::mem::take(&mut desk.renamed);
                for id in std::mem::take(&mut desk.refresh) {
                    if let Some(t) = desk.terms.get_mut(&id) {
                        t.watch_output();
                        changed |= t.refresh_process();
                        match t.start_cli_if_ready() {
                            Ok(true) => desk.refresh_later(id, cx),
                            Ok(false) => {}
                            Err(error) => {
                                desk.alert = Some(error.to_string());
                                changed = true;
                            }
                        }
                    }
                    if desk.main.is_some() && desk.terms.len() > 1 && desk.previews.should_warm(id)
                    {
                        desk.warm_preview(id);
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
