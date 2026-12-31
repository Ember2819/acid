//! Watch each shell separately. A pane can be closed while its child is still running.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::Child;
use std::time::Duration;

use log::error;
use parking_lot::Mutex;
use rustix::process::{Pid, Signal, kill_process};
use signal_hook::iterator::Signals;
use signal_hook::low_level::{pipe as signal_pipe, unregister};
use signal_hook::{SigId, consts::SIGCHLD};

pub(super) struct Watch {
    pub fd: File,
    signal: Option<SigId>,
}

impl Watch {
    /// Install the fallback before spawn, so even an immediate exit is observable.
    pub fn new() -> io::Result<Self> {
        let (sender, recv) = UnixStream::pair()?;
        recv.set_nonblocking(true)?;
        let signal = signal_pipe::register(SIGCHLD, sender)?;
        Ok(Self { fd: OwnedFd::from(recv).into(), signal: Some(signal) })
    }

    /// Linux can report just this child's death, with one descriptor and without
    /// waking every other terminal on every SIGCHLD. A pidfd can also be opened
    /// for an exited child up to the point it is reaped.
    #[cfg(target_os = "linux")]
    pub fn follow(&mut self, child: &Child) {
        use rustix::process::{PidfdFlags, pidfd_open};

        if let Ok(fd) = pidfd_open(Pid::from_child(child), PidfdFlags::empty()) {
            self.unregister();
            self.fd = fd.into();
        }
    }

    pub fn ready(&mut self) -> bool {
        if self.signal.is_none() {
            return true;
        }

        match self.fd.read(&mut [0u8; 128]) {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => false,
            Err(e) => {
                error!("Error reading SIGCHLD pipe: {e}");
                false
            },
        }
    }

    /// Signal a child which has not been reaped yet.
    pub fn hangup(&self, pid: Pid) {
        for signal in [Signal::HUP, Signal::CONT] {
            #[cfg(target_os = "linux")]
            if self.signal.is_none() {
                let _ = rustix::process::pidfd_send_signal(&self.fd, signal);
                continue;
            }
            let _ = kill_process(pid, signal);
        }
    }

    /// Wait only on the PTY reader, and only for a bounded time. A shell may
    /// have a trap for HUP or choose to ignore it altogether.
    pub fn await_exit(&self, child: &mut Child) {
        if self.signal.is_none() {
            let mut poll =
                libc::pollfd { fd: self.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: poll points to one initialized entry and the pidfd stays open.
            unsafe { libc::poll(&mut poll, 1, 50) };
        } else {
            // The fallback SIGCHLD pipe can also wake for unrelated children.
            for _ in 0..25 {
                if !running(child) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    fn unregister(&mut self) {
        if let Some(id) = self.signal.take() {
            unregister(id);
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.unregister();
    }
}

/// Outliving a window is legitimate for e.g. nohup. Keep only the process handle,
/// never its PTY, reader, scrollback or poller. Use one temporary waiter even if
/// many such tabs close. It must work after the last live pane becomes read-only.
struct Retired {
    children: Vec<Child>,
    watching: bool,
}

static RETIRED: Mutex<Retired> = Mutex::new(Retired { children: Vec::new(), watching: false });

pub(super) fn running(child: &mut Child) -> bool {
    loop {
        match child.try_wait() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Ok(None) => return true,
            _ => return false,
        }
    }
}

pub(super) fn retire(mut child: Child) {
    let mut list = RETIRED.lock();
    // Check while holding the lock. Otherwise the waiter could consume this
    // child's signal after the first try_wait but before the child is listed.
    if running(&mut child) {
        list.children.push(child);
    }
    if !list.watching && !list.children.is_empty() {
        match std::thread::Builder::new().name("PTY reaper".into()).spawn(reap) {
            Ok(_) => list.watching = true,
            Err(e) => {
                error!("Starting child reaper: {e}");
                list.children.retain_mut(running);
            },
        }
    }
}

fn reap() {
    // Register first, then check every child. An exit between the check and the
    // wait is recorded in the signal pipe. Wait only for children we own.
    let mut signals = Signals::new([SIGCHLD]).ok();
    loop {
        {
            let mut list = RETIRED.lock();
            list.children.retain_mut(running);
            if list.children.is_empty() {
                list.watching = false;
                return;
            }
        }
        if let Some(signals) = &mut signals {
            signals.wait().next();
        } else {
            // Under descriptor pressure the notification pipe can be unavailable.
            std::thread::sleep(Duration::from_millis(250));
            signals = Signals::new([SIGCHLD]).ok();
        }
    }
}
