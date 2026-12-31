//! Exercise the real polling loop. No scheduling delays are needed: wait for
//! the simulated PTY's EAGAIN or inject the job's final write at the exact
//! moment the parser recognizes that the shell has regained the terminal.

use std::os::unix::net::UnixStream;
use std::sync::Mutex;

use super::*;
use crate::event::{OnResize, WindowSize};
use crate::index::{Column, Line};
use crate::term::{test::TermSize, Config, TermMode};
use crate::tty::{ChildEvent, EventedPty, EventedReadWrite};

const TIMEOUT: Duration = Duration::from_secs(5);
const RESTORE: &[u8] = b"PRIVATE\r\n\x1b[?1000l\x1b[?1049lready";

#[derive(Clone)]
struct Shell {
    ready: Sender<()>,
    job: Arc<Mutex<Option<UnixStream>>>,
}

impl EventListener for Shell {
    fn shell_in_foreground(&self) -> Option<bool> {
        if let Some(mut job) = self.job.lock().unwrap().take() {
            job.write_all(RESTORE).unwrap();
        }
        Some(true)
    }

    fn send_event(&self, event: Event) {
        if matches!(event, Event::Wakeup) {
            let _ = self.ready.send(());
        }
    }
}

struct Pty {
    stream: UnixStream,
    drained: Sender<()>,
}

impl Read for Pty {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.stream.read(buf);
        if let Err(e) = &result {
            if e.kind() == ErrorKind::WouldBlock {
                let _ = self.drained.send(());
            }
        }
        result
    }
}

impl EventedReadWrite for Pty {
    type Reader = Self;
    type Writer = UnixStream;

    unsafe fn register(
        &mut self,
        p: &Arc<Poller>,
        mut e: PollingEvent,
        m: PollMode,
    ) -> io::Result<()> {
        e.key = tty::PTY_READ_WRITE_TOKEN;
        // SAFETY: the event loop keeps the registered stream until deregistration.
        unsafe { p.add_with_mode(&self.stream, e, m) }
    }

    fn reregister(&mut self, p: &Arc<Poller>, mut e: PollingEvent, m: PollMode) -> io::Result<()> {
        e.key = tty::PTY_READ_WRITE_TOKEN;
        p.modify_with_mode(&self.stream, e, m)
    }

    fn deregister(&mut self, p: &Arc<Poller>) -> io::Result<()> {
        p.delete(&self.stream)
    }

    fn reader(&mut self) -> &mut Self {
        self
    }

    fn writer(&mut self) -> &mut UnixStream {
        &mut self.stream
    }
}

impl EventedPty for Pty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        None
    }
}

impl OnResize for Pty {
    fn on_resize(&mut self, _: WindowSize) {}
}

#[derive(PartialEq)]
enum Case {
    BusyGrid,
    SyncTimeout,
    ReadLimit,
}

fn run(case: Case) {
    let (mut job, stream) = UnixStream::pair().unwrap();
    stream.set_nonblocking(true).unwrap();
    let (drained, drain) = mpsc::channel();
    let (ready, wake) = mpsc::channel();
    let late = (case != Case::ReadLimit).then(|| job.try_clone().unwrap());
    let shell = Shell { ready, job: Arc::new(Mutex::new(None)) };
    let mut term = Term::new(Config::default(), &TermSize::new(30, 5), shell.clone());
    let mut parser = ansi::Processor::<ansi::StdSyncHandler>::new();
    // Simulate an active process whose failure is reported by the original
    // shell. This hint is discarded if the process exits its screen normally.
    parser.advance(&mut term, b"saved\r\n\x1b]133;C\x07\x1b[?1049h\x1b[?1000h");
    *shell.job.lock().unwrap() = late;
    let mut bytes = Vec::new();
    if case == Case::SyncTimeout {
        bytes.extend_from_slice(b"\x1b[?2026h");
    }
    bytes.extend_from_slice(b"\x1b]133;D;255\x07");
    if case == Case::ReadLimit {
        bytes.extend_from_slice(b"ready");
        bytes.resize(MAX_LOCKED_READ, 0);
    }
    job.write_all(&bytes).unwrap();

    let term = Arc::new(FairMutex::new(term));
    let renderer = (case == Case::BusyGrid).then(|| term.lock());
    let driver =
        EventLoop::new(term.clone(), shell, Pty { stream, drained }, false, false).unwrap();
    let sender = driver.channel();
    let reader = driver.spawn();
    if renderer.is_some() {
        drain.recv_timeout(TIMEOUT).unwrap();
    }
    drop(renderer);
    loop {
        wake.recv_timeout(TIMEOUT).unwrap();
        if !term.lock().mode().contains(TermMode::ALT_SCREEN) {
            break;
        }
    }
    sender.send(Msg::Shutdown).unwrap();
    reader.join().unwrap();
    let term = term.lock();
    let rows: Vec<_> = (0..5)
        .map(|row| {
            (0..30)
                .map(|col| term.grid()[Line(row)][Column(col)].c)
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect();
    assert_eq!(rows, ["saved", "ready", "", "", ""]);
}

#[test]
fn job_finishes_while_the_renderer_holds_the_grid() {
    run(Case::BusyGrid);
}

#[test]
fn job_finishes_while_the_last_frame_is_synchronized() {
    run(Case::SyncTimeout);
}

#[test]
fn last_prompt_byte_at_the_read_limit_needs_no_further_output() {
    run(Case::ReadLimit);
}
