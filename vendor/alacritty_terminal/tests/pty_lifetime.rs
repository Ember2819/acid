//! The PTY and its thread follow the terminal, not what the program does with its streams.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::fd::AsRawFd;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::tty::{self, Options, Shell};

/// Descriptors, threads and children are counted for the whole process.
static ALONE: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    let guard = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    until("previous PTY readers to exit", || readers().is_empty());
    guard
}

#[derive(Clone)]
struct Listener(Sender<Event>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

struct Pane {
    term: Arc<FairMutex<Term<Listener>>>,
    tx: EventLoopSender,
    events: Receiver<Event>,
    pid: u32,
    // The app keeps a second handle as well.
    master: fs::File,
}

impl Drop for Pane {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
    }
}

fn options(program: &str, args: &[&str]) -> Options {
    let args = args.iter().map(|arg| arg.to_string()).collect();
    Options {
        shell: Some(Shell::new(program.into(), args)),
        drain_on_exit: true,
        ..Options::default()
    }
}

const SIZE: WindowSize = WindowSize { num_lines: 6, num_cols: 60, cell_width: 1, cell_height: 1 };

impl Pane {
    fn new(script: &str) -> Self {
        Self::with_arg(script, "")
    }

    fn with_arg(script: &str, arg: &str) -> Self {
        let (tx, events) = channel();
        let listener = Listener(tx);
        let size = TermSize::new(60, 6);
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &size, listener.clone())));
        let options = options("bash", &["--norc", "--noprofile", "-p", "-c", script, "bash", arg]);
        let pty = tty::new(&options, SIZE, 0).unwrap();
        let pid = pty.child().id();
        let master = pty.file().try_clone().unwrap();
        let driver = EventLoop::new(term.clone(), listener, pty, true, false).unwrap();
        let tx = driver.channel();
        driver.spawn();
        Self { term, tx, events, pid, master }
    }

    fn shows(&self, text: &str) -> bool {
        let term = self.term.lock();
        let screen: String = term.renderable_content().display_iter.map(|cell| cell.c).collect();
        screen.contains(text)
    }

    fn write(&self, text: &'static str) {
        self.tx.send(Msg::Input(text.as_bytes().into())).unwrap();
    }

    /// Wait until no process has the terminal open.
    fn wait_hangup(&self) {
        let mut poll = libc::pollfd { fd: self.master.as_raw_fd(), events: 0, revents: 0 };
        assert_eq!(unsafe { libc::poll(&mut poll, 1, 3000) }, 1, "still open");
        assert_ne!(poll.revents & libc::POLLHUP, 0);
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(3);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        sleep(Duration::from_millis(5));
    }
}

/// `None` once it is reaped.
fn state(pid: u32) -> Option<char> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(") ")?.1.chars().next()
}

/// Directories of the threads which read a PTY.
fn readers() -> Vec<std::path::PathBuf> {
    let tasks = fs::read_dir("/proc/self/task").unwrap().flatten().map(|task| task.path());
    tasks
        .filter(|task| {
            fs::read_to_string(task.join("comm")).is_ok_and(|name| name.trim() == "PTY reader")
        })
        .collect()
}

fn descriptors() -> usize {
    fs::read_dir("/proc/self/fd").unwrap().count()
}

const CLOSE: &str = "exec <&- >&- 2>&-";

#[test]
fn a_hangup_costs_nothing() {
    let _alone = alone();
    let pane = Pane::new(&format!("{CLOSE}; exec sleep 20"));
    pane.wait_hangup();
    sleep(Duration::from_millis(200));
    let reader = readers().pop().unwrap();
    // User and system time, then voluntary and involuntary context switches.
    let sample = || {
        let stat = fs::read_to_string(reader.join("stat")).unwrap();
        let stat: Vec<_> = stat.rsplit_once(") ").unwrap().1.split(' ').collect();
        let ticks = stat[11].parse::<u64>().unwrap() + stat[12].parse::<u64>().unwrap();
        let status = fs::read_to_string(reader.join("status")).unwrap();
        let switches = status.lines().filter(|line| line.contains("ctxt_switches"));
        let switches = switches.map(|line| line.split_whitespace().last().unwrap());
        (ticks, switches.map(|count| count.parse::<u64>().unwrap()).sum::<u64>())
    };
    let before = sample();
    sleep(Duration::from_secs(1));
    let after = sample();
    let used = (after.0 - before.0, after.1 - before.1);
    println!("in 1 s: {} ticks, {} context switches", used.0, used.1);
    assert_eq!(used, (0, 0));
    // Neither must a key nobody reads.
    pane.write("x");
    sleep(Duration::from_millis(200));
    let before = sample();
    sleep(Duration::from_millis(500));
    assert_eq!(sample(), before);
}

#[test]
fn shows_the_last_output_before_a_hangup() {
    let _alone = alone();
    let pane = Pane::new(&format!("seq 20000; printf LAST; {CLOSE}; exec sleep 20"));
    until("the last output", || pane.shows("20000") && pane.shows("LAST"));
}

#[test]
fn keeps_output_read_while_the_screen_is_in_use() {
    let _alone = alone();
    for end in [&*format!("{CLOSE}; exec sleep 20"), "exit"] {
        let pane = Pane::new(&format!("sleep .2; printf LAST; {end}"));
        let screen = pane.term.lock();
        sleep(Duration::from_millis(500));
        while pane.events.try_recv().is_ok() {}
        drop(screen);
        until(end, || pane.shows("LAST"));
        let event = pane.events.recv_timeout(Duration::from_secs(1));
        assert!(event.is_ok(), "{end}: nobody was told");
    }
}

#[test]
fn a_reopened_terminal_works() {
    let _alone = alone();
    let pane = Pane::new(&format!(
        "T=$(tty); {CLOSE}; sleep .3
        for i in $(seq 300); do echo $i >$T; done; printf BACK >$T; sleep .3
        read line <$T; printf \"GOT $line\" >$T; sleep 20"
    ));
    pane.wait_hangup();
    until("output", || pane.shows("BACK"));
    sleep(Duration::from_millis(400));
    pane.write("typed\n");
    until("input", || pane.shows("GOT typed"));
}

#[test]
fn interrupts_a_program_without_streams() {
    let _alone = alone();
    let pane = Pane::new(&format!("{CLOSE}; exec sleep 20"));
    pane.wait_hangup();
    sleep(Duration::from_millis(100));
    // A failed resize would end this process.
    pane.tx.send(Msg::Resize(SIZE)).unwrap();
    pane.write("\x03");
    until("the program to end", || state(pane.pid).is_none());
}

#[test]
fn closing_never_waits_for_the_program() {
    let _alone = alone();
    sleep(Duration::from_millis(100));
    let before = (descriptors(), readers().len());
    let pane = Pane::new("trap '' HUP; printf READY; exec sleep 1.5");
    until("the trap", || pane.shows("READY"));
    let pid = pane.pid;
    drop(pane);
    // One temporary SIGCHLD socket pair can remain until the child exits.
    until("its thread and PTY", || descriptors() <= before.0 + 2 && readers().len() == before.1);
    assert!(state(pid).is_some_and(|s| s != 'Z'), "nohup is respected");
    until("the child to be reaped without another pane", || state(pid).is_none());
    until("the notification pipe to close", || descriptors() == before.0);
}

#[test]
fn closing_ends_a_stopped_leader() {
    let _alone = alone();
    let _witness = Pane::new("sleep 20");
    for close in ["", CLOSE] {
        let pane = Pane::new(&format!("{close}\nkill -STOP $$"));
        until("the stop", || state(pane.pid) == Some('T'));
        let pid = pane.pid;
        drop(pane);
        until("it to be reaped", || state(pid).is_none());
    }
}

#[test]
fn closing_hangs_up_once() {
    let _alone = alone();
    let _witness = Pane::new("sleep 20");
    let dir = std::env::temp_dir().join(format!("pty-lifetime-{}", std::process::id()));
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let log = dir.join("traps");
    let pipe = dir.join("traps.fifo");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    for _ in 0..8 {
        fs::write(&log, "").unwrap();
        // Keep running after a trap, without forking any children or depending
        // on the terminal staying readable.
        let script = r#"exec 3<>"$1.fifo"; trap 'echo hup >>"$1"' HUP; printf READY
            for i in {1..12}; do read -t .015 -u 3 || :; done"#;
        let pane = Pane::with_arg(script, log.to_str().unwrap());
        until("the trap", || pane.shows("READY"));
        let pid = pane.pid;
        drop(pane);
        until("the script to end", || state(pid).is_none());
        assert_eq!(fs::read_to_string(&log).unwrap(), "hup\n");
    }
    fs::remove_file(pipe).unwrap();
    fs::remove_file(log).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn unrelated_process_exits_do_not_wake_an_idle_reader() {
    use alacritty_terminal::tty::EventedReadWrite;
    use polling::{Event as Interest, Events, PollMode, Poller};
    use rustix::process::{Pid, PidfdFlags, pidfd_open};

    let _alone = alone();
    let mut pane = tty::new(&options("sleep", &["10"]), SIZE, 0).unwrap();
    // On older kernels and in some sandboxes the only option is SIGCHLD.
    if pidfd_open(Pid::from_child(pane.child()), PidfdFlags::empty()).is_err() {
        return;
    }

    let poll = Arc::new(Poller::new().unwrap());
    // SAFETY: the poller is dropped before the PTY, including on failure.
    unsafe { pane.register(&poll, Interest::readable(0), PollMode::Level).unwrap() };
    assert!(std::process::Command::new("true").status().unwrap().success());
    let mut events = Events::new();
    assert_eq!(poll.wait(&mut events, Some(Duration::from_millis(25))).unwrap(), 0);
    pane.deregister(&poll).unwrap();
}

#[test]
fn a_failed_start_leaves_nothing_open() {
    let _alone = alone();
    let before = descriptors();
    for _ in 0..5 {
        assert!(tty::new(&options("/nonexistent", &[]), SIZE, 0).is_err());
    }
    assert_eq!(descriptors(), before);
}
