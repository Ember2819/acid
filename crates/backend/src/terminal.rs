#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::{exe_id, has_jobs, process_directory, process_name, stat_fields};
use std::{
    cell::RefCell,
    fs::File,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
#[cfg(target_os = "linux")]
use std::{
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::{Dimensions, Scroll, ScrollOrigin},
    index::{Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionRange, SelectionType},
    sync::FairMutex,
    term::{ClipboardType, Config, TermMode, cell::Cell, color::Colors},
    tty,
    vte::ansi::{CursorShape, NamedColor},
};
use anyhow::{Result, anyhow};
use async_channel::Sender;

use crate::{
    activity::Activity,
    copy_mode::{CopyMode, Outcome, Status},
    input::encode_paste,
    layout::Id,
    paste::{Input, PasteTarget, Queue, Ticket},
    prompts::{self, Output},
    remote::ToServer,
    text_index::{Hit, Link, TextIndex, link_at, wide},
    theme::{Theme, ansi_rgb, dark},
};

mod agent;
pub mod mirror;
pub use agent::{Hold, Program, SETTLE};

const PASTE_DROPPED: &str = "Paste dropped. Program changed";

/// What a terminal has to tell the UI, merged until the UI takes it. Programs
/// ring bells and set titles faster than a queue of those could be drained.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub output: bool,
    pub bell: bool,
    pub exit: bool,
    /// The program reported what it is doing. Agents wait for each other, so
    /// this also reaches a session without a window.
    pub program: bool,
    /// The latest title. Empty if it was reset.
    pub title: Option<String>,
    pub clipboard: Option<String>,
    pub primary: Option<String>,
}

#[derive(Default)]
struct Pending {
    changes: Changes,
    /// The parser drains the child's final output before sending Exit.
    status: Option<ExitStatus>,
    /// After the last window closes, only these need the UI thread: the exit
    /// of a process, and reports of what a program is doing.
    detached: bool,
    /// One notification covers everything until the UI reads this mailbox.
    queued: bool,
}

#[derive(Default)]
struct Mailbox {
    shell: OnceLock<InteractiveShell>,
    pending: Mutex<Pending>,
    /// The UI already knows the snapshot is stale. Re-arm once it reads
    /// the current screen or checks the foreground process.
    unseen: AtomicBool,
    /// A background search can read a pane that has no visible surface. Every
    /// update must count even when multiple frame notifications are coalesced.
    revision: AtomicU64,
    tapped: mirror::Tapped,
}

/// Recovery must never mistake a nested shell for the original one, or
/// delay the last close of a terminal while its parser is still alive.
struct InteractiveShell {
    master: Weak<File>,
    pid: u32,
    executable: (u64, u64),
}

/// Allow a full 64 KiB burst of cursor position requests. Programs that
/// never read cannot pin an unlimited number of replies in the PTY driver.
/// User input, resize and shutdown never consume this budget.
const MAX_REPLIES: usize = 16_384;

struct Replies {
    output: OnceLock<EventLoopSender>,
    settings: Mutex<(Size, Theme)>,
    /// One weak reference per reply, until the PTY accepts its last byte.
    pending: Arc<()>,
}

impl Replies {
    fn reserve(&self) -> Option<Weak<()>> {
        // Producers hold the same terminal lock. Only the consumer can free a slot.
        (Arc::weak_count(&self.pending) < MAX_REPLIES).then(|| Arc::downgrade(&self.pending))
    }

    /// Called under the terminal lock. Color overrides were
    /// captured by the parser, so no grid lock or UI update is needed.
    fn respond(&self, event: Event) {
        let Some(token) = self.reserve() else { return };
        let text = match event {
            Event::PtyWrite(s) => s,
            Event::TextAreaSizeRequest(format) => format(self.settings.lock().unwrap().0.winsize()),
            Event::ColorSchemeRequest => {
                let theme = self.settings.lock().unwrap().1;
                if dark(theme.background) {
                    "\x1b[?997;1n"
                } else {
                    "\x1b[?997;2n"
                }
                .to_owned()
            }
            Event::ColorRequest(i, format) if i <= NamedColor::DimForeground as usize => {
                let theme = self.settings.lock().unwrap().1;
                format(ansi_rgb(theme.indexed(i)))
            }
            _ => return,
        };
        if let Some(tx) = self.output.get() {
            let _ = tx.send(Msg::Reply(text, token));
        }
    }
}

#[derive(Clone)]
struct Proxy {
    id: Id,
    /// Carries a terminal's ID once for each time its mailbox is filled.
    sender: Sender<Id>,
    replies: Arc<Replies>,
    mailbox: Arc<Mailbox>,
}

impl EventListener for Proxy {
    fn parsed(&self, term: &mut Term<Self>, bytes: &[u8], settled: bool) {
        let size = self.replies.settings.lock().unwrap().0;
        self.mailbox
            .tapped
            .parsed(self.id, size, term, bytes, settled);
    }

    fn shell_in_foreground(&self) -> Option<bool> {
        let shell = self.mailbox.shell.get()?;
        let master = shell.master.upgrade()?;
        // SAFETY: the strong reference holds this PTY open during the call.
        let group = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
        if group <= 0 {
            return None;
        }
        if group as u32 != shell.pid {
            return Some(false);
        }
        // An exec can replace the interactive shell without changing its PID.
        (exe_id(shell.pid)? == shell.executable).then_some(true)
    }

    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(_)
            | Event::TextAreaSizeRequest(_)
            | Event::ColorRequest(..)
            | Event::ColorSchemeRequest => {
                self.replies.respond(event);
                return;
            }
            Event::ChildExit(status) => {
                self.mailbox.pending.lock().unwrap().status = Some(status);
                return;
            }
            Event::MouseCursorDirty | Event::CursorBlinkingChange => return,
            Event::Wakeup => {
                self.mailbox.revision.fetch_add(1, Ordering::Release);
                if self.mailbox.unseen.swap(true, Ordering::AcqRel) {
                    return;
                }
            }
            _ => {}
        }
        let mut pending = self.mailbox.pending.lock().unwrap();
        let detached = pending.detached;
        let changes = &mut pending.changes;
        match event {
            Event::Wakeup => changes.output = true,
            Event::Bell => changes.bell = true,
            Event::Exit => changes.exit = true,
            Event::ProgramStatus => changes.program = true,
            Event::Title(title) => changes.title = Some(clean_label(&title)),
            Event::ResetTitle => changes.title = Some(String::new()),
            Event::ClipboardStore(..) if detached => return,
            Event::ClipboardStore(ClipboardType::Clipboard, text) => changes.clipboard = Some(text),
            Event::ClipboardStore(ClipboardType::Selection, text) => changes.primary = Some(text),
            _ => return,
        }
        let urgent = pending.changes.exit || pending.changes.program;
        if !pending.queued && (!detached || urgent) {
            pending.queued = true;
            drop(pending);
            let _ = self.sender.try_send(self.id);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Size {
    pub columns: usize,
    pub rows: usize,
    pub width: u16,
    pub height: u16,
}

impl Default for Size {
    fn default() -> Self {
        Self {
            columns: 110,
            rows: 32,
            width: 9,
            height: 20,
        }
    }
}

impl Size {
    fn winsize(self) -> WindowSize {
        WindowSize {
            num_cols: self.columns as u16,
            num_lines: self.rows as u16,
            cell_width: self.width,
            cell_height: self.height,
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

/// Immutable snapshot. GPUI can paint a tab, a preview and a floating window
/// from the same screen without holding the parser's lock during text shaping.
pub struct Screen {
    pub size: Size,
    pub cells: Vec<Cell>,
    pub cursor: (usize, usize, CursorShape),
    pub colors: Colors,
    pub offset: usize,
    pub history: usize,
    pub origin: ScrollOrigin,
    pub alternate: bool,
    pub selection: Option<SelectionRange>,
}

impl Screen {
    fn capture(term: &Term<Proxy>, size: Size) -> Self {
        let content = term.renderable_content();
        let point = content.cursor.point;
        Self {
            size,
            cells: content.display_iter.map(|i| i.cell.clone()).collect(),
            cursor: (
                point.column.0,
                content
                    .display_offset
                    .saturating_add_signed(point.line.0 as isize),
                content.cursor.shape,
            ),
            colors: *content.colors,
            offset: content.display_offset,
            history: term.history_size(),
            origin: term.grid().scroll_origin(),
            alternate: term.mode().contains(TermMode::ALT_SCREEN),
            selection: content.selection,
        }
    }

    /// Whether to draw a cell as selected. Copying takes a wide character as a
    /// whole, so selecting one of its cells highlights both.
    pub fn selected(&self, column: usize, row: usize) -> bool {
        let Some(range) = self.selection else {
            return false;
        };
        let line = Line(row as i32 - self.offset as i32);
        let within = |column| range.contains(Point::new(line, Column(column)));
        within(column)
            || self.wide(column, row) && within(column + 1)
            || column > 0 && self.wide(column - 1, row) && within(column - 1)
    }

    /// The number of cells that a cursor covers.
    pub fn cursor_columns(&self) -> usize {
        1 + usize::from(self.wide(self.cursor.0, self.cursor.1))
    }

    /// Whether a wide character starts at a cell, with both halves present.
    fn wide(&self, column: usize, row: usize) -> bool {
        let width = self.size.columns;
        if row >= self.size.rows || column >= width {
            return false;
        }
        let start = row * width;
        self.cells
            .get(start..start + width)
            .is_some_and(|cells| wide(cells, column))
    }
}

/// Cheap handle for extracting history on a background executor. Only the
/// conversion to plain text holds the PTY lock. Regex compilation, matching
/// and snippet construction never do.
pub struct SearchSource {
    term: Arc<FairMutex<Term<Proxy>>>,
    mailbox: Arc<Mailbox>,
}

impl SearchSource {
    pub fn revision(&self) -> u64 {
        self.mailbox.revision.load(Ordering::Acquire)
    }

    pub fn capture(&self) -> TextIndex {
        TextIndex::capture(self.term.lock().grid())
    }

    /// The history and the screen, without the breaks of wrapped lines.
    pub fn text(&self) -> String {
        self.plain(true, false)
    }

    /// The live screen as text, even while the user looks at the scrollback.
    /// The terminal is locked only to copy it.
    pub fn plain(&self, history: bool, rows: bool) -> String {
        let index = {
            let term = self.term.lock();
            let top = if history {
                term.topmost_line()
            } else {
                Line(0)
            };
            TextIndex::capture_from(term.grid(), top)
        };
        index.into_plain(rows)
    }
}

pub(crate) fn valid_conversation(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn new_conversation() -> Option<String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .ok()?
        .read_exact(&mut bytes)
        .ok()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

pub struct Terminal {
    id: Id,
    remote: Option<mirror::Remote>,
    /// Pastes that a window of another process has begun.
    marks: Vec<((u64, u64), PasteTarget)>,
    dropped: u64,
    term: Arc<FairMutex<Term<Proxy>>>,
    mailbox: Arc<Mailbox>,
    replies: Arc<Replies>,
    master: Option<Arc<File>>,
    pid: u32,
    foreground_job: bool,
    pub cli: Option<crate::agents::Provider>,
    /// Only explicitly launched agents may be restarted. Never infer a
    /// restart instruction from a child process name or a status sequence.
    pub(crate) launched_cli: Option<crate::agents::Provider>,
    pub(crate) conversation: Option<String>,
    /// One-time startup consent, consumed by join and never checkpointed.
    pub(crate) worker_folder: Option<PathBuf>,
    /// The native CLI in this pane is waiting on another pane's onboarding.
    pub(crate) starting_after: Option<Id>,
    /// The time and the command to type once the shell is ready.
    pending_cli: Option<(Instant, String)>,
    pub program: Program,
    draft: agent::Draft,
    keys: u64,
    last_key: Option<Instant>,
    sent_by_user: bool,
    typed: Option<agent::Typed>,
    /// The program state in which a prompt did not arrive.
    refused: Option<(u64, u64)>,
    turns_begun: bool,
    last_output: Instant,
    seen_output: u64,
    /// An agent has ended and nobody was told.
    left: bool,
    shell: Option<(u64, u64)>,
    cache: Option<Arc<Screen>>,
    copy: Option<CopyMode>,
    /// Only the boundary matters. Never store the text typed into a PTY.
    unfinished_input: bool,
    history_limit: usize,
    /// Input held back by a paste which is still being read.
    held: RefCell<Queue<Box<dyn std::any::Any + Send>>>,
    /// A failed asynchronous paste must not turn a later Return into a command
    /// with a missing argument. Resume explicitly, or start a fresh paste.
    pub paste_error: Option<&'static str>,
    pub size: Size,
    pub process: String,
    pub cwd: PathBuf,
    pub title: String,
    pub activity: Activity,
    pub custom_command: bool,
    /// Keep the output of a command that a program started, whatever happens
    /// to the command of the session.
    pub hold: bool,
    pub exited: Option<ExitStatus>,
    pub scroll_pixels: f32,
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Terminal {
    /// The reader performs the hangup. On session exit the app can briefly
    /// wait for all interactive shells in parallel, without blocking a close.
    pub fn shutdown(&mut self) -> Option<Weak<()>> {
        drop(self.master.take()?);
        let tx = self.replies.output.get()?;
        if self.custom_command || replaced(self.pid, self.shell) {
            let _ = tx.send(Msg::Shutdown);
            return None;
        }
        let token = Arc::new(());
        let done = Arc::downgrade(&token);
        tx.send(Msg::ShutdownShell(token)).ok()?;
        Some(done)
    }

    fn buffer(id: Id, cwd: PathBuf, size: Size, theme: Theme, sender: Sender<Id>) -> (Self, Proxy) {
        let mailbox = Arc::<Mailbox>::default();
        let replies = Arc::new(Replies {
            output: OnceLock::new(),
            settings: Mutex::new((size, theme)),
            pending: Arc::default(),
        });
        let proxy = Proxy {
            replies: replies.clone(),
            id,
            sender,
            mailbox: mailbox.clone(),
        };
        let term = Arc::new(FairMutex::new(Term::new(
            Config {
                kitty_keyboard: true,
                ..Config::default()
            },
            &size,
            proxy.clone(),
        )));
        let terminal = Self {
            id,
            remote: None,
            marks: vec![],
            dropped: 0,
            term,
            mailbox,
            replies,
            master: None,
            pid: 0,
            foreground_job: false,
            cli: None,
            pending_cli: None,
            launched_cli: None,
            conversation: None,
            worker_folder: None,
            starting_after: None,
            program: Program::default(),
            draft: agent::Draft::default(),
            keys: 0,
            last_key: None,
            sent_by_user: false,
            typed: None,
            refused: None,
            turns_begun: false,
            last_output: Instant::now(),
            seen_output: 0,
            left: false,
            shell: None,
            cache: None,
            copy: None,
            unfinished_input: false,
            history_limit: 0,
            held: RefCell::default(),
            paste_error: None,
            size,
            cwd,
            process: String::new(),
            title: String::new(),
            activity: Activity::default(),
            custom_command: false,
            hold: false,
            exited: None,
            scroll_pixels: 0.,
        };
        (terminal, proxy)
    }

    pub fn spawn(
        id: Id,
        cwd: PathBuf,
        command: &[String],
        size: Size,
        theme: Theme,
        sender: Sender<Id>,
    ) -> Result<Self> {
        Self::spawn_in(id, cwd, command, &[], size, theme, sender)
    }

    /// Per-command environment overrides.
    pub fn spawn_in(
        id: Id,
        cwd: PathBuf,
        command: &[String],
        extra: &[(String, String)],
        size: Size,
        theme: Theme,
        sender: Sender<Id>,
    ) -> Result<Self> {
        crate::resources::terminal()?;
        let (mut terminal, proxy) = Self::buffer(id, cwd, size, theme, sender);
        let shell = command
            .split_first()
            .map(|(bin, args)| tty::Shell::new(bin.clone(), args.to_vec()));
        // Keep the shell as the PTY leader. An intervening login process
        // would make a fresh shell look busy to the agent launcher.
        #[cfg(target_os = "macos")]
        let shell = shell.or_else(|| {
            let login = std::env::var("SHELL")
                .ok()
                .filter(|s| s.starts_with('/'))
                .unwrap_or_else(|| "/bin/zsh".into());
            Some(tty::Shell::new(login, vec!["-l".into()]))
        });
        use crate::control;
        let options = tty::Options {
            working_directory: Some(terminal.cwd.clone()),
            shell,
            env: [
                ("TERM".into(), "xterm-256color".into()),
                ("COLORTERM".into(), "truecolor".into()),
                ("TERM_PROGRAM".into(), "acid".into()),
                (
                    "TERM_PROGRAM_VERSION".into(),
                    env!("CARGO_PKG_VERSION").into(),
                ),
                (control::PANE.into(), id.to_string()),
                // Never the address of a session that this one was started from.
                (
                    control::SOCKET.into(),
                    control::address().unwrap_or_default().into(),
                ),
            ]
            .into_iter()
            .chain(
                extra
                    .iter()
                    .filter(|(name, _)| name != control::PANE && name != control::SOCKET)
                    .cloned(),
            )
            .chain(control::DESKTOP_ENV.get().into_iter().flatten().cloned())
            .collect(),
            drain_on_exit: true,
        };
        // Secure the reader before executing anything. Under a process or
        // thread limit, leave the original panes usable and never launch an
        // unmonitored job. Dropping the sender cancels a failed start.
        let (start, reader) = std::sync::mpsc::sync_channel::<EventLoop<tty::Pty, Proxy>>(1);
        std::thread::Builder::new()
            .name("PTY reader".into())
            .spawn(move || {
                if let Ok(driver) = reader.recv() {
                    driver.run();
                }
            })
            .map_err(|e| anyhow!("Cannot start another terminal reader · {e}"))?;
        let pty = tty::new(&options, size.winsize(), id).map_err(|err| {
            anyhow!(
                "Could not start a terminal in {} · {err}",
                terminal.cwd.display()
            )
        })?;
        let pid = pty.child().id();
        let master = Arc::new(pty.file().try_clone()?);
        let shell = exe_id(pid);
        if command.is_empty()
            && let Some(executable) = shell
        {
            let _ = terminal.mailbox.shell.set(InteractiveShell {
                master: Arc::downgrade(&master),
                pid,
                executable,
            });
        }
        let driver = EventLoop::new(terminal.term.clone(), proxy, pty, true, false)?;
        let tx = driver.channel();
        // A TUI may query the terminal before even the first GPUI frame.
        // Connect the writer before the parser can consume the first byte.
        terminal.replies.output.get_or_init(|| tx);
        start
            .send(driver)
            .map_err(|_| anyhow!("Terminal reader stopped during startup"))?;
        terminal.master = Some(master);
        terminal.pid = pid;
        terminal.shell = shell;
        terminal.custom_command = !command.is_empty();
        terminal.refresh_process();
        Ok(terminal)
    }

    pub fn take_changes(&mut self) -> Changes {
        let mut pending = self.mailbox.pending.lock().unwrap();
        pending.queued = false;
        if pending.detached && !pending.changes.exit {
            return Changes {
                program: std::mem::take(&mut pending.changes.program),
                ..Changes::default()
            };
        }
        let changes = std::mem::take(&mut pending.changes);
        if changes.exit {
            self.exited = pending.status.take();
            self.held.get_mut().cancel_all();
            self.paste_error = None;
            self.master = None;
        }
        if changes.output || changes.exit {
            self.cache = None;
        }
        changes
    }

    /// PTY reads, replies and process exit stay live. Keep the last title,
    /// screen and bell for the next window. A detached clipboard write must
    /// never replace the user's clipboard on reattachment.
    pub fn detach_ui(&self) {
        let mut pending = self.mailbox.pending.lock().unwrap();
        pending.detached = true;
        pending.changes.clipboard = None;
        pending.changes.primary = None;
    }

    /// Return whether the app needs to enqueue a new notification for us.
    pub fn attach_ui(&mut self) -> bool {
        let mut pending = self.mailbox.pending.lock().unwrap();
        if !std::mem::take(&mut pending.detached) {
            return false;
        }
        if self.mailbox.unseen.swap(false, Ordering::AcqRel) {
            pending.changes.output = true;
        }
        if pending.changes.output {
            self.cache = None;
        }
        if pending.queued || pending.changes == Changes::default() {
            return false;
        }
        pending.queued = true;
        true
    }

    /// Hear about the next output, even if nobody looks at the screen.
    pub fn watch_output(&self) {
        self.mailbox.unseen.store(false, Ordering::Release);
    }

    pub fn screen(&mut self) -> Arc<Screen> {
        if let Some(snapshot) = &self.cache {
            return snapshot.clone();
        }
        // Before the lock, so that anything the snapshot lacks is reported.
        self.watch_output();
        let mut term = self.term.lock();
        if self.remote.is_some() {
            self.size = self.replies.settings.lock().unwrap().0;
        }
        if let Some(mode) = &mut self.copy {
            mode.sync(&mut term);
        }
        let mut screen = Screen::capture(&term, self.size);
        if self.exited.is_some() && self.copy.is_none() {
            screen.cursor.2 = CursorShape::Hidden;
        }
        let snapshot = Arc::new(screen);
        self.cache = Some(snapshot.clone());
        snapshot
    }

    /// The screen as it is now. Without a window nothing reports output, so
    /// the kept snapshot can be old.
    pub fn current_screen(&mut self) -> Arc<Screen> {
        self.cache = None;
        self.screen()
    }

    pub fn copy_status(&self) -> Option<Status> {
        self.copy.as_ref().map(CopyMode::status)
    }

    pub fn reset_input(&mut self) {
        self.held.get_mut().cancel_all();
        self.unfinished_input = false;
        self.paste_error = None;
        let mut term = self.term.lock();
        if let Some(copy) = self.copy.take() {
            copy.leave(&mut term);
        }
        term.reset_input();
        term.scroll_display(Scroll::Bottom);
        self.begin_again(&term);
        self.tell(ToServer::Reset);
        self.scroll_pixels = 0.;
        self.mailbox.revision.fetch_add(1, Ordering::Release);
        self.cache = None;
    }

    pub fn toggle_copy(&mut self) {
        let mut term = self.term.lock();
        if let Some(copy) = self.copy.take() {
            copy.leave(&mut term);
        } else {
            self.copy = Some(CopyMode::enter(&mut term));
        }
        self.cache = None;
    }

    pub fn copy_key(&mut self, k: &crate::keys::Keystroke, repeat: bool) -> Option<Outcome> {
        let result = self.copy.as_mut()?.key(&mut self.term.lock(), k, repeat);
        if matches!(result, Outcome::Exit(_)) {
            self.copy = None;
        }
        self.cache = None;
        Some(result)
    }

    fn change_selection<R>(&mut self, change: impl FnOnce(&mut Term<Proxy>) -> R) -> R {
        let mut term = self.term.lock();
        self.cache = None;
        match &mut self.copy {
            Some(mode) => mode.apply(&mut term, change),
            None => change(&mut term),
        }
    }

    pub fn resize(&mut self, size: Size) {
        if let Some(remote) = &mut self.remote {
            if size != remote.wanted {
                remote.wanted = size;
                remote.link.send(&ToServer::Resize(self.id, size));
            }
            return;
        }
        if size == self.size {
            return;
        }
        self.size = size;
        {
            let mut grid = self.term.lock();
            self.replies.settings.lock().unwrap().0 = size;
            grid.resize(size);
            self.mailbox.tapped.resized(self.id, size);
            self.mailbox.revision.fetch_add(1, Ordering::Release);
        }
        self.cache = None;
        if self.master.is_some()
            && let Some(tx) = self.replies.output.get()
        {
            let _ = tx.send(Msg::Resize(size.winsize()));
        }
    }

    fn foreground(&self) -> u32 {
        let Some(master) = &self.master else {
            return self.pid;
        };
        // SAFETY: master owns a live PTY file descriptor for this call.
        let fg = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
        if fg > 0 { fg as u32 } else { self.pid }
    }

    /// `command` starts the provider's CLI. It is typed at the prompt.
    pub fn queue_cli(&mut self, provider: crate::agents::Provider, command: String) {
        self.cli = Some(provider);
        self.launched_cli = Some(provider);
        let mut command = command;
        if provider == crate::agents::Provider::Claude && !command.is_empty() {
            let linked = command.contains(" join claude");
            let resume = self.conversation.is_some();
            if !resume {
                self.conversation = new_conversation()
            }
            if let Some(id) = self
                .conversation
                .as_deref()
                .filter(|s| valid_conversation(s))
            {
                let flag = if resume { "--resume" } else { "--session-id" };
                let separator = if linked { "=" } else { " " };
                command.push_str(&format!(" {flag}{separator}{id}"));
            }
        }
        self.pending_cli = Some((Instant::now(), command));
    }

    /// Whether a CLI's command is still waiting for the shell's first prompt.
    pub fn starting_cli(&self) -> bool {
        self.pending_cli.is_some()
    }

    /// Wait for the shell's line editor to take over echo. Writing to a
    /// freshly opened PTY echoes the command once before the first prompt
    /// and a second time when readline consumes it. Shells without a line
    /// editor can stay in canonical mode, so allow that after a short wait.
    pub fn start_cli_if_ready(&mut self) -> Result<bool> {
        let Some((started, _)) = &self.pending_cli else {
            return Ok(false);
        };
        let waited = started.elapsed();
        let modes = self.local_modes().map(|m| m & (libc::ICANON | libc::ECHO));
        let ready = modes == Some(0)
            || (waited >= Duration::from_millis(750) && modes == Some(libc::ICANON | libc::ECHO));
        if ready && self.foreground() == self.pid && !replaced(self.pid, self.shell) {
            let (_, command) = self.pending_cli.take().unwrap();
            self.deliver_bytes(format!("{command}\r").into_bytes());
        } else if waited >= Duration::from_secs(5) {
            // Never type into a password prompt or a startup subprocess.
            let (_, command) = self.pending_cli.take().unwrap();
            self.cli = None;
            self.worker_folder = None;
            anyhow::bail!("Shell was not ready. Run {command} at the prompt.");
        }
        Ok(self.pending_cli.is_some())
    }

    pub fn busy(&self) -> bool {
        if self.master.is_none() {
            return false;
        }
        self.custom_command
            || self.foreground() != self.pid
            || replaced(self.pid, self.shell)
            || self.term.lock().command_status().running
            || self.line_mode()
            || matches!(stat_fields(self.pid), Some(('T' | 't', ..)))
            || has_jobs(self.pid)
    }

    /// Bash, Zsh and Fish normally switch out of canonical mode for their line
    /// editors. Builtins and functions can run in the shell's own process group.
    /// When the kernel is collecting lines, ask before ending that work. A
    /// shell without a line editor may also ask at an idle prompt.
    fn line_mode(&self) -> bool {
        self.local_modes()
            .is_some_and(|modes| modes & libc::ICANON != 0)
    }

    fn local_modes(&self) -> Option<libc::tcflag_t> {
        let master = self.master.as_ref()?;
        let mut mode = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: master is an open PTY, and mode is only read once it was filled.
        unsafe {
            (libc::tcgetattr(master.as_raw_fd(), mode.as_mut_ptr()) == 0)
                .then(|| mode.assume_init().c_lflag)
        }
    }

    /// At a prompt or during a plain command, text may be type-ahead for a
    /// command about to start. An editor, remote login, or silent password
    /// prompt has taken over the terminal and must still be there at delivery.
    fn paste_target(&self) -> PasteTarget {
        let group = self.foreground();
        let flags = self.local_modes().map(|m| m & (libc::ICANON | libc::ECHO));
        let full_screen = self.mode().contains(TermMode::ALT_SCREEN);
        // A shell builtin such as read -s may have the shell's own process group.
        let silent_line = flags == Some(libc::ICANON);
        let interactive = flags != Some(libc::ICANON | libc::ECHO);
        let pinned = silent_line || full_screen || group != self.pid && interactive;
        PasteTarget {
            group: pinned.then_some(group),
            full_screen,
            silent_line,
            sequence: 0,
        }
    }

    fn accepts_target(&self, target: PasteTarget) -> bool {
        let Some(group) = target.group else {
            return true;
        };
        if target.full_screen && !self.mode().contains(TermMode::ALT_SCREEN) {
            return false;
        }
        if target.silent_line
            && self.local_modes().map(|m| m & (libc::ICANON | libc::ECHO)) != Some(libc::ICANON)
        {
            return false;
        }
        let now = self.foreground();
        if now == group {
            return true;
        }
        // A nested shell can still be waiting for the job it just started.
        // A suspended job, by contrast, has given control back to its shell.
        !target.full_screen
            && !target.silent_line
            && now != self.pid
            && stat_fields(group).is_some_and(|(state, pgid, session)| {
                pgid == group && session == self.pid && !matches!(state, 'T' | 't' | 'Z' | 'X')
            })
    }

    pub fn refresh_process(&mut self) -> bool {
        // A held buffer can outlive the process and even reuse of its PID.
        if self.master.is_none() {
            return false;
        }
        let output = self.mailbox.revision.load(Ordering::Acquire);
        if self.seen_output != output {
            self.seen_output = output;
            self.last_output = Instant::now();
        }
        let activity_changed = {
            let term = self.term.lock();
            self.activity
                .observe(term.command_status(), term.is_focused)
        };
        let pid = self.foreground();
        let foreground_changed = self.foreground_job != (pid != self.pid);
        if self.foreground_job && pid == self.pid && self.pending_cli.is_none() {
            self.end_program();
        }
        self.foreground_job = pid != self.pid;
        let old = (&self.process, &self.cwd);
        let process = process_name(pid).unwrap_or_else(|| self.process.clone());
        let cwd = process_directory(pid).unwrap_or_else(|| self.cwd.clone());
        let changed = activity_changed || foreground_changed || old != (&process, &cwd);
        if !process.is_empty() {
            self.process = process;
        }
        self.cwd = cwd;
        if self.cli.is_none() && self.running() {
            self.cli = crate::agents::Provider::from_app(&self.process);
        }
        changed | self.refresh_program()
    }

    /// Whether a program other than the shell has the terminal, as of the last refresh.
    pub fn running(&self) -> bool {
        self.live() && (self.foreground_job || self.custom_command)
    }

    /// Sample the foreground process and its shell together. A long-running
    /// program can work in a temporary directory or in another mount namespace.
    pub fn layout_directories(&self) -> (PathBuf, Option<PathBuf>) {
        if self.master.is_none() {
            return (self.cwd.clone(), None);
        }
        let pid = self.foreground();
        let shell = process_directory(self.pid);
        let current = if pid == self.pid {
            shell.clone()
        } else {
            process_directory(pid)
        };
        (
            current
                .or_else(|| shell.clone())
                .unwrap_or_else(|| self.cwd.clone()),
            shell,
        )
    }

    pub fn label(&self) -> &str {
        if short_title(&self.title) {
            &self.title
        } else if self.process.is_empty() {
            "Terminal"
        } else {
            &self.process
        }
    }

    pub fn path(&self) -> String {
        short_path(&self.cwd)
    }

    pub fn mode(&self) -> TermMode {
        if self.exited.is_some() {
            return TermMode::empty();
        }
        *self.term.lock().mode()
    }

    /// Keyboard and mouse reports are suspended while the user reads scrollback.
    pub fn write(&self, bytes: Vec<u8>) {
        if self.copy.is_none() {
            self.send(Input::Report(bytes));
        }
    }

    /// Send input now, or once the pastes before it have been sent.
    fn send(&self, input: Input) {
        let mut held = self.held.borrow_mut();
        if held.is_empty() {
            self.deliver(input);
        } else {
            held.push(input);
        }
    }

    fn deliver(&self, input: Input) {
        if let Some(remote) = &self.remote {
            // Pastes went out with their ticket.
            if let Input::Typed(bytes) = input {
                self.tell(|id| ToServer::Typed(id, bytes.into(), remote.facts.dropped));
            } else if let Input::Report(bytes) = input {
                self.tell(|id| ToServer::Report(id, bytes.into()));
            }
            return;
        }
        let bytes = match input {
            Input::Paste(text, _) => encode_paste(text, self.mode()),
            Input::Typed(bytes) | Input::Report(bytes) => bytes,
        };
        self.deliver_bytes(bytes);
    }

    fn deliver_bytes(&self, bytes: Vec<u8>) {
        if self.master.is_some()
            && !bytes.is_empty()
            && let Some(tx) = self.replies.output.get()
        {
            let _ = tx.send(Msg::Input(bytes.into()));
        }
    }

    /// Returns whether the pane may look different before the program answers.
    pub fn input(&mut self, bytes: Vec<u8>) -> bool {
        if !self.accepts_paste() || self.paste_error.is_some() || bytes.is_empty() {
            return false;
        }
        let changed = self.prepare_input();
        self.note_input(&bytes);
        // Return, Ctrl+C, Ctrl+D and Ctrl+U usually end or discard a line.
        self.unfinished_input = !matches!(bytes.last(), Some(b'\r' | b'\n' | 3 | 4 | 21));
        self.send(Input::Typed(bytes));
        changed
    }

    /// Not after the program has ended, nor in copy mode.
    pub fn accepts_paste(&self) -> bool {
        let starting = match &self.remote {
            Some(remote) => remote.facts.starting,
            None => self.pending_cli.is_some(),
        };
        self.live() && self.copy.is_none() && !starting
    }

    /// Whether the user has begun a line that has not been sent.
    pub fn unfinished_input(&self) -> bool {
        self.unfinished_input
    }

    pub fn paste_queue_full(&self) -> bool {
        self.held.borrow().full()
    }

    /// Reserve the place of a paste whose text `start` is about to read. Dropping the task, or
    /// this terminal, cancels it.
    pub fn wait_for_paste(
        &mut self,
        selection: crate::paste::Selection,
        start: impl FnOnce(Ticket) -> Box<dyn std::any::Any + Send>,
    ) {
        self.paste_error = None;
        self.prepare_input();
        self.unfinished_input = true;
        self.draft.paste();
        self.last_key = Some(Instant::now());
        let target = self.paste_target();
        let ticket = self.held.get_mut().wait(selection, target, start);
        // The other side remembers for which program this is.
        self.tell(|id| ToServer::PasteBegins(id, ticket.sequence()));
    }

    /// The text arrived. It was accepted before copy mode, if that is active by now.
    pub fn finish_paste(&mut self, ticket: Ticket, text: String) {
        // A second paste can arrive first and wait here for the first one.
        // Check each recipient at release, before sending any dependent keys.
        for input in self.held.get_mut().finish(ticket, text) {
            if self.remote.is_some()
                && let Input::Paste(text, target) = input
            {
                self.tell(|id| ToServer::Paste(id, target.sequence, text));
                continue;
            }
            if let Input::Paste(_, target) = input
                && !self.accepts_target(target)
            {
                self.held.get_mut().cancel_all();
                self.paste_error = Some(PASTE_DROPPED);
                return;
            }
            self.deliver(input);
        }
    }

    /// Give up on a paste, and on what was typed after it. Returns whether that was anything.
    pub fn fail_paste(&mut self, ticket: Ticket) -> bool {
        let (ready, lost) = self.held.borrow_mut().fail(ticket);
        ready.into_iter().for_each(|input| self.deliver(input));
        lost
    }

    pub fn set_paste_slow(&mut self, ticket: Ticket) {
        self.held.borrow_mut().set_slow(ticket);
    }

    /// A paste that has kept the user waiting.
    pub fn slow_paste(&self) -> Option<Ticket> {
        self.held.borrow().slow()
    }

    /// Show the prompt and drop the selection, as for any input. Returns
    /// whether that changed anything on screen.
    fn prepare_input(&mut self) -> bool {
        let mark = self.activity.mark();
        self.acknowledge();
        let mut term = self.term.lock();
        let selected = term.selection.take().is_some();
        let scrolled = term.grid().display_offset() != 0;
        if scrolled {
            term.scroll_display(Scroll::Bottom);
        }
        if selected || scrolled {
            self.cache = None;
        }
        selected || scrolled || self.activity.mark() != mark
    }

    /// A copy command (especially Return) or the rest of an interrupted line
    /// must not run in a neighbor. An ordinary successful exit stays seamless.
    pub fn interrupted_input(&self) -> bool {
        let interrupted = !self.custom_command
            && self.exited.is_none_or(|status| {
                status.code().is_none() || self.unfinished_input && !status.success()
            });
        (self.copy.is_some() || interrupted) && self.term.lock().is_focused
    }

    /// Return whether another view of this terminal needs to redraw its mark.
    pub fn focus(&mut self, focused: bool) -> bool {
        let before = self.activity.mark();
        if self.remote.is_some() {
            let changed = std::mem::replace(&mut self.term.lock().is_focused, focused) != focused;
            if changed {
                self.tell(|id| ToServer::Focus(id, focused));
            }
            if focused {
                self.activity.acknowledge();
            }
            return before != self.activity.mark();
        }
        let mut term = self.term.lock();
        // Mark the latest command seen on either side of a focus change. A
        // fast command may finish before the next process refresh runs.
        self.activity
            .observe(term.command_status(), focused || term.is_focused);
        if focused {
            self.activity.acknowledge();
        }
        if term.is_focused != focused {
            term.is_focused = focused;
            if term.mode().contains(TermMode::FOCUS_IN_OUT) {
                let report = if focused { b"\x1b[I" } else { b"\x1b[O" };
                self.send(Input::Report(report.to_vec()));
            }
        }
        before != self.activity.mark()
    }

    /// A config file may disappear or contain a partial value during a save.
    /// Never trim an open pane's history on reload. Increases apply immediately
    /// and a lower limit applies when the next terminal is created.
    pub fn configure(&mut self, mut options: Config) {
        self.history_limit = self.history_limit.max(options.scrolling_history);
        options.scrolling_history = self.history_limit;
        let mut term = self.term.lock();
        term.set_options(options);
        self.mailbox.revision.fetch_add(1, Ordering::Release);
        self.cache = None;
    }

    pub fn set_theme(&self, theme: Theme) {
        // Serialize with subscription changes and explicit queries, including
        // inside a detached session. A change of text contrast only affects
        // painting and must not trigger a program to reload its colors.
        let term = self.term.lock();
        let mut old = std::mem::replace(&mut self.replies.settings.lock().unwrap().1, theme);
        old.contrast = theme.contrast;
        if old != theme && term.mode().contains(TermMode::REPORT_COLOR_SCHEME) {
            self.replies.respond(Event::ColorSchemeRequest);
        }
    }

    pub fn scroll(&mut self, by: Scroll) {
        self.change_selection(|term| term.scroll_display(by));
    }

    pub fn jump_to_prompt(&mut self, direction: Direction) -> bool {
        self.change_selection(|term| prompts::jump(term, direction))
    }

    pub fn select_output(&mut self) -> Output {
        self.change_selection(prompts::select_output)
    }

    /// The program's cell at a visible position, or nothing for a row of the scrollback.
    pub fn program_cell(&self, col: usize, row: usize) -> Option<(usize, usize)> {
        let offset = self.cache.as_ref().map_or_else(
            || self.term.lock().grid().display_offset(),
            |screen| screen.offset,
        );
        let row = row.min(self.size.rows - 1).checked_sub(offset)?;
        Some((col.min(self.size.columns - 1), row))
    }

    pub fn select(&mut self, col: usize, row: usize, side: Side, begin: Option<SelectionType>) {
        let size = self.size;
        self.change_selection(|term| {
            let point = Point::new(
                Line(row.min(size.rows - 1) as i32 - term.grid().display_offset() as i32),
                Column(col.min(size.columns - 1)),
            );
            if let Some(kind) = begin {
                term.selection = Some(Selection::new(kind, point, side));
            } else if let Some(s) = term.selection.as_mut() {
                s.update(point, side);
            }
        });
    }

    pub fn select_all(&mut self) {
        self.change_selection(|term| {
            let mut s = Selection::new(
                SelectionType::Simple,
                Point::new(term.topmost_line(), Column(0)),
                Side::Left,
            );
            s.update(
                Point::new(term.bottommost_line(), term.last_column()),
                Side::Right,
            );
            term.selection = Some(s);
        });
    }

    pub fn selection(&self) -> Option<String> {
        self.term
            .lock()
            .selection_to_string()
            .filter(|s| !s.is_empty())
    }

    pub fn clear_selection(&mut self) {
        self.change_selection(|term| term.selection = None);
    }

    pub fn search_source(&self) -> SearchSource {
        SearchSource {
            term: self.term.clone(),
            mailbox: self.mailbox.clone(),
        }
    }

    /// Read and validate with the same lock. A TUI can overwrite a selection
    /// between keyboard dispatch and the next paint.
    pub fn copy_hit(&self, hit: &Hit) -> Option<String> {
        let term = self.term.lock();
        let found = hit.resolve(term.grid())?;
        Some(term.bounds_to_string(*found.start(), *found.end()))
    }

    pub fn reveal(&mut self, hit: &Hit) -> bool {
        self.change_selection(|term| {
            let Some(found) = hit.resolve(term.grid()) else {
                return false;
            };
            term.scroll_to_point(*found.start());
            let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
            selection.update(*found.end(), Side::Right);
            term.selection = Some(selection);
            true
        })
    }

    pub fn command_status(&self) -> alacritty_terminal::term::CommandStatus {
        self.term.lock().command_status()
    }

    /// Whether the foreground program reads keys one at a time, as line editors
    /// and full-screen programs do.
    pub fn interactive(&self) -> bool {
        self.local_modes()
            .is_some_and(|modes| modes & libc::ICANON == 0)
    }

    pub fn link(&self, col: usize, row: usize) -> Option<Link> {
        link_at(self.term.lock().grid(), row, col)
    }

    #[cfg(test)]
    fn contains(&self, text: &str) -> bool {
        use crate::text_index::{Query, Syntax};
        let query = Query::new(text, Syntax::Literal).unwrap();
        self.search_source().capture().search(&query, 1).total > 0
    }
}

#[cfg(target_os = "linux")]
fn process_name(pid: u32) -> Option<String> {
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| clean_label(s.trim()))
}

/// Linux appends " (deleted)" to the path of an unlinked directory, even
/// after a build recreates it. Only strip that annotation on an unlinked
/// inode. A real directory may have the suffix, or both names may exist.
#[cfg(target_os = "linux")]
fn process_directory(pid: u32) -> Option<PathBuf> {
    let cwd = PathBuf::from(format!("/proc/{pid}/cwd"));
    let dir = fs::read_link(&cwd).ok()?;
    if let Some(name) = dir.as_os_str().as_bytes().strip_suffix(b" (deleted)")
        && fs::metadata(cwd).is_ok_and(|info| info.nlink() == 0)
    {
        return Some(OsStr::from_bytes(name).into());
    }
    Some(dir)
}

/// (state, process group, session) of a process.
#[cfg(target_os = "linux")]
fn stat_fields(pid: u32) -> Option<(char, u32, u32)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name may contain spaces and parentheses.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let group = fields.nth(1)?.parse().ok()?;
    Some((state, group, fields.next()?.parse().ok()?))
}

/// Whether a shell's session has background or suspended jobs. Interactive
/// shells give each job its own process group. Helpers in the shell's own group,
/// such as prompt workers, don't count.
#[cfg(target_os = "linux")]
fn has_jobs(shell: u32) -> bool {
    fs::read_dir("/proc").is_ok_and(|processes| {
        processes
            .flatten()
            .filter_map(|p| p.file_name().to_str()?.parse().ok())
            .filter_map(stat_fields)
            .any(|(state, group, session)| {
                session == shell && group != shell && !matches!(state, 'Z' | 'X')
            })
    })
}

/// Identifies the running program, even if its file has since been replaced.
#[cfg(target_os = "linux")]
fn exe_id(pid: u32) -> Option<(u64, u64)> {
    let file = fs::metadata(format!("/proc/{pid}/exe")).ok()?;
    Some((file.dev(), file.ino()))
}

/// Whether `exec` has replaced the shell that was started as `pid`.
fn replaced(pid: u32, shell: Option<(u64, u64)>) -> bool {
    shell.is_some() && exe_id(pid).is_some_and(|now| Some(now) != shell)
}

/// Ignore blank names while preserving joiners and variation selectors
/// inside visible text (including emoji and complex scripts).
pub fn visible_label(text: &str) -> bool {
    use icu_properties::{CodePointSetData, props::DefaultIgnorableCodePoint};
    let hidden = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    text.chars()
        .any(|c| !c.is_whitespace() && !hidden.contains(c))
}

// Count characters so an OSC title gets the same budget in any script.
fn short_title(title: &str) -> bool {
    visible_label(title) && title.chars().nth(48).is_none() && !title.contains('/')
}

pub fn clean_label(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect()
}

pub fn short_path(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME")
        && let Ok(tail) = path.strip_prefix(home)
    {
        return if tail.as_os_str().is_empty() {
            "~".into()
        } else {
            format!("~/{}", clean_label(&tail.to_string_lossy()))
        };
    }
    clean_label(&path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn titles_are_limited_by_characters_not_bytes() {
        assert!(!short_title(" \u{200b}\u{feff}\u{200d}\u{fe0f}"));
        assert!(short_title("👩‍🔬"));
        for title in [
            "build",
            &"a".repeat(48),
            &"\u{65e5}".repeat(48),
            "\u{645}\u{631}\u{62d}\u{628}\u{627}",
        ] {
            assert!(short_title(title), "{title}");
        }
        for title in [
            "",
            "  ",
            &"a".repeat(49),
            &"\u{65e5}".repeat(49),
            "me@host: ~/src",
        ] {
            assert!(!short_title(title), "{title}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn distinguish_deleted_worktrees_from_literal_directory_names() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let build = root.join("build");
        let literal = root.join("build (deleted)");
        let start = |dir: &Path| {
            fs::create_dir(dir).unwrap();
            std::process::Command::new("sleep")
                .arg("20")
                .current_dir(dir)
                .spawn()
                .unwrap()
        };
        let mut first = start(&build);
        let mut second = start(&literal);
        let read = |child: &std::process::Child| process_directory(child.id());
        let before = read(&first);
        fs::remove_dir(&build).unwrap();
        let missing = read(&first);
        fs::create_dir(&build).unwrap();
        let recreated = read(&first);
        let named = read(&second);
        for child in [&mut first, &mut second] {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert_eq!(before.as_ref(), Some(&build));
        assert_eq!(missing.as_ref(), Some(&build));
        assert_eq!(recreated, Some(build));
        assert_eq!(named, Some(literal));
    }

    #[test]
    fn tui_queries_work_before_first_window_or_event_poll() {
        // Emulate the startup exchange used by editors. Do not drain the GPUI
        // channel until after the child has received every response.
        let cmd = [
            "sh".into(),
            "-c".into(),
            r#"stty raw -echo min 0 time 10
printf '\033]11;?\007\033[6n\033[18t'
reply=$(dd bs=1 count=41 2>/dev/null)
stty sane
printf '%s' "$reply" | od -An -tx1 -v | tr -d ' \n'
printf '\nREADY\n'
read -r _"#
                .into(),
        ];
        let (tx, _rx) = async_channel::unbounded();
        let mut t = Terminal::spawn(
            77,
            "/tmp".into(),
            &cmd,
            Size::default(),
            Theme::default(),
            tx,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while !t.contains("READY") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        let expected = b"\x1b]11;rgb:1414/1616/1515\x07\x1b[1;1R\x1b[8;32;110t";
        let hex: String = expected.iter().map(|b| format!("{b:02x}")).collect();
        assert!(t.contains(&hex), "missing or reordered terminal replies");
        t.input(b"\r".to_vec());
    }

    #[test]
    fn reports_area_and_cell_pixels_in_order_for_the_resized_grid() {
        let (mut t, _) = run(r#"stty raw -echo
printf 'AWAIT'
dd bs=1 count=1 >/dev/null 2>&1
printf '\033[14t\033[16t\033[18t'
dd bs=1 count=35 2>/dev/null | tr '\033' E
read -r _"#);
        wait("child startup", || t.contains("AWAIT"));
        t.resize(Size {
            columns: 160,
            rows: 50,
            width: 14,
            height: 32,
        });
        t.input(vec![b'!']);
        wait("grid dimensions in pixels and cells", || {
            t.contains("E[4;1600;2240tE[6;32;14tE[8;50;160t")
        });
    }

    #[test]
    fn color_replies_follow_the_palette_at_each_query() {
        // The query and reset can be in a single PTY read. Consulting the
        // palette after the parser lets go of the screen loses the first color.
        let (mut t, _rx) = run(r#"stty raw -echo min 0 time 10
printf '\033]11;#123456\007\033]11;?\007\033]111\007\033]11;?\007'
dd bs=1 count=48 2>/dev/null | tr '\033\007' 'E!'
stty sane; printf '\r\nREADY\r\n'; read -r _"#);
        wait("the two color replies", || t.contains("READY"));
        assert!(t.contains("E]11;rgb:1212/3434/5656!E]11;rgb:1414/1616/1515!"));
        t.input(b"\r".to_vec());
    }

    #[test]
    fn palette_reports_follow_the_subscription_and_ignore_local_overrides() {
        let (mut t, _rx) = run(r#"stty raw -echo
printf '\033[?2031$p\033[?996n\033[?2031h\033[?2031$p\033]11;#ffffff\007\033[?996n'
dd bs=1 count=40 2>/dev/null | tr '\033' E
printf '\r\nARMED\r\n'
dd bs=1 count=18 2>/dev/null | tr '\033' E
printf '\033[?2031l\033[?2031$p'
dd bs=1 count=11 2>/dev/null | tr '\033' E
printf '\r\nUNSUBSCRIBED\r\n'
dd bs=1 count=1 2>/dev/null | tr '\033' E
printf 'DONE'
read -r _"#);
        wait("color scheme requests", || t.contains("ARMED"));
        assert!(t.contains("E[?2031;2$yE[?997;1nE[?2031;1$yE[?997;1n"));
        t.set_theme(Theme::default());
        let mut palette = Theme {
            contrast: crate::contrast::Level::High,
            ..Theme::default()
        };
        t.set_theme(palette);
        palette.background = 0xf5f2eb;
        t.set_theme(palette);
        palette.ansi[1] = 0xab1133;
        t.set_theme(palette);
        wait("disable subscription", || t.contains("UNSUBSCRIBED"));
        assert!(t.contains("E[?997;2nE[?997;2nE[?2031;2$y"));
        t.set_theme(Theme::default());
        t.input(b"!".to_vec());
        wait("no stray notification", || t.contains("!DONE"));
    }

    #[test]
    fn a_reply_occupies_its_slot_until_the_pty_accepts_it() {
        let replies = Replies {
            output: OnceLock::new(),
            settings: Mutex::new((Size::default(), Theme::default())),
            pending: Arc::default(),
        };
        let mut tokens: Vec<_> = (0..MAX_REPLIES)
            .map(|_| replies.reserve().unwrap())
            .collect();
        assert!(replies.reserve().is_none());
        tokens.pop();
        tokens.push(replies.reserve().unwrap());
        assert!(replies.reserve().is_none());
    }

    #[test]
    fn unread_replies_are_dropped_whole_without_losing_output_or_input() {
        // 20,000 questions, and nothing is read before the test says so.
        let (mut t, _rx) = run(r#"stty raw -echo min 0 time 10
yes "$(printf '\033]11;?\007')" | head -n 20000
printf 'ASKED'
until [ "$(stty size)" = "32 111" ]; do sleep .02; done
set -- $(tr -s '\007\033' '\n\n' | sort | uniq -c)
[ "$2" -ge 16384 ] && [ "$2" -lt 20000 ] && printf '\r\nBOUNDED'
printf '\r\n%s\r\n' "$2" "$#$3$4$5"
printf '\033[5n'; dd bs=1 count=4 2>/dev/null | tr '\033' E
stty sane; read -r _"#);
        wait("output after the questions", || t.contains("ASKED"));
        t.input(b"typed".to_vec());
        // Release the reader with a resize, independent of the input queue.
        t.resize(Size {
            columns: 111,
            ..t.size
        });
        wait("the program to read", || t.contains("E[0n"));
        assert!(t.contains("BOUNDED"));
        assert!(t.contains("5]11;rgb:1414/1616/15151typed"));
        t.input(b"\r".to_vec());
    }

    #[test]
    fn prompts_and_output_with_and_without_copy_mode() {
        let script = r#"m() { printf '\033]133;%s\007' $1; }
for i in 1 2 3; do m A; echo "$ run $i"; m C; seq $((i * 40)); m D; done
m A; printf '$ READY'; read -r _"#;
        let (tx, _rx) = async_channel::unbounded();
        let mut t = Terminal::spawn(
            5,
            "/tmp".into(),
            &["sh".into(), "-c".into(), script.into()],
            Size::default(),
            Theme::default(),
            tx,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !t.contains("$ READY") {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let output = |n: usize| {
            (1..=n)
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let top = |t: &mut Terminal| {
            let screen = t.screen();
            let row = screen.cells[..screen.size.columns].iter().map(|c| c.c);
            row.collect::<String>().trim_end().to_owned()
        };
        assert!(!t.jump_to_prompt(Direction::Right));
        assert!(t.jump_to_prompt(Direction::Left));
        assert_eq!(top(&mut t), "$ run 3");
        assert_eq!(t.select_output(), Output::Selected);
        assert_eq!(t.selection().unwrap(), output(120));
        assert_eq!(top(&mut t), "1");
        assert!(t.jump_to_prompt(Direction::Right));
        t.clear_selection();

        t.toggle_copy();
        for i in (1..=3).rev() {
            assert!(t.jump_to_prompt(Direction::Left));
            assert_eq!(top(&mut t), format!("$ run {i}"));
            assert_eq!(t.screen().cursor.1, 0);
            assert_eq!(t.copy_status().unwrap().selecting, None);
        }
        assert!(!t.jump_to_prompt(Direction::Left));
        // Selecting by lines extends to the next prompt.
        let key = |s| crate::keys::Keystroke::parse(s).unwrap();
        t.copy_key(&key("shift-v"), false);
        assert!(t.jump_to_prompt(Direction::Right));
        let expected = format!("$ run 1\n{}\n$ run 2\n", output(40));
        assert_eq!(
            t.copy_key(&key("y"), false),
            Some(Outcome::Exit(Some(expected)))
        );

        t.toggle_copy();
        assert_eq!(t.select_output(), Output::Selected);
        assert_eq!(
            t.copy_key(&key("y"), false),
            Some(Outcome::Exit(Some(output(120))))
        );
        t.input(b"\r".to_vec());
    }

    fn run(script: &str) -> (Terminal, async_channel::Receiver<Id>) {
        let (tx, rx) = async_channel::unbounded();
        let command = ["sh".into(), "-c".into(), script.into()];
        let (size, theme) = (Size::default(), Theme::default());
        let t = Terminal::spawn(9, "/tmp".into(), &command, size, theme, tx).unwrap();
        (t, rx)
    }

    fn wait(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn bells_titles_and_clipboard_never_pile_up() {
        let (mut t, rx) = run(r#"i=0; while [ $i -lt 3000 ]; do i=$((i + 1))
printf '\a\a\a\033]2;step %s/\007\033]52;c;YQ==\007\033]52;p;Yg==\007' $i; done
printf '\033]52;c;bGFzdA==\007END'; read -r _"#);
        wait("the output", || t.contains("END"));
        assert_eq!(rx.len(), 1, "one notice, whatever the number of events");
        assert_eq!(rx.try_recv(), Ok(9));
        let expected = Changes {
            output: true,
            bell: true,
            exit: false,
            program: false,
            title: Some("step 3000/".into()),
            clipboard: Some("last".into()),
            primary: Some("b".into()),
        };
        assert_eq!(t.take_changes(), expected);
        assert_eq!(t.take_changes(), Changes::default());
        t.input(b"\r".to_vec());
        wait("the exit", || {
            rx.try_recv().is_ok() && t.take_changes().exit
        });
    }

    #[test]
    fn detaching_silences_output_but_preserves_the_last_state_and_reports_exit() {
        let (mut t, rx) = run(r#"stty -echo; printf 'BEGIN'; read -r _
stty raw -echo
printf '\033]2;build-1\007\033]52;c;YQ==\007\a\033]2;build-2\007\033[5n'
dd bs=1 count=4 2>/dev/null | tr '\033' E
stty sane -echo; printf 'AGAIN'; read -r _
printf 'BYE'; exit 0"#);
        wait("initial state", || t.contains("BEGIN"));
        wait("the initial update", || rx.try_recv().is_ok());
        t.take_changes();
        t.screen();
        t.detach_ui();
        t.input(b"\r".to_vec());
        wait("the PTY reply while detached", || t.contains("E[0nAGAIN"));
        assert!(rx.is_empty());
        assert!(t.attach_ui());
        assert!(!t.attach_ui());
        assert_eq!(
            t.take_changes(),
            Changes {
                output: true,
                title: Some("build-2".into()),
                bell: true,
                ..Changes::default()
            }
        );
        t.detach_ui();
        t.input(b"\r".to_vec());
        wait("exit with pending screen changes", || {
            rx.try_recv().is_ok() && t.take_changes().exit
        });
    }

    #[test]
    fn a_queued_update_at_detach_needs_only_one_wakeup_when_reattached() {
        let (mut t, rx) = run(r#"printf 'QUEUED'; read -r _"#);
        wait("an unread update", || !rx.is_empty());
        t.detach_ui();
        assert_eq!(rx.try_recv(), Ok(9));
        assert_eq!(t.take_changes(), Changes::default());
        assert!(t.attach_ui());
        assert!(t.take_changes().output);
        assert!(!t.attach_ui());
        t.input(b"\r".to_vec());
    }

    #[test]
    fn typing_needs_a_frame_of_its_own_only_if_it_changes_the_view() {
        let (mut t, _rx) = run("stty -echo; seq 100; printf READY; while read -r _; do :; done");
        wait("the output", || t.contains("READY"));
        let key = |t: &mut Terminal| t.input(b"a".to_vec());
        assert!(!key(&mut t));
        t.select_all();
        assert!(key(&mut t), "the selection was dropped");
        assert!(!key(&mut t));
        t.scroll(Scroll::PageUp);
        assert!(key(&mut t), "back at the prompt");
        assert!(!key(&mut t));
        t.activity.ring();
        assert!(key(&mut t), "the mark was acknowledged");
        assert!(!key(&mut t));
    }

    #[test]
    fn output_is_news_only_once_the_screen_was_seen() {
        let (mut t, rx) = run("stty -echo; while read -r line; do echo \"<$line>\"; done");
        let output = |t: &mut Terminal| rx.try_recv().is_ok() && t.take_changes().output;
        t.input(b"one\r".to_vec());
        wait("the first line", || t.contains("<one>"));
        wait("news of the first line", || output(&mut t));
        let search = t.search_source();
        let revision = search.revision();
        t.input(b"two\r".to_vec());
        wait("the second line", || t.contains("<two>"));
        assert_ne!(search.revision(), revision);
        assert!(rx.is_empty(), "nobody looked at the first line yet");
        // A snapshot includes output that was not reported, and asks for more.
        let shown = |t: &mut Terminal, text: &str| {
            let cells = &t.screen().cells;
            cells.iter().map(|c| c.c).collect::<String>().contains(text)
        };
        assert!(shown(&mut t, "<two>"));
        t.input(b"three\r".to_vec());
        wait("news of the third line", || output(&mut t));
        wait("the third line", || shown(&mut t, "<three>"));
        // So does the workspace's timer, for terminals that are hidden.
        while rx.try_recv().is_ok() {
            t.take_changes();
        }
        t.watch_output();
        t.input(b"four\r".to_vec());
        wait("news of the fourth line", || output(&mut t));
    }

    #[test]
    fn independent_ptys_input_resize_search_and_exit() {
        let (tx, rx) = async_channel::unbounded();
        let command = ["sh".to_string(), "-c".into(), "stty -echo; printf '\\033]2;Ready\\007'; read -r line; printf '\\033[32m%s\\033[0m\\r\\n' \"$line\"; stty size; read -r again".into()];
        let mut a = Terminal::spawn(
            1,
            "/tmp".into(),
            &command,
            Size::default(),
            Theme::default(),
            tx.clone(),
        )
        .unwrap();
        let mut b = Terminal::spawn(
            2,
            "/tmp".into(),
            &command,
            Size::default(),
            Theme::default(),
            tx,
        )
        .unwrap();
        let mut ready = [false; 2];
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut exited = vec![];
        let mut sent = false;
        let mut verified = false;
        while Instant::now() < deadline {
            let Ok(id) = rx.try_recv() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            let t = if id == 1 { &mut a } else { &mut b };
            let changes = t.take_changes();
            if changes.title.as_deref() == Some("Ready") {
                ready[id as usize - 1] = true;
            }
            if changes.output {
                t.watch_output();
            }
            if changes.exit {
                exited.push(id);
            }
            if ready == [true, true] && !sent {
                a.resize(Size {
                    columns: 80,
                    rows: 24,
                    ..Size::default()
                });
                a.input(b"orange\r".to_vec());
                b.input(b"apple\r".to_vec());
                sent = true;
            }
            if sent && !verified && a.contains("24 80") && b.contains("32 110") {
                use crate::text_index::{Query, Syntax};
                let query = Query::new("orange", Syntax::Literal).unwrap();
                let hits = a.search_source().capture().search(&query, 10);
                assert_eq!(hits.total, 1);
                assert!(a.reveal(&hits.list[0]));
                assert_eq!(a.selection().as_deref(), Some("orange"));
                assert!(!a.contains("apple"));
                assert!(b.contains("apple"));
                let screen = a.screen();
                assert_eq!(screen.cells.len(), 80 * 24);
                assert_eq!(screen.cells[0].c, 'o');
                assert_eq!(
                    screen.cells[0].fg,
                    alacritty_terminal::vte::ansi::Color::Named(NamedColor::Green)
                );
                a.input(b"done\r".to_vec());
                b.input(b"done\r".to_vec());
                verified = true;
            }
            if exited.len() == 2 {
                break;
            }
        }
        assert!(verified, "PTY output missing, ready = {ready:?}");
        exited.sort_unstable();
        assert_eq!(exited, [1, 2]);
    }
}
