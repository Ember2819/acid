//! What the windows of a session share. The session itself is in the backend,
//! and `Workspace` lends out its fields, so a view reads both in one place.
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    ops::{Deref, DerefMut},
    path::PathBuf,
    process::ExitCode,
    rc::Rc,
    time::Duration,
};

use anyhow::{Context as _, Result};
use gpui::{AnyWindowHandle, App, AppContext, ClipboardItem, Context, Entity, WindowId};
use std::os::unix::process::ExitStatusExt;

use backend::{
    remote::link::Connected,
    session::{Event, Session},
};

use crate::{
    agents::{Provider, Start},
    bindings::Bindings,
    blueprint::Blueprint,
    launch::Options,
    layout::{Axis, Edge, Id},
    paint::{Fonts, Metrics},
    previews::Previews,
    settings::Settings,
    theme::Theme,
    viewport::Viewport,
};

mod caption;
mod documents;

pub use backend::session::short_time;
pub use documents::Documents;

pub fn exit_code(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

pub struct Workspace {
    pub remote: crate::control::Remote,
    pub backend: Session,
    pub main: Option<AnyWindowHandle>,
    pub detached: HashMap<Id, AnyWindowHandle>,
    /// Retain the original surface until the compositor has focused the destination.
    pub docking: Option<Id>,
    /// Windows requested but not created yet. `None` is the main window.
    pub opening: HashSet<Option<Id>>,
    /// Whether any window has opened yet.
    pub opened: bool,
    pub session: Option<crate::display::Session>,
    pub indicator: Option<crate::display::Indicator>,
    pub fonts: Fonts,
    pub font_size: f32,
    pub bindings: Bindings,
    pub editing: Option<WindowId>,
    pub sidebar: bool,
    pub overview_on_open: bool,
    pub welcome: bool,
    file_error: Option<String>,
    reload: async_channel::Sender<()>,
    /// A slow background read must never undo a more recent save.
    saved_version: u64,
    pub ephemeral: bool,
    resume: bool,
    first_focus: Option<Id>,
    command_result: Rc<Cell<ExitCode>>,
    pub reduced_motion: bool,
    /// A hidden terminal has a new title, shown with the next refresh.
    renamed: bool,
    pub previews: Previews,
}

impl Deref for Workspace {
    type Target = Session;

    fn deref(&self) -> &Session {
        &self.backend
    }
}

impl DerefMut for Workspace {
    fn deref_mut(&mut self) -> &mut Session {
        &mut self.backend
    }
}

/// Validated input for the very first window. No child can run until GPUI
/// has successfully created the native surface and its renderer.
pub enum Startup {
    Layout(Blueprint),
    Agent(crate::agents::Start),
    Tabs {
        count: usize,
        command: Vec<String>,
    },
    /// The session runs in another process, and has its terminals.
    Attached,
}

impl Workspace {
    pub fn prepare(
        opts: Options,
        far: Option<Connected>,
        command_result: Rc<Cell<ExitCode>>,
        cx: &mut App,
    ) -> Result<(Entity<Self>, Startup)> {
        let startup = match opts.layout {
            Some(name) => Startup::Layout(Blueprint::load(&name)?),
            None if far.is_some() => Startup::Attached,
            None if opts.agent.is_some() => Startup::Agent(opts.agent.unwrap()),
            None => Startup::Tabs {
                count: opts.count,
                command: opts.command,
            },
        };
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
        let (fonts, font_size) = (Fonts::load(cx, &settings.font), settings.font_size as f32);
        let (sidebar, reduced_motion) = (
            settings.vertical_tabs,
            settings.motion == crate::settings::Motion::Off,
        );
        let mut backend = match far {
            Some(far) => Session::remote(far, settings, theme)?,
            None => Session::new(opts.name, opts.directory, settings, theme),
        };
        backend.hold_command = opts.hold;
        let mut desk = Self {
            remote: Default::default(),
            backend,
            previews,
            bindings,
            main: None,
            detached: HashMap::new(),
            docking: None,
            opening: HashSet::new(),
            opened: false,
            session: None,
            indicator: None,
            fonts,
            font_size,
            sidebar,
            overview_on_open: opts.overview,
            welcome: false,
            ephemeral: opts.ephemeral,
            resume: opts.resume,
            first_focus: opts.focus,
            command_result,
            reduced_motion,
            editing: None,
            reload,
            saved_version: 0,
            renamed: false,
            file_error: alert,
        };
        let workspace = cx.new(|cx: &mut Context<Self>| {
            Previews::listen(results, cx);
            let inbox = desk.backend.inbox();
            cx.spawn(async move |weak, cx| {
                while let Ok(due) = weak.read_with(cx, |desk, _| desk.backend.due()) {
                    let Some(wake) = inbox.wait(due).await else {
                        break;
                    };
                    let _ = weak.update(cx, |desk, cx| {
                        desk.backend.next(wake);
                        desk.follow(cx);
                        desk.backend.sync();
                    });
                    inbox.pause().await;
                }
            })
            .detach();
            cx.on_app_quit(|desk, _| {
                let replies = desk.remote.finish();
                let shutdown = desk.backend.shutdown();
                async move {
                    shutdown.await;
                    for _ in 0..50 {
                        if !replies.pending() {
                            break;
                        }
                        smol::Timer::after(Duration::from_millis(5)).await;
                    }
                }
            })
            .detach();
            desk.watch_files(reloads, cx);
            if desk.backend.far().is_some() {
                // Programs reach the session where they run.
                return desk;
            }
            let name = (!desk.ephemeral).then_some(desk.name.as_str());
            let address = backend::control::address_of(name);
            desk.backend.listen(address);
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
        if !self.ephemeral && self.far().is_none() {
            let resume = match &startup {
                Startup::Agent(Start::Team(setup)) if setup.automated => {
                    self.backend.resume_runner(*setup)?
                }
                _ => self.resume,
            };
            if self.backend.track(false, resume)? {
                return Ok(());
            }
        }
        match startup {
            Startup::Attached => {
                if let Some(id) = self.first_focus
                    && self.terms.contains_key(&id)
                {
                    self.layout.focus(id);
                    self.backend.sync();
                }
            }
            Startup::Layout(saved) => {
                let sizes = first_tab(&saved, viewport);
                let stage = self.stage_layout(saved, sizes, Default::default());
                self.append_layout(stage()?);
            }
            Startup::Agent(agent) => {
                let directory = self.directory.clone();
                self.start_agent(agent, None, directory, viewport)?;
            }
            Startup::Tabs { count, command } => {
                self.backend.open_tabs(count, &command, viewport.tab())?;
            }
        }
        Ok(())
    }

    pub fn start_agent(
        &mut self,
        start: Start,
        parent: Option<Id>,
        directory: PathBuf,
        viewport: Viewport,
    ) -> Result<Id> {
        self.backend
            .start_agent(start, parent, directory, viewport.tab())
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
        self.backend.restyle(settings, theme);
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

    pub fn add(&mut self, split: Option<Axis>, viewport: Viewport) -> Result<Id> {
        let size = if let Some(axis) = split {
            let id = self.next_id;
            let mut tree = self.layout.current().tree.clone();
            tree.split(self.layout.focused(), id, axis);
            let mut panes = viewport.panes(&tree);
            panes.find(|(pane, _)| *pane == id).unwrap().1
        } else {
            viewport.tab()
        };
        self.backend.add(split, size)
    }

    pub fn focus(&mut self, id: Id) {
        self.layout.focus(id);
        // A request to activate a separate window may be declined by the
        // compositor. Its mark stays until that window really has focus.
        if !self.detached.contains_key(&id)
            && let Some(t) = self.terms.get_mut(&id)
        {
            t.acknowledge();
        }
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
        let term = self.backend.spawn_with(id, cwd, command, env, size)?;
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

    pub fn close(&mut self, id: Id, cx: &mut Context<Self>) {
        self.backend.close(id);
        self.follow(cx);
    }

    /// Something in the backend may have changed, and more than this view.
    fn then<R>(&mut self, cx: &mut Context<Self>, act: impl FnOnce(&mut Session) -> R) -> R {
        let result = act(&mut self.backend);
        self.follow(cx);
        result
    }

    pub fn stop_team(&mut self, id: Id, cx: &mut Context<Self>) {
        self.then(cx, |session| session.stop_team(id));
    }

    pub fn interrupt_agent(&mut self, id: Id, cx: &mut Context<Self>) -> bool {
        self.then(cx, |session| session.interrupt_agent(id))
    }

    pub fn add_worker(
        &mut self,
        manager: Id,
        provider: Provider,
        cx: &mut Context<Self>,
    ) -> Result<Id> {
        self.then(cx, |session| session.add_worker(manager, provider))
    }

    /// Ends the session, wherever it runs.
    pub fn end(&mut self, cx: &mut Context<Self>) {
        // A damaged or temporarily unreadable bookmark list must not
        // silently turn Quit into "forget the saved layout".
        if !self.ephemeral
            && self.far().is_none()
            && crate::projects::pinned(&self.name).unwrap_or(true)
        {
            if let Err(e) = self.backend.save_project() {
                self.alert = Some(format!("Could not save project · {e}"));
                cx.notify();
                return;
            }
        } else {
            self.backend.end();
        }
        self.quit(cx);
    }

    pub fn quit(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.end();
        }
        cx.quit();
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
            let tab = self.layout.tabs.get(self.layout.index);
            if let Some(id) = tab.map(|tab| tab.active)
                && !self.detached.contains_key(&id)
                && let Some(t) = self.terms.get_mut(&id)
            {
                t.focus(false);
            }
        }
        self.detached.retain(|pane, handle| {
            let closed = handle.window_id() == id;
            if closed && let Some(t) = self.backend.terms.get_mut(pane) {
                t.focus(false);
            }
            !closed
        });
        self.docking = self.docking.filter(|id| self.detached.contains_key(id));
        if self.main.is_none() && self.detached.is_empty() && self.opening.is_empty() {
            if self.ephemeral || self.backend.far().is_some() {
                self.quit(cx);
            } else if let Some(session) = &self.session {
                session.last_window_closed(cx);
                self.backend.detach_ui();
                if self.notifications {
                    self.indicator = Some(crate::display::Indicator::new(
                        session,
                        self.name.clone(),
                        self.backend.background_status(),
                    ));
                }
            }
        }
        if self.editing == Some(id) {
            self.editing = None;
            self.reload_later();
        }
        cx.notify();
    }

    /// Shows what the backend did since the last time.
    fn follow(&mut self, cx: &mut Context<Self>) {
        if let Some(code) = self.backend.result.take() {
            self.command_result.set(ExitCode::from(code));
        }
        let mut repaint = false;
        for event in self.backend.take_events() {
            match event {
                Event::Changed => repaint = true,
                Event::Output(id) => {
                    if self.previews.visible(id) {
                        self.invalidate_preview(id, cx);
                    }
                    repaint |= self.on_screen(id);
                }
                Event::Title(id) if self.on_screen(id) => repaint = true,
                Event::Title(id) => {
                    self.renamed = true;
                    self.backend.refresh_later(id);
                }
                Event::Clipboard(id, text) if self.shows(id) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                #[cfg(target_os = "linux")]
                Event::Primary(id, text) if self.shows(id) => {
                    cx.write_to_primary(ClipboardItem::new_string(text));
                }
                Event::Clipboard(..) | Event::Primary(..) => {}
                Event::Refreshed(ids) => {
                    repaint |= std::mem::take(&mut self.renamed);
                    for id in ids {
                        if self.main.is_some()
                            && self.terms.len() > 1
                            && self.previews.should_warm(id)
                        {
                            self.warm_preview(id);
                        }
                    }
                }
                Event::Exited(id, status) => self.remote.exited(id, status),
                Event::Closed(id) => {
                    self.remote.closed(id);
                    self.previews.remove(id);
                    self.docking.take_if(|pending| *pending == id);
                    if let Some(win) = self.detached.remove(&id) {
                        cx.defer(move |cx| {
                            let _ = win.update(cx, |_, w, _| w.remove_window());
                        });
                    }
                }
                Event::Ended => self.quit(cx),
            }
        }
        if let Some(indicator) = &mut self.indicator {
            indicator.update(self.backend.background_status());
        }
        if repaint && (self.main.is_some() || !self.detached.is_empty()) {
            cx.notify();
        }
    }

    fn on_screen(&self, id: Id) -> bool {
        self.visible.contains(&id) || self.detached.contains_key(&id)
    }

    /// Whether there is a window for a terminal, even if that shows another one.
    fn shows(&self, id: Id) -> bool {
        self.main.is_some() || self.detached.contains_key(&id)
    }
}

/// The sizes of the panes that a saved layout shows first.
pub fn first_tab(saved: &Blueprint, viewport: Viewport) -> Vec<crate::terminal::Size> {
    // Only the server knows whether the saved directories exist.
    match saved.preview() {
        Ok((layout, _)) => viewport
            .panes(&layout.current().tree)
            .map(|(_, size)| size)
            .collect(),
        Err(_) => vec![],
    }
}
