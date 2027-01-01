//! A terminal whose program runs in another process, maybe on another computer.
//!
//! The side with the PTY parses the output and passes the same bytes on. The
//! other side parses them again, so selecting, searching and scrolling need
//! nothing from the network. It starts from a snapshot, which is taken while
//! the grid is locked and between two sequences: every byte is either in the
//! snapshot or follows it.
use super::*;
use crate::{
    agents::Provider,
    remote::{Link, ToServer},
};
use alacritty_terminal::{term::Snapshot, vte::ansi::Processor};
use serde::{Deserialize, Serialize};
use std::os::unix::process::ExitStatusExt;

/// The middle of a sequence is no place for a snapshot, but a program can stop
/// there for good.
const PATIENCE: Duration = Duration::from_millis(400);

/// One step in the life of a terminal, in the order in which it happened.
pub enum Piece<'a> {
    Snapshot(Size, &'a Snapshot),
    Output(&'a [u8]),
    /// A synchronized update took too long and is shown as it is.
    Flush,
    Resized(Size),
}

/// Someone who follows the output of terminals. Called on the thread that reads
/// the PTY, with the grid locked, so this must never wait.
pub trait Tap: Send + Sync {
    /// Returns whether to go on. Whoever cannot keep up asks for a new snapshot later.
    fn send(&self, id: Id, piece: &Piece) -> bool;
}

#[derive(Default)]
pub(super) struct Taps {
    // An idle shell should not retain the snapshots of disconnected windows.
    live: Vec<Weak<dyn Tap>>,
    waiting: Vec<(Instant, Weak<dyn Tap>)>,
    recoveries: u64,
}

pub(super) struct Tapped {
    /// Saves everyone else the lock.
    any: AtomicBool,
    /// The parser is between two sequences. Only changes while the grid is locked.
    settled: AtomicBool,
    taps: Mutex<Taps>,
}

impl Default for Tapped {
    fn default() -> Self {
        Self {
            any: AtomicBool::new(false),
            settled: AtomicBool::new(true),
            taps: Mutex::default(),
        }
    }
}

impl Taps {
    fn send(&mut self, id: Id, piece: &Piece) {
        self.live
            .retain(|tap| tap.upgrade().is_some_and(|tap| tap.send(id, piece)));
    }

    fn begin(&mut self, id: Id, size: Size, term: &Term<Proxy>) {
        self.recoveries = term.recoveries();
        let snapshot = term.snapshot();
        let piece = Piece::Snapshot(size, &snapshot);
        for (_, tap) in self.waiting.drain(..) {
            if tap.upgrade().is_some_and(|tap| tap.send(id, &piece)) {
                self.live.push(tap);
            }
        }
    }
}

impl Tapped {
    /// `bytes` were parsed just now. None at all stand for a flush.
    pub(super) fn parsed(
        &self,
        id: Id,
        size: Size,
        term: &Term<Proxy>,
        bytes: &[u8],
        settled: bool,
    ) {
        self.settled.store(settled, Ordering::Release);
        if !self.any.load(Ordering::Acquire) {
            return;
        }
        let mut taps = self.taps.lock().unwrap();
        taps.send(
            id,
            &match bytes {
                [] => Piece::Flush,
                bytes => Piece::Output(bytes),
            },
        );
        if term.recoveries() != taps.recoveries {
            // Only this side knows which program is in front.
            taps.recoveries = term.recoveries();
            let now = Instant::now();
            let live = std::mem::take(&mut taps.live);
            taps.waiting.extend(live.into_iter().map(|tap| (now, tap)));
        }
        if settled && !taps.waiting.is_empty() {
            taps.begin(id, size, term);
        }
    }

    pub(super) fn resized(&self, id: Id, size: Size) {
        if self.any.load(Ordering::Acquire) {
            let mut taps = self.taps.lock().unwrap();
            taps.send(id, &Piece::Resized(size));
        }
    }
}

/// What only the side with the process can know.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub live: bool,
    pub title: String,
    pub process: String,
    #[serde(with = "crate::remote::path")]
    pub cwd: PathBuf,
    pub cli: Option<Provider>,
    pub starting_after: Option<Id>,
    pub program: Program,
    pub activity: Activity,
    pub foreground_job: bool,
    pub custom_command: bool,
    pub hold: bool,
    /// As `wait` reports it.
    pub exited: Option<i32>,
    /// A command that is about to be typed keeps the user's input out.
    pub starting: bool,
    pub ready: Result<(), Hold>,
    pub refuses: bool,
    pub quiet: bool,
    pub expecting: bool,
    /// Counts pastes that were dropped, because their program had gone.
    pub dropped: u64,
}

/// The other side of a mirrored terminal.
pub(super) struct Remote {
    pub link: Link,
    pub facts: Facts,
    /// The size that was asked for. The grid follows once the program knows it.
    pub wanted: Size,
}

/// Keeps the grid of a mirror up to date, away from the thread of the window.
pub struct Feed {
    term: Arc<FairMutex<Term<Proxy>>>,
    proxy: Proxy,
    parser: Processor,
}

impl Feed {
    pub fn output(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut *self.term.lock(), bytes);
        if self.parser.sync_bytes_count() < bytes.len() {
            self.proxy.send_event(Event::Wakeup);
        }
    }

    pub fn flush(&mut self) {
        if self.parser.sync_timeout().sync_timeout().is_some() {
            self.parser.stop_sync(&mut *self.term.lock());
        }
        self.proxy.send_event(Event::Wakeup);
    }

    pub fn resized(&mut self, size: Size) {
        {
            let mut term = self.term.lock();
            self.proxy.replies.settings.lock().unwrap().0 = size;
            term.resize(size);
        }
        self.proxy.send_event(Event::Wakeup);
    }

    pub fn replace(&mut self, size: Size, snapshot: &Snapshot) {
        self.parser = Processor::new();
        {
            let mut term = self.term.lock();
            let mut next = Term::restore(term.options().clone(), snapshot, self.proxy.clone());
            next.is_focused = term.is_focused;
            *term = next;
            self.proxy.replies.settings.lock().unwrap().0 = size;
        }
        self.proxy.send_event(Event::Wakeup);
    }
}

impl Terminal {
    /// Follow this terminal from now on, starting with a snapshot.
    pub fn tap(&self, tap: Arc<dyn Tap>) {
        let term = self.term.lock();
        let tapped = &self.mailbox.tapped;
        let mut taps = tapped.taps.lock().unwrap();
        tapped.any.store(true, Ordering::Release);
        taps.live.retain(|old| old.strong_count() > 0);
        taps.waiting.push((Instant::now(), Arc::downgrade(&tap)));
        if tapped.settled.load(Ordering::Acquire) {
            taps.begin(self.id, self.size, &term);
        }
    }

    /// Whether someone still waits for a good moment. After a while, any will do.
    pub fn hurry_taps(&self) -> bool {
        let tapped = &self.mailbox.tapped;
        if !tapped.any.load(Ordering::Acquire) {
            return false;
        }
        let term = self.term.lock();
        let mut taps = tapped.taps.lock().unwrap();
        let mut waiting = taps.waiting.iter();
        if waiting.any(|(since, _)| since.elapsed() >= PATIENCE) {
            taps.begin(self.id, self.size, &term);
        }
        !taps.waiting.is_empty()
    }

    /// The grid changed without any output.
    pub(super) fn begin_again(&self, term: &Term<Proxy>) {
        let tapped = &self.mailbox.tapped;
        if tapped.any.load(Ordering::Acquire) {
            let mut taps = tapped.taps.lock().unwrap();
            let live = std::mem::take(&mut taps.live);
            let now = Instant::now();
            taps.waiting.extend(live.into_iter().map(|tap| (now, tap)));
            if tapped.settled.load(Ordering::Acquire) {
                taps.begin(self.id, self.size, term);
            }
        }
    }

    pub fn facts(&self) -> Facts {
        Facts {
            live: self.master.is_some(),
            title: self.title.clone(),
            process: self.process.clone(),
            cwd: self.cwd.clone(),
            cli: self.cli,
            starting_after: self.starting_after,
            program: self.program.clone(),
            activity: self.activity.clone(),
            foreground_job: self.foreground_job,
            custom_command: self.custom_command,
            hold: self.hold,
            exited: self.exited.map(ExitStatusExt::into_raw),
            starting: self.pending_cli.is_some(),
            ready: self.ready_for_prompt(),
            refuses: self.refuses(),
            quiet: self.quiet(),
            expecting: self.expecting(),
            dropped: self.dropped,
        }
    }

    pub fn mirror(
        id: Id,
        size: Size,
        snapshot: &Snapshot,
        facts: Facts,
        sender: Sender<Id>,
        link: Link,
    ) -> (Self, Feed) {
        let (mut terminal, proxy) =
            Self::buffer(id, facts.cwd.clone(), size, Theme::default(), sender);
        let mut feed = Feed {
            term: terminal.term.clone(),
            proxy,
            parser: Processor::new(),
        };
        feed.replace(size, snapshot);
        terminal.remote = Some(Remote {
            link,
            facts: facts.clone(),
            wanted: size,
        });
        terminal.learn(facts);
        (terminal, feed)
    }

    pub fn is_mirror(&self) -> bool {
        self.remote.is_some()
    }

    /// Returns whether anything may look different.
    pub fn learn(&mut self, facts: Facts) -> bool {
        let Some(remote) = &mut self.remote else {
            return false;
        };
        if facts.dropped > remote.facts.dropped {
            self.held.get_mut().cancel_all();
            self.paste_error = Some(PASTE_DROPPED);
        }
        let changed = facts != remote.facts;
        remote.facts = facts.clone();
        if !facts.live {
            self.held.get_mut().cancel_all();
            self.paste_error = None;
        }
        self.title = facts.title;
        self.process = facts.process;
        self.cwd = facts.cwd;
        self.cli = facts.cli;
        self.starting_after = facts.starting_after;
        self.program = facts.program;
        self.activity = facts.activity;
        self.foreground_job = facts.foreground_job;
        self.custom_command = facts.custom_command;
        self.hold = facts.hold;
        self.exited = facts.exited.map(ExitStatus::from_raw);
        self.cache = None;
        changed
    }

    /// The connection is gone, so nothing that is typed would arrive.
    pub fn lose(&mut self) {
        if let Some(remote) = &mut self.remote {
            remote.facts.live = false;
        }
        self.held.get_mut().cancel_all();
    }

    /// The connection is back. The other side has forgotten what this window told it.
    pub fn found(&mut self) {
        let focused = self.term.lock().is_focused;
        if let Some(remote) = &mut self.remote {
            // Asks for its size again with the next frame.
            remote.wanted.columns = 0;
        }
        if focused {
            self.tell(|id| ToServer::Focus(id, true));
        }
    }

    /// Whether there is a program that can still read input.
    pub(super) fn live(&self) -> bool {
        match &self.remote {
            Some(remote) => remote.facts.live,
            None => self.master.is_some(),
        }
    }

    pub(super) fn tell(&self, message: impl FnOnce(Id) -> ToServer) -> bool {
        let Some(remote) = &self.remote else {
            return false;
        };
        remote.link.send(&message(self.id));
        true
    }

    /// The user has seen what this terminal wanted to show.
    pub fn acknowledge(&mut self) {
        let before = self.activity.mark();
        self.activity.acknowledge();
        if before != self.activity.mark() {
            self.tell(ToServer::Seen);
        }
    }

    /// For a paste that a window of another process began, see `paste_target`.
    pub fn mark_paste(&mut self, ticket: (u64, u64)) {
        let target = self.paste_target();
        self.draft.paste();
        self.unfinished_input = true;
        self.last_key = Some(Instant::now());
        self.marks.push((ticket, target));
        // Pastes that never arrived.
        if self.marks.len() > 2 * crate::paste::MAX_PENDING {
            self.marks.remove(0);
        }
    }

    pub fn paste_marked(&mut self, ticket: (u64, u64), text: String) {
        let at = self.marks.iter().position(|(own, _)| *own == ticket);
        let target = at.map(|i| self.marks.remove(i).1);
        if let Some(target) = target.filter(|t| self.accepts_target(*t)) {
            self.prepare_input();
            self.deliver(Input::Paste(text, target));
        } else {
            self.dropped += 1;
        }
    }

    /// A Return already on the wire must never submit a command missing its paste.
    pub fn typed_after_paste(&mut self, bytes: Vec<u8>, dropped: u64) {
        if dropped == self.dropped {
            self.input(bytes);
        }
    }
}
