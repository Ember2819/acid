//! The main event loop which performs I/O on the pseudoterminal.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::fmt::{self, Display, Formatter};
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::num::NonZeroUsize;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use log::error;
use polling::{Event as PollingEvent, Events, PollMode, Poller};

use crate::event::{self, Event, EventListener, WindowSize};
use crate::sync::FairMutex;
use crate::term::Term;
use crate::{thread, tty};
use vte::ansi;

/// Max bytes to read from the PTY before forced terminal synchronization.
pub(crate) const READ_BUFFER_SIZE: usize = 0x10_0000;

/// Max bytes to read from the PTY while the terminal is locked.
const MAX_LOCKED_READ: usize = u16::MAX as usize;

/// Messages that may be sent to the `EventLoop`.
#[derive(Debug)]
pub enum Msg {
    /// Data that should be written to the PTY.
    Input(Cow<'static, [u8]>),

    /// An answer to a query of the program, written like `Input`. The token is dropped once the
    /// PTY took all of it, so that the sender can tell how many answers are still waiting.
    Reply(String, Weak<()>),

    /// Indicates that the `EventLoop` should shut down, as Alacritty is shutting down.
    Shutdown,

    /// The shell still owns its job table. Release the token once it has had a
    /// chance to notify its jobs, so the last window can finish shutting down.
    ShutdownShell(Arc<()>),

    /// Instruction to resize the PTY.
    Resize(WindowSize),
}

/// The main event loop.
///
/// Handles all the PTY I/O and runs the PTY parser which updates terminal
/// state.
pub struct EventLoop<T: tty::EventedPty, U: EventListener> {
    poll: Arc<Poller>,
    pty: T,
    rx: PeekableReceiver<Msg>,
    tx: Sender<Msg>,
    terminal: Arc<FairMutex<Term<U>>>,
    event_proxy: U,
    drain_on_exit: bool,
    ref_test: bool,
}

impl<T, U> EventLoop<T, U>
where
    T: tty::EventedPty + event::OnResize + Send + 'static,
    U: EventListener + Send + 'static,
{
    /// Create a new event loop.
    pub fn new(
        terminal: Arc<FairMutex<Term<U>>>,
        event_proxy: U,
        pty: T,
        drain_on_exit: bool,
        ref_test: bool,
    ) -> io::Result<EventLoop<T, U>> {
        let (tx, rx) = mpsc::channel();
        let poll = Poller::new()?.into();
        Ok(EventLoop {
            poll,
            pty,
            tx,
            rx: PeekableReceiver::new(rx),
            terminal,
            event_proxy,
            drain_on_exit,
            ref_test,
        })
    }

    pub fn channel(&self) -> EventLoopSender {
        EventLoopSender { sender: self.tx.clone(), poller: self.poll.clone() }
    }

    /// Drain the channel.
    ///
    /// Returns `false` when a shutdown message was received.
    fn drain_recv_channel(&mut self, state: &mut State) -> bool {
        while let Some(msg) = self.rx.recv() {
            match msg {
                Msg::Input(input) => state.write_list.push_back(Writing::new(input, None)),
                Msg::Reply(reply, token) => {
                    let reply = reply.into_bytes().into();
                    state.write_list.push_back(Writing::new(reply, Some(token)));
                },
                Msg::Resize(window_size) => self.pty.on_resize(window_size),
                Msg::Shutdown => return false,
                Msg::ShutdownShell(_guard) => {
                    self.pty.hangup_shell();
                    return false;
                },
            }
        }

        true
    }

    #[inline]
    fn pty_read<X>(
        &mut self,
        state: &mut State,
        buf: &mut [u8],
        mut writer: Option<&mut X>,
    ) -> io::Result<()>
    where
        X: Write,
    {
        let mut unprocessed = 0;
        let mut processed = 0;
        let mut result = Ok(());

        // Reserve the next terminal lock for PTY reading.
        let _terminal_lease = Some(self.terminal.lease());
        let mut terminal = None;
        // Only an empty read *after* seeing the shell can confirm its return.
        let confirming = std::mem::take(&mut state.confirm_recovery);

        loop {
            // Drain bytes already in hand even if the reader hangs up while the
            // grid is busy. Once the read stops making progress, block on the
            // grid instead of spinning on EAGAIN or EIO.
            let drained = match self.pty.reader().read(&mut buf[unprocessed..]) {
                Ok(0) => true,
                Ok(got) => {
                    unprocessed += got;
                    false
                },
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == ErrorKind::WouldBlock => true,
                Err(err) => {
                    result = Err(err);
                    true
                },
            };
            if unprocessed == 0 {
                if (processed != 0 || confirming) && state.parser.sync_bytes_count() == 0 {
                    let terminal = terminal.get_or_insert_with(|| self.terminal.lock_unfair());
                    let before = terminal.recoveries();
                    terminal.finish_pty_read();
                    if terminal.recoveries() != before {
                        self.event_proxy
                            .parsed(terminal, &[], state.parser.settled());
                    }
                }
                break;
            }

            // Attempt to lock the terminal.
            let terminal = match &mut terminal {
                Some(terminal) => terminal,
                None => terminal.insert(match self.terminal.try_lock_unfair() {
                    None if drained || unprocessed >= READ_BUFFER_SIZE => self.terminal.lock_unfair(),
                    None => continue,
                    Some(terminal) => terminal,
                }),
            };

            // Write a copy of the bytes to the ref test file.
            if let Some(writer) = &mut writer {
                writer.write_all(&buf[..unprocessed]).unwrap();
            }

            // Parse the incoming bytes.
            state.parser.advance(&mut **terminal, &buf[..unprocessed]);
            self.event_proxy
                .parsed(terminal, &buf[..unprocessed], state.parser.settled());

            processed += unprocessed;
            unprocessed = 0;

            // The first drain may predate both the grid lock and the end
            // of the job. In that case check for a queued screen restore.
            if processed >= MAX_LOCKED_READ {
                // Yield the lock even if the last byte landed exactly on our
                // budget. We still need a drain check without further input.
                state.confirm_recovery =
                    terminal.recovery_pending() && state.parser.sync_bytes_count() == 0;
                break;
            }
            if drained && !terminal.recovery_pending() {
                break;
            }
        }

        // Queue terminal redraw unless all processed bytes were synchronized.
        if state.parser.sync_bytes_count() < processed && processed > 0 {
            self.event_proxy.send_event(Event::Wakeup);
        }

        result
    }

    #[inline]
    fn pty_write(&mut self, state: &mut State) -> io::Result<()> {
        state.ensure_next();

        'write_many: while let Some(mut current) = state.take_current() {
            'write_one: loop {
                match self.pty.writer().write(current.remaining_bytes()) {
                    Ok(0) => {
                        state.set_current(Some(current));
                        break 'write_many;
                    },
                    Ok(n) => {
                        current.advance(n);
                        if current.finished() {
                            state.goto_next();
                            break 'write_one;
                        }
                    },
                    Err(err) => {
                        state.set_current(Some(current));
                        match err.kind() {
                            ErrorKind::Interrupted | ErrorKind::WouldBlock => break 'write_many,
                            _ => return Err(err),
                        }
                    },
                }
            }
        }

        Ok(())
    }

    pub fn spawn(self) -> JoinHandle<(Self, State)> {
        thread::spawn_named("PTY reader", move || self.run())
    }

    /// Run on a preallocated reader thread. Callers can reserve one before
    /// spawning the child process so a thread limit cannot strand a new PTY.
    pub fn run(mut self) -> (Self, State) {
        let mut state = State::default();
        let mut buf = vec![0u8; READ_BUFFER_SIZE];

        // While no process has the PTY open, the kernel reports a hangup without end. Only hear
        // about changes then. Everything written after a reopen is one.
        let mut hung_up = false;
        let mut poll_opts = PollMode::Level;
        let mut interest = PollingEvent::readable(0);

        // Register TTY through EventedRW interface.
        if let Err(err) = unsafe { self.pty.register(&self.poll, interest, poll_opts) } {
            error!("Event loop registration error: {err}");
            self.terminal.lock().exit();
            return (self, state);
        }

        let mut events = Events::with_capacity(NonZeroUsize::new(1024).unwrap());

        let mut pipe = if self.ref_test {
            Some(File::create("./alacritty.recording").expect("create alacritty recording"))
        } else {
            None
        };

        let shutdown = 'event_loop: loop {
            // Wakeup the event loop when a synchronized update timeout was reached.
            let timeout = if state.confirm_recovery {
                Some(Duration::ZERO)
            } else {
                state.parser.sync_timeout().sync_timeout()
                    .map(|st| st.saturating_duration_since(Instant::now()))
            };

            events.clear();
            if let Err(err) = self.poll.wait(&mut events, timeout) {
                match err.kind() {
                    ErrorKind::Interrupted => continue,
                    _ => {
                        error!("Event loop polling error: {err}");
                        break 'event_loop false;
                    },
                }
            }

            // Handle synchronized update timeout.
            if events.is_empty() && self.rx.peek().is_none() {
                if !state.confirm_recovery {
                    let mut terminal = self.terminal.lock();
                    state.parser.stop_sync(&mut *terminal);
                    self.event_proxy
                        .parsed(&mut terminal, &[], state.parser.settled());
                    state.confirm_recovery = terminal.recovery_pending();
                }
                if state.confirm_recovery {
                    // The poll may predate the shell's return. Errors persist
                    // and are handled with the next readable event.
                    let _ = self.pty_read(&mut state, &mut buf, pipe.as_mut());
                }
                self.event_proxy.send_event(Event::Wakeup);
                continue;
            }

            // Handle channel events, if there are any.
            if !self.drain_recv_channel(&mut state) {
                break true;
            }

            for event in events.iter() {
                match event.key {
                    tty::PTY_CHILD_EVENT_TOKEN => {
                        if let Some(tty::ChildEvent::Exited(status)) =
                            self.pty.next_child_event()
                        {
                            if let Some(status) = status {
                                self.event_proxy.send_event(Event::ChildExit(status));
                            }
                            if self.drain_on_exit {
                                let _ = self.pty_read(&mut state, &mut buf, pipe.as_mut());
                            }
                            break 'event_loop false;
                        }
                    },

                    tty::PTY_READ_WRITE_TOKEN => {
                        #[cfg(not(target_os = "linux"))]
                        if event.is_interrupt() {
                            // Don't try to do I/O on a dead PTY.
                            continue;
                        }

                        // A hangup can come with unread output, so it is `read` which tells
                        // when that is over. The child may live on without its terminal.
                        hung_up = false;
                        if event.readable {
                            if let Err(err) = self.pty_read(&mut state, &mut buf, pipe.as_mut())
                            {
                                hung_up = is_hangup(&err);
                                if !hung_up {
                                    error!("Error reading from PTY in event loop: {err}");
                                    break 'event_loop false;
                                }
                            }
                        }

                        if event.writable {
                            if let Err(err) = self.pty_write(&mut state) {
                                hung_up = is_hangup(&err);
                                if !hung_up {
                                    error!("Error writing to PTY in event loop: {err}");
                                    break 'event_loop false;
                                }
                            }
                        }
                    },
                    _ => (),
                }
            }

            // Register write interest or a hangup if necessary. Each time the kernel then
            // reports a hangup again, so not without a change.
            let needs_write = state.needs_write();
            let mode = if hung_up { PollMode::Edge } else { PollMode::Level };
            if needs_write != interest.writable || mode != poll_opts {
                interest.writable = needs_write;
                poll_opts = mode;

                // Re-register with new interest.
                if let Err(err) = self.pty.reregister(&self.poll, interest, poll_opts) {
                    error!("Event loop registration error: {err}");
                    break false;
                }
            }
        };

        // An I/O failure must not leave an apparently live, unresponsive pane.
        if !shutdown {
            self.terminal.lock().exit();
            self.event_proxy.send_event(Event::Wakeup);
        }

        // The evented instances are not dropped here so deregister them explicitly.
        let _ = self.pty.deregister(&self.poll);

        (self, state)
    }
}

/// On Linux, I/O on the master side of a PTY fails with `EIO` while no process has it open.
fn is_hangup(err: &io::Error) -> bool {
    cfg!(target_os = "linux") && err.raw_os_error() == Some(libc::EIO)
}

/// Helper type which tracks how much of a buffer has been written.
struct Writing {
    source: Cow<'static, [u8]>,
    written: usize,
    _token: Option<Weak<()>>,
}

pub struct Notifier(pub EventLoopSender);

impl event::Notify for Notifier {
    fn notify<B>(&self, bytes: B)
    where
        B: Into<Cow<'static, [u8]>>,
    {
        let bytes = bytes.into();
        // Terminal hangs if we send 0 bytes through.
        if bytes.is_empty() {
            return;
        }

        let _ = self.0.send(Msg::Input(bytes));
    }
}

impl event::OnResize for Notifier {
    fn on_resize(&mut self, window_size: WindowSize) {
        let _ = self.0.send(Msg::Resize(window_size));
    }
}

#[derive(Debug)]
pub enum EventLoopSendError {
    /// Error polling the event loop.
    Io(io::Error),

    /// Error sending a message to the event loop.
    Send(mpsc::SendError<Msg>),
}

impl Display for EventLoopSendError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            EventLoopSendError::Io(err) => err.fmt(f),
            EventLoopSendError::Send(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for EventLoopSendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            EventLoopSendError::Io(err) => err.source(),
            EventLoopSendError::Send(err) => err.source(),
        }
    }
}

#[derive(Clone)]
pub struct EventLoopSender {
    sender: Sender<Msg>,
    poller: Arc<Poller>,
}

impl EventLoopSender {
    pub fn send(&self, msg: Msg) -> Result<(), EventLoopSendError> {
        self.sender.send(msg).map_err(EventLoopSendError::Send)?;
        self.poller.notify().map_err(EventLoopSendError::Io)
    }
}

/// All of the mutable state needed to run the event loop.
///
/// Contains list of items to write, current write state, etc. Anything that
/// would otherwise be mutated on the `EventLoop` goes here.
#[derive(Default)]
pub struct State {
    write_list: VecDeque<Writing>,
    writing: Option<Writing>,
    parser: ansi::Processor,
    /// Nonblocking continuation after exhausting the PTY read budget.
    confirm_recovery: bool,
}

impl State {
    #[inline]
    fn ensure_next(&mut self) {
        if self.writing.is_none() {
            self.goto_next();
        }
    }

    #[inline]
    fn goto_next(&mut self) {
        self.writing = self.write_list.pop_front();
    }

    #[inline]
    fn take_current(&mut self) -> Option<Writing> {
        self.writing.take()
    }

    #[inline]
    fn needs_write(&self) -> bool {
        self.writing.is_some() || !self.write_list.is_empty()
    }

    #[inline]
    fn set_current(&mut self, new: Option<Writing>) {
        self.writing = new;
    }
}

impl Writing {
    #[inline]
    fn new(c: Cow<'static, [u8]>, token: Option<Weak<()>>) -> Writing {
        Writing { source: c, written: 0, _token: token }
    }

    #[inline]
    fn advance(&mut self, n: usize) {
        self.written += n;
    }

    #[inline]
    fn remaining_bytes(&self) -> &[u8] {
        &self.source[self.written..]
    }

    #[inline]
    fn finished(&self) -> bool {
        self.written >= self.source.len()
    }
}

struct PeekableReceiver<T> {
    rx: Receiver<T>,
    peeked: Option<T>,
}

impl<T> PeekableReceiver<T> {
    fn new(rx: Receiver<T>) -> Self {
        Self { rx, peeked: None }
    }

    fn peek(&mut self) -> Option<&T> {
        if self.peeked.is_none() {
            self.peeked = self.rx.try_recv().ok();
        }

        self.peeked.as_ref()
    }

    fn recv(&mut self) -> Option<T> {
        if self.peeked.is_some() {
            self.peeked.take()
        } else {
            match self.rx.try_recv() {
                Err(TryRecvError::Disconnected) => panic!("event loop channel closed"),
                res => res.ok(),
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod recovery_tests;
