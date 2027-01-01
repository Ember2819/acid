//! One in-memory multiplexer per user, graphical display and session name.
//! A second launch only asks it to show its window. No terminal input or
//! shell commands travel over this socket.
//!
//! A listener holds the session name until its owner exits. Connecting is the whole
//! request. A client may add the activation token its launcher gave it, since
//! only the owner can raise its window, and then stops writing. The owner
//! returns one byte once the UI has handled the request or the session has
//! reported why it can't. If the owner exits before answering, a launch can
//! start the session itself.
use crate::{
    agents::{MAX_WORKERS, Provider, Setup, Start},
    blueprint::Blueprint,
    remote::link::Place,
};
use anyhow::{Context, Result, bail, ensure};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::bind_socket;
#[cfg(target_os = "macos")]
pub use macos::{Listener, connect, directory, same_user};
#[cfg(target_os = "macos")]
use macos::{peer_pid, sessions_in};
#[cfg(target_os = "linux")]
use std::{
    collections::HashSet,
    mem::offset_of,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        linux::net::SocketAddrExt,
        unix::{
            fs::MetadataExt,
            net::{SocketAddr, UnixListener},
        },
    },
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{ffi::OsStrExt, net::UnixStream},
    path::PathBuf,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

const HELP: &str = "Acid — terminal multiplexer

Usage: acid [OPTIONS] [-- COMMAND [ARGS...]]
       acid ls | read | run | wait | type | key | close | agent | team | skill | stats
       acid serve | attach | sessions | machines | activity | recovery | automations

       acid doctor                 Check settings, display, skills and agent discovery
       acid ctl help               Control desktop windows, panes and menus
       acid machines               Discover servers on your tailnet
       acid machines install-command  Print one command for another Linux machine
       acid machines enable        Share this machine with approved clients
       acid --host ts:DEVICE       Open a paired server directly
       acid machines setup HOST    Install a matching server over SSH
       acid activity [--json]      All saved hosts and local sessions
       acid automations check      Check automation rules

  -s, --session NAME   Start or reconnect to a named session (default main)
      --host HOST      Use ts:DEVICE, an SSH host or local for a separate server.
                       Combine with -s, -d and -o. Use sessions on the host to list
                       these sessions, which keep running after the window closes
  -l, --list-sessions  List sessions on this display, one per line
      --layout NAME    Start from a saved layout (session defaults to NAME)
      --list-layouts   Print the names of saved layouts, one per line
  -d, --directory DIR  Initial working directory for a new session
  -t, --tabs N         Start a new session with N shells
  -o, --overview       Start in the live overview
      --agent NAME     Open an interactive CLI (codex, claude, opencode, copilot, pi, agy, grok, droid)
      --team NAME      Open linked CLI tabs for a manager and workers
      --workers N      Use 1 to 4 workers (default 2)
      --worker NAME    Worker CLI for --team, once for each worker that differs
                       from the one before (defaults to the manager CLI)
      --worktrees      Give each worker its own Git branch and checkout
      --auto-approve   Trust this team's folders for Codex workers only.
                       Does not approve commands or edits.
      --managed        Use read-only CLIs and enable separate batch jobs
      --allow-edits    Enable batch jobs and let workers edit (manager reads only)
      --ephemeral      Start independently, exit when the last window closes
      --hold           Keep a command's output open after the program exits
  -e, -- COMMAND ...   Run a program independently and return its exit status
  -V, --version        Print the version
  -h, --help           Show this message

Agent sessions default to the CLI name, or team-CLI for a managed team.
Use -s NAME for another session. Ctrl+Shift+L opens agents in a running window.

A layout opens fresh shells in its saved folders. If the session is running,
the same command reconnects to it and leaves its terminals alone.

Inside a session, acid ls lists its terminals and acid team its agents.
Ctrl+Alt+S opens skills and MCP servers for the selected terminal.
Ctrl+Shift+U shows token usage. Run acid stats for the same data in a shell.
acid skill install teaches coding agents these commands. See ls --help.

Close the main window to detach. Reopen Acid to resume the same session.
F1 shows commands. Ctrl+Shift+Q ends a session after confirmation.";

/// How long a launch waits for an owner, which may itself still be starting.
const LAUNCH_WAIT: Duration = Duration::from_secs(10);
const ACTIVATE_WAIT: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_millis(10);
/// How long an owner waits for a client to stop writing. Older ones never do.
const TOKEN_WAIT: Duration = Duration::from_millis(50);
/// Far above any known token, and small enough that sending one never blocks.
const TOKEN_LIMIT: usize = 1024;

#[derive(Debug)]
pub struct Options {
    pub name: String,
    pub directory: PathBuf,
    pub count: usize,
    pub layout: Option<String>,
    pub overview: bool,
    pub ephemeral: bool,
    pub hold: bool,
    pub command: Vec<String>,
    pub agent: Option<Start>,
    pub host: Option<Place>,
    pub resume: bool,
    pub focus: Option<u64>,
}

#[derive(Debug)]
enum Action {
    Run(Options),
    List,
    ListLayouts,
    Help,
    Version,
}

impl Options {
    pub fn parse() -> Result<Option<Self>> {
        let text = match parse_args(env::args_os().skip(1))? {
            Action::Run(options) => return Ok(Some(options)),
            Action::List => sessions()
                .context("Could not list sessions")?
                .iter()
                .map(|name| format!("{name}\n"))
                .collect(),
            Action::ListLayouts => Blueprint::names()?
                .iter()
                .map(|name| format!("{name}\n"))
                .collect(),
            Action::Help => format!("{HELP}\n"),
            Action::Version => format!("acid {}\n", env!("CARGO_PKG_VERSION")),
        };
        match io::stdout().write_all(text.as_bytes()) {
            // The reader, such as head, has seen enough.
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(None),
            result => Ok(result.map(|()| None)?),
        }
    }
}

fn text(value: OsString) -> Result<String> {
    value
        .into_string()
        .map_err(|value| anyhow::anyhow!("{} is not valid UTF-8", value.display()))
}

fn parse_args(mut args: impl Iterator<Item = OsString>) -> Result<Action> {
    let mut name = None;
    let mut directory = None;
    let mut count = None;
    let mut layout = None;
    let mut overview = false;
    let mut ephemeral = false;
    let mut hold = false;
    let mut command = Vec::new();
    let mut agent = None;
    let mut crew: Vec<Provider> = vec![];
    let mut workers = None;
    let mut managed = false;
    let mut edits = false;
    let mut worktrees = false;
    let mut auto_approve = false;
    let mut host = None;
    let mut focus = None;
    while let Some(arg) = args.next() {
        // Long options also accept --option=value.
        let bytes = arg.as_bytes();
        let (flag, mut inline) = match bytes.iter().position(|b| *b == b'=') {
            Some(i) if i > 2 && bytes.starts_with(b"--") => {
                (&bytes[..i], Some(OsStr::from_bytes(&bytes[i + 1..]).into()))
            }
            _ => (bytes, None),
        };
        let mut value = |what: &str| {
            inline
                .take()
                .or_else(|| args.next())
                .with_context(|| format!("Expected {what}"))
        };
        match flag {
            b"-s" | b"--session" => {
                let session = text(value("a session name")?)?;
                validate_name(&session)?;
                name = Some(session);
            }
            b"--layout" => {
                ensure!(layout.is_none(), "Specify --layout only once");
                let requested = text(value("a saved layout name")?)?;
                Blueprint::validate_name(&requested)?;
                layout = Some(requested);
            }
            b"-d" | b"--directory" => directory = Some(PathBuf::from(value("a directory")?)),
            b"--focus-pane" => focus = Some(text(value("a pane number")?)?.parse()?),
            b"--host" => host = Some(Place::parse(&text(value("a computer")?)?)?),
            b"-t" | b"--tabs" => {
                count = Some(
                    text(value("a number of tabs")?)?
                        .parse()
                        .ok()
                        .filter(|n| (1..=128).contains(n))
                        .context("Choose between 1 and 128 initial tabs")?,
                );
            }
            b"--team" | b"--agent" => {
                ensure!(agent.is_none(), "Choose one of --agent or --team");
                let provider: Provider = text(value("an agent CLI")?)?.parse()?;
                agent = Some(if flag == b"--agent" {
                    Start::Interactive(provider)
                } else {
                    Start::Team(Setup::new(provider, &[provider; 2]))
                });
            }
            b"--worker" => crew.push(text(value("a worker CLI")?)?.parse()?),
            b"--workers" => {
                workers = Some(
                    text(value("a worker count")?)?
                        .parse::<usize>()
                        .context("Expected a worker count")?,
                )
            }
            b"--worktrees" => worktrees = true,
            b"--auto-approve" => auto_approve = true,
            b"--managed" => managed = true,
            b"--allow-edits" => edits = true,
            b"-o" | b"--overview" => overview = true,
            b"--ephemeral" => ephemeral = true,
            b"--hold" => hold = true,
            b"-e" | b"--" => {
                command = args.map(text).collect::<Result<_>>()?;
                ensure!(!command.is_empty(), "Expected a program to run");
                ephemeral = true;
                break;
            }
            b"-l" | b"--list-sessions" if bytes == flag => return Ok(Action::List),
            b"--list-layouts" if bytes == flag => return Ok(Action::ListLayouts),
            b"-h" | b"--help" if bytes == flag => return Ok(Action::Help),
            b"-V" | b"--version" if bytes == flag => return Ok(Action::Version),
            _ => bail!("Unknown option {}\n\n{HELP}", arg.display()),
        }
        ensure!(
            inline.is_none(),
            "{} does not take a value",
            OsStr::from_bytes(flag).display()
        );
    }
    ensure!(
        host.is_none() || !(ephemeral || agent.is_some() || layout.is_some() || count.is_some()),
        "Use --host with --session, --directory and --overview only"
    );
    if let Some(dir) = directory.as_mut().filter(|_| host.is_none()) {
        fs::metadata(dir.join(".")).with_context(|| format!("Cannot enter {}", dir.display()))?;
        *dir = dir.canonicalize()?;
    }
    ensure!(
        !hold || !command.is_empty(),
        "Use --hold with -- COMMAND or -e COMMAND"
    );
    if let Some(Start::Team(ref mut setup)) = agent {
        let count = workers.unwrap_or(crew.len().max(2));
        ensure!(
            (1..=MAX_WORKERS).contains(&count),
            "Choose 1 to {MAX_WORKERS} workers"
        );
        ensure!(
            crew.len() <= count,
            "There are more --worker options than workers"
        );
        let last = crew.last().copied().unwrap_or(setup.manager);
        crew.resize(count, last);
        *setup = Setup::new(setup.manager, &crew);
        setup.automated = managed || edits;
        setup.edits = edits;
        setup.worktrees = worktrees;
        ensure!(
            !auto_approve || setup.has_codex_workers(),
            "--auto-approve requires a Codex worker. Claude Code shares its own trust decision."
        );
        setup.auto_approve = auto_approve;
        setup.validate()?;
    } else {
        ensure!(
            crew.is_empty()
                && workers.is_none()
                && !managed
                && !edits
                && !worktrees
                && !auto_approve,
            "Use --workers, --worker, --worktrees, --auto-approve, --managed and --allow-edits with --team"
        );
    }
    if agent.is_some() {
        if name.is_none() {
            name = agent.map(|start| match start {
                Start::Interactive(provider) => provider.command().to_owned(),
                Start::Team(setup) => format!("team-{}", setup.manager.command()),
            });
        }
        ensure!(
            command.is_empty() && count.is_none() && layout.is_none(),
            "Use --agent or --team without a command, --tabs or --layout"
        );
    }
    if let Some(saved) = &layout {
        ensure!(
            directory.is_none() && count.is_none() && command.is_empty(),
            "A saved layout supplies its own tabs and folders. Use --layout without --tabs, --directory or a command"
        );
        if name.is_none() {
            if !ephemeral {
                validate_name(saved)
                    .context("Use -s with a shorter session name for this layout")?;
            }
            name = Some(saved.clone());
        }
    }
    let resume =
        directory.is_none() && count.is_none() && !ephemeral && layout.is_none() && agent.is_none();
    let directory = match directory {
        Some(directory) => directory,
        // Where the other computer has its home.
        None if host.is_some() => PathBuf::new(),
        // Only interactive launches can safely pick another starting location.
        None if !command.is_empty() => {
            env::current_dir().context("Cannot open the command's working directory")?
        }
        None => env::current_dir()
            .ok()
            .or_else(|| env::home_dir().filter(|dir| dir.is_dir()))
            .unwrap_or_else(|| "/".into()),
    };
    Ok(Action::Run(Options {
        name: name.unwrap_or_else(|| "main".into()),
        directory,
        count: count.unwrap_or(1),
        layout,
        overview,
        ephemeral,
        hold,
        command,
        agent,
        host,
        resume,
        focus,
    }))
}

/// Checks a session name before it is used to start, list or activate a session.
pub fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty() && name.len() <= 48 && !name.chars().any(char::is_control),
        "Use a session name of 1 to 48 bytes without control characters"
    );
    Ok(())
}

pub enum Instance {
    Standalone,
    Owner(Listener),
    Attached,
}

fn uid() -> libc::uid_t {
    // SAFETY: geteuid takes no parameters and cannot fail.
    unsafe { libc::geteuid() }
}

/// The process on the other end, or for a client the one that called listen.
#[cfg(target_os = "linux")]
fn peer(stream: &UnixStream) -> io::Result<libc::ucred> {
    let mut user = libc::ucred {
        pid: 0,
        uid: libc::uid_t::MAX,
        gid: libc::gid_t::MAX,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: both pointers are writable and len is the size of user.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut user as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(user)
}

#[cfg(target_os = "linux")]
pub type Listener = UnixListener;

#[cfg(target_os = "linux")]
pub(crate) fn bind_socket(name: &str) -> io::Result<Listener> {
    UnixListener::bind_addr(&SocketAddr::from_abstract_name(name)?)
}

#[cfg(target_os = "linux")]
fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
    let user = peer(stream)?;
    if user.uid != uid() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(user.pid as u32)
}

#[cfg(target_os = "linux")]
pub fn same_user(stream: &UnixStream) -> bool {
    peer(stream).is_ok_and(|user| user.uid == uid())
}

/// The part of the socket name shared by this user's sessions on this display.
#[cfg(target_os = "macos")]
pub fn scope() -> String {
    format!("multi-term.{}.mac.", uid())
}

#[cfg(target_os = "linux")]
pub fn scope() -> String {
    let set = |name| env::var(name).ok().filter(|value| !value.is_empty());
    if let Some(name) = set("WAYLAND_DISPLAY") {
        scope_for(&name)
    } else {
        let display = set("DISPLAY").unwrap_or_default();
        // ":0" and ":0.0" are the same screen.
        let display = format!("x11:{}", display.strip_suffix(".0").unwrap_or(&display));
        format!("multi-term.{}.{:x}.", uid(), hash(&display))
    }
}

/// The same for sessions without a window, which can outlive every display.
pub fn server_scope() -> String {
    format!("multi-term-server.{}.", uid())
}

pub fn server_sessions() -> io::Result<Vec<String>> {
    sessions_in(&server_scope())
}

#[cfg(target_os = "linux")]
fn scope_for(display: &str) -> String {
    // Nested compositors can use identically named socket files in different
    // runtime directories. Their workspaces must remain independent.
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_default();
    let name = format!("wayland:{}", runtime.join(display).display());
    format!("multi-term.{}.{:x}.", uid(), hash(&name))
}

fn hash(s: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Takes ownership of the session, or asks its running owner to show itself.
/// Waits while an owner is starting or shutting down.
pub fn acquire(options: &Options) -> Result<Instance> {
    acquire_in(&scope(), options, LAUNCH_WAIT)
}

fn acquire_in(scope: &str, options: &Options, wait: Duration) -> Result<Instance> {
    if options.ephemeral {
        return Ok(Instance::Standalone);
    }
    validate_name(&options.name)?;
    let socket = format!("{scope}{}", options.name);
    let token = startup_token();
    let deadline = Instant::now() + wait;
    loop {
        match bind_socket(&socket) {
            Ok(listener) => return Ok(Instance::Owner(listener)),
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => {}
            Err(e) => return Err(e).context("Could not create the session"),
        }
        if notify(&socket, token.as_deref(), deadline)
            .context("Could not reconnect to the running session")?
        {
            return Ok(Instance::Attached);
        }
        // Another launch is between bind and listen, or the owner just left.
        ensure!(
            Instant::now() < deadline,
            "The session name is in use, but nothing is listening on it"
        );
        thread::sleep(RETRY);
    }
}

/// Asks a running session to show its window. Returns false if it is not running.
/// Never starts a session. Waits up to three seconds for that session's UI, so
/// call this from a background thread rather than the UI thread.
pub fn activate(name: &str, token: Option<&str>) -> Result<bool> {
    activate_in(&scope(), name, token, ACTIVATE_WAIT)
}

fn activate_in(scope: &str, name: &str, token: Option<&str>, wait: Duration) -> Result<bool> {
    validate_name(name)?;
    notify(&format!("{scope}{name}"), token, Instant::now() + wait)
        .with_context(|| format!("Could not activate session {name}"))
}

/// Returns whether the owner took the request, or false if there is no listener.
fn notify(socket: &str, mut token: Option<&str>, deadline: Instant) -> Result<bool> {
    let mut closed = false;
    loop {
        let stream = match connect(socket.as_bytes()) {
            Ok(stream) => stream,
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => return Ok(false),
            // The owner's queue is full.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                ensure!(Instant::now() < deadline, "The session is not responding");
                thread::sleep(RETRY);
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        if peer_pid(&stream)? == std::process::id() {
            // The request is queued. Waiting could block the UI that must take it.
            return Ok(true);
        }
        // Only once: a version that closes connections unread would reset them all.
        send_token(&stream, token.take());
        match reply(stream, deadline)? {
            Reply::Taken => return Ok(true),
            Reply::NoCapacity => bail!(
                "The session reached its open file limit. Try again when more descriptors are available."
            ),
            Reply::NoDisplay => bail!(
                "The session is still running, but its window could not open on this display."
            ),
            // An owner that is exiting cannot do this twice, but a session started
            // by a version that never answers closes every connection it accepts.
            Reply::Closed if closed => return Ok(true),
            Reply::Closed => closed = true,
            Reply::Reset => {}
        }
        ensure!(Instant::now() < deadline, "The session is not responding");
        thread::sleep(RETRY);
    }
}

/// Connects without blocking when the listener's queue is full, which the
/// standard library cannot do for abstract sockets.
#[cfg(target_os = "linux")]
pub fn connect(name: &[u8]) -> io::Result<UnixStream> {
    // SAFETY: sockaddr_un is plain data for which zeros are valid.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    // The leading zero marks an abstract name.
    let path = &mut addr.sun_path[1..];
    if name.len() > path.len() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    for (to, from) in path.iter_mut().zip(name) {
        *to = *from as libc::c_char;
    }
    let len = offset_of!(libc::sockaddr_un, sun_path) + 1 + name.len();
    let kind = libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
    // SAFETY: socket takes no pointers.
    let fd = unsafe { libc::socket(libc::AF_UNIX, kind, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd was just opened and has no other owner.
    let stream = UnixStream::from(unsafe { OwnedFd::from_raw_fd(fd) });
    // SAFETY: addr is initialized and len lies within it.
    let result = unsafe {
        libc::connect(
            fd,
            (&addr as *const libc::sockaddr_un).cast(),
            len as libc::socklen_t,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    stream.set_nonblocking(false)?;
    Ok(stream)
}

#[derive(Debug, PartialEq)]
enum Reply {
    /// The window opened or an existing one received the activation request.
    Taken,
    /// There are not enough descriptors to open another window.
    NoCapacity,
    /// The owner kept the session alive but its display refused the connection.
    NoDisplay,
    /// The connection was accepted, then closed without an answer.
    Closed,
    /// The listener closed before accepting the connection.
    Reset,
}

fn reply(mut stream: UnixStream, deadline: Instant) -> Result<Reply> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        // A zero timeout would mean waiting forever.
        stream.set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
        let mut byte = [0];
        match stream.read(&mut byte) {
            Ok(0) => return Ok(Reply::Closed),
            Ok(_) if byte[0] == 0 => return Ok(Reply::NoCapacity),
            Ok(_) if byte[0] == 2 => return Ok(Reply::NoDisplay),
            Ok(_) => return Ok(Reply::Taken),
            Err(e) => match e.kind() {
                io::ErrorKind::ConnectionReset => return Ok(Reply::Reset),
                io::ErrorKind::Interrupted => {}
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
                    ensure!(!left.is_zero(), "The session is not responding");
                }
                _ => return Err(e.into()),
            },
        }
    }
}

pub fn startup_token() -> Option<String> {
    let wayland = env::var_os("WAYLAND_DISPLAY")?;
    if wayland.is_empty() {
        return None;
    }
    env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .filter(|s| valid_token(s))
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= TOKEN_LIMIT && !token.contains(char::is_control)
}

/// Ends the request, after the token if there is one. An owner that has
/// already left is noticed when its reply is read.
fn send_token(mut stream: &UnixStream, token: Option<&str>) {
    if let Some(token) = token.filter(|token| valid_token(token)) {
        let _ = stream.write_all(token.as_bytes());
    }
    let _ = stream.shutdown(Shutdown::Write);
}

/// The token of a request that ended in time. Without one it is still valid.
fn receive_token(mut stream: &UnixStream) -> Option<String> {
    let deadline = Instant::now() + TOKEN_WAIT;
    let mut data = [0; TOKEN_LIMIT + 1];
    let mut len = 0;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || len > TOKEN_LIMIT {
            return None;
        }
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut data[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    let token = str::from_utf8(&data[..len]).ok()?;
    valid_token(token).then(|| token.into())
}

/// The client waits for an explicit result from the windowing task. No socket
/// IO happens on the UI thread, including when that task gets cancelled.
pub struct Request {
    /// Lets the compositor raise the window. Works once, so never log it.
    pub token: Option<String>,
    respond: mpsc::SyncSender<bool>,
}

impl Request {
    pub fn finish(self, shown: bool) {
        let _ = self.respond.try_send(shown);
    }
}

/// Delivers one message per request to show the window. Dropping the receiver
/// releases the session name no later than the next connection.
pub fn listen(listener: Listener) -> io::Result<async_channel::Receiver<Request>> {
    let (tx, rx) = async_channel::bounded(1);
    thread::Builder::new()
        .name("session listener".into())
        .spawn(move || serve(listener, tx))?;
    Ok(rx)
}

fn serve(listener: Listener, tx: async_channel::Sender<Request>) {
    let mut failing = false;
    while !tx.is_closed() {
        let mut stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            // Usually too many open files. Giving up would release the name and
            // leave the session unreachable, so wait for the shortage to end.
            Err(e) => {
                if !failing {
                    let _ = writeln!(io::stderr(), "Session listener is waiting: {e}");
                }
                failing = true;
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        failing = false;
        if !same_user(&stream) {
            continue;
        }
        if !crate::resources::window() {
            let _ = stream.write_all(&[0]);
            continue;
        }
        let token = receive_token(&stream);
        let (respond, response) = mpsc::sync_channel(1);
        if tx.try_send(Request { token, respond }).is_err() {
            return;
        }
        let reply = loop {
            match response.recv_timeout(Duration::from_millis(20)) {
                Ok(true) => break 1,
                Ok(false) | Err(RecvTimeoutError::Disconnected) => break 2,
                Err(RecvTimeoutError::Timeout) if tx.is_closed() => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
        };
        if tx.is_closed() {
            // Release the name before the client sees the connection close.
            drop(listener);
            return;
        }
        let _ = stream.write_all(&[reply]);
    }
}

/// Sorted local session names, without activating or contacting any owner.
pub fn sessions() -> io::Result<Vec<String>> {
    sessions_in(&scope())
}

#[cfg(target_os = "linux")]
fn sessions_in(scope: &str) -> io::Result<Vec<String>> {
    let mut found = parse_sockets(&fs::read("/proc/net/unix")?, scope);
    // Any user can bind any abstract name, so check who holds each socket.
    let owned = owned_sockets(found.iter().map(|(inode, _)| *inode).collect())?;
    found.retain(|(inode, _)| owned.contains(inode));
    let mut names: Vec<_> = found.into_iter().map(|(_, name)| name).collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// Finds listening stream sockets in the /proc/net/unix format:
/// `Num: RefCount Protocol Flags Type St Inode Path`. The path is unescaped and
/// may contain spaces, but never a newline for a valid session name.
#[cfg(target_os = "linux")]
fn parse_sockets(table: &[u8], scope: &str) -> Vec<(u64, String)> {
    let mut found: Vec<(u64, String)> = Vec::new();
    let mut seen = HashSet::new();
    let mut suspect = HashSet::new();
    let mut previous = None;
    let table = table.strip_suffix(b"\n").unwrap_or(table);
    for line in table.split(|b| *b == b'\n') {
        let Some((inode, listening, path)) = parse_socket(line) else {
            // The rest of a name with a newline in it, so not one of ours.
            if let Some(inode) = previous {
                suspect.insert(inode);
            }
            continue;
        };
        previous = Some(inode);
        if !seen.insert(inode) {
            suspect.insert(inode);
        }
        let name = path
            .strip_prefix(b"@")
            .and_then(|path| path.strip_prefix(scope.as_bytes()))
            .and_then(|name| str::from_utf8(name).ok())
            .filter(|name| listening && validate_name(name).is_ok());
        if let Some(name) = name {
            found.push((inode, name.into()));
        }
    }
    // Inodes are unique. A repeat means that some socket's name contains a
    // newline and imitates another entry, so neither can be trusted.
    found.retain(|(inode, _)| !suspect.contains(inode));
    found
}

#[cfg(target_os = "linux")]
fn parse_socket(line: &[u8]) -> Option<(u64, bool, &[u8])> {
    let mut rest = line;
    let mut fields = [""; 7];
    for field in &mut fields {
        // The inode is padded with spaces to a minimum width.
        rest = rest.trim_ascii_start();
        // Sockets without a name end after the inode.
        let end = rest.iter().position(|b| *b == b' ').unwrap_or(rest.len());
        *field = str::from_utf8(&rest[..end]).ok()?;
        rest = &rest[end..];
    }
    let [_, _, _, flags, kind, _, inode] = fields;
    // __SO_ACCEPTCON, set once the socket is listening.
    let listening = u32::from_str_radix(flags, 16).ok()? & 0x10000 != 0;
    let stream = i32::from_str_radix(kind, 16).ok()? == libc::SOCK_STREAM;
    let path = rest.strip_prefix(b" ").unwrap_or_default();
    Some((inode.parse().ok()?, listening && stream, path))
}

/// The subset of these socket inodes that a process of this user has open.
#[cfg(target_os = "linux")]
fn owned_sockets(mut wanted: HashSet<u64>) -> io::Result<HashSet<u64>> {
    let mut owned = HashSet::new();
    if wanted.is_empty() {
        return Ok(owned);
    }
    for process in fs::read_dir("/proc")?.flatten() {
        let is_process = process
            .file_name()
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_digit);
        if !is_process || !process.metadata().is_ok_and(|meta| meta.uid() == uid()) {
            continue;
        }
        // Processes and descriptors may disappear while they are being read.
        let Ok(files) = fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        for file in files.flatten() {
            let inode = fs::read_link(file.path()).ok().and_then(|target| {
                target
                    .to_str()?
                    .strip_prefix("socket:[")?
                    .strip_suffix(']')?
                    .parse()
                    .ok()
            });
            if let Some(inode) = inode
                && wanted.remove(&inode)
            {
                owned.insert(inode);
            }
        }
        if wanted.is_empty() {
            break;
        }
    }
    Ok(owned)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        os::unix::net::UnixDatagram,
        process::{Child, ChildStdin, ChildStdout, Command, Stdio},
        sync::atomic::{AtomicUsize, Ordering},
    };

    const WAIT: Duration = Duration::from_secs(10);
    const SHORT: Duration = Duration::from_millis(50);

    /// A display that no real session or other test uses.
    fn display() -> String {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        format!("acid-test-{}-{n}", std::process::id())
    }

    use super::argument_tests::options;

    fn own(scope: &str, name: &str) -> UnixListener {
        match acquire_in(scope, &options(name), WAIT).unwrap() {
            Instance::Owner(listener) => listener,
            _ => panic!("{name} is already running"),
        }
    }

    fn bind(name: &str) -> UnixListener {
        UnixListener::bind_addr(&SocketAddr::from_abstract_name(name).unwrap()).unwrap()
    }

    fn soon() -> Instant {
        Instant::now() + WAIT
    }

    /// Another process that launches a session through the public API.
    struct Launch {
        child: Child,
        output: BufReader<ChildStdout>,
        input: Option<ChildStdin>,
    }

    impl Launch {
        fn new(display: &str, name: &str) -> Self {
            Self::with_token(display, name, "")
        }

        fn with_token(display: &str, name: &str, token: &str) -> Self {
            // Unlike current_exe, this works after a rebuild replaces the binary.
            let mut child = Command::new("/proc/self/exe")
                .args(["--exact", "launch::tests::child_process", "--nocapture"])
                .env("MULTI_TERM_TEST_SESSION", name)
                .env("WAYLAND_DISPLAY", display)
                .env("XDG_ACTIVATION_TOKEN", token)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            Self {
                output: BufReader::new(child.stdout.take().unwrap()),
                input: child.stdin.take(),
                child,
            }
        }

        fn next(&mut self) -> String {
            loop {
                let mut line = String::new();
                assert_ne!(self.output.read_line(&mut line).unwrap(), 0, "child ended");
                if let Some(event) = line.trim_end().strip_prefix("event: ") {
                    return event.into();
                }
            }
        }

        fn stop(mut self) {
            drop(self.input.take());
            assert!(self.child.wait().unwrap().success());
        }
    }

    impl Drop for Launch {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Not a test by itself: the body of the processes started by Launch.
    #[test]
    fn child_process() {
        let Ok(name) = env::var("MULTI_TERM_TEST_SESSION") else {
            return;
        };
        let requests = match acquire(&options(&name)).unwrap() {
            Instance::Owner(listener) => listen(listener).unwrap(),
            Instance::Attached => return println!("\nevent: attached"),
            Instance::Standalone => unreachable!(),
        };
        assert_eq!(sessions().unwrap(), [name]);
        println!("\nevent: owner");
        thread::spawn(move || {
            while let Ok(request) = requests.recv_blocking() {
                request.finish(true);
                println!("\nevent: shown");
            }
        });
        io::stdin().read_to_end(&mut Vec::new()).unwrap();
    }

    #[test]
    fn socket_reattaches_and_is_released_by_owner() {
        let scope = scope_for(&display());
        let mut options = options("main");
        let listener = own(&scope, "main");
        assert!(matches!(
            acquire_in(&scope, &options, WAIT).unwrap(),
            Instance::Attached
        ));
        let (peer, _) = listener.accept().unwrap();
        assert!(same_user(&peer));
        drop(peer);
        drop(listener);
        assert!(matches!(
            acquire_in(&scope, &options, WAIT).unwrap(),
            Instance::Owner(_)
        ));
        options.ephemeral = true;
        assert!(matches!(
            acquire_in(&scope, &options, WAIT).unwrap(),
            Instance::Standalone
        ));
    }

    #[test]
    fn lists_only_running_sessions_without_contacting_them() {
        let scope = scope_for(&display());
        assert!(sessions_in(&scope).unwrap().is_empty());
        let mut names = [
            "main",
            "two  words",
            " padded ",
            "日本語 🦀",
            "a.b@c",
            "-x",
            &"n".repeat(48),
        ]
        .map(String::from);
        names.sort();
        let listeners: Vec<_> = names.iter().map(|name| own(&scope, name)).collect();
        let _elsewhere = own(&scope_for(&display()), "elsewhere");
        let _invalid = [
            bind(&format!("{scope}two\nlines")),
            bind(&format!("{scope}{}", "n".repeat(49))),
            bind(&scope),
        ];
        let datagram = SocketAddr::from_abstract_name(format!("{scope}datagram")).unwrap();
        let _datagram = UnixDatagram::bind_addr(&datagram).unwrap();

        assert_eq!(sessions_in(&scope).unwrap(), names);
        for listener in &listeners {
            listener.set_nonblocking(true).unwrap();
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
        drop(listeners);
        assert!(sessions_in(&scope).unwrap().is_empty());
    }

    #[test]
    fn parses_the_socket_table() {
        let table = b"Num       RefCount Protocol Flags    Type St Inode Path
0000000000000000: 00000002 00000000 00010000 0001 01   123 @s.one two\x20
0000000000000000: 00000002 00000000 00010000 0001 01 1234567 @s.three
0000000000000000: 00000003 00000000 00000000 0001 03 1 @s.connected
0000000000000000: 00000002 00000000 00010000 0005 01 2 @s.packet
0000000000000000: 00000002 00000000 00010000 0001 01 3 s.file
0000000000000000: 00000002 00000000 00010000 0001 01 4 @other.name
0000000000000000: 00000002 00000000 00010000 0001 01 5 @s.\xff
0000000000000000: 00000002 00000000 00010000 0001 01 6
0000000000000000: 00000002 00000000 00010000 0001 01 7 @s.new
line
0000000000000000: 00000002 00000000 00010000 0001 01 10 @s.blank

0000000000000000: 00000002 00000000 00010000 0001 01 11 @s.four
0000000000000000: 00000002 00000000 00000000 0002 01 12
0000000000000000: 00000002 00000000 00010000 0001 01 8 @s.real
0000000000000000: 00000002 00000000 00010000 0001 01 9 @foreign
0000000000000000: 00000002 00000000 00010000 0001 01 8 @s.forged
";
        assert_eq!(
            parse_sockets(table, "s."),
            [
                (123, "one two ".into()),
                (1234567, "three".into()),
                (11, "four".into())
            ]
        );
        for end in 0..table.len() {
            parse_sockets(&table[..end], "s.");
        }
    }

    #[test]
    fn sockets_held_by_nobody_visible_are_not_owned() {
        // No socket has inode zero.
        assert!(owned_sockets(HashSet::from([0])).unwrap().is_empty());
    }

    #[test]
    fn concurrent_threads_get_one_owner() {
        let scope = scope_for(&display());
        let start = std::sync::Barrier::new(32);
        let instances: Vec<_> = thread::scope(|threads| {
            let launches: Vec<_> = (0..32)
                .map(|_| {
                    threads.spawn(|| {
                        start.wait();
                        acquire_in(&scope, &options("main"), WAIT).unwrap()
                    })
                })
                .collect();
            launches.into_iter().map(|t| t.join().unwrap()).collect()
        });
        let owners = |i: &&Instance| matches!(i, Instance::Owner(_));
        assert_eq!(instances.iter().filter(owners).count(), 1);
    }

    #[test]
    fn concurrent_processes_get_one_owner() {
        let display = display();
        let mut launches: Vec<_> = (0..8).map(|_| Launch::new(&display, "a b")).collect();
        let events: Vec<_> = launches.iter_mut().map(Launch::next).collect();
        assert_eq!(events.iter().filter(|e| *e == "owner").count(), 1);
        assert_eq!(events.iter().filter(|e| *e == "attached").count(), 7);
        let owner = events.iter().position(|e| e == "owner").unwrap();
        assert_eq!(launches[owner].next(), "shown");
        launches.into_iter().for_each(Launch::stop);
    }

    #[test]
    fn activates_only_running_sessions() {
        let display = display();
        let scope = scope_for(&display);
        assert!(!activate_in(&scope, "wörk 1", None, WAIT).unwrap());
        assert!(sessions_in(&scope).unwrap().is_empty());
        let mut owner = Launch::new(&display, "wörk 1");
        assert_eq!(owner.next(), "owner");
        assert_eq!(sessions_in(&scope).unwrap(), ["wörk 1"]);
        assert!(activate_in(&scope, "wörk 1", None, WAIT).unwrap());
        assert_eq!(owner.next(), "shown");
        assert!(!activate_in(&scope, "wörk", None, WAIT).unwrap());
        owner.stop();
        assert!(!activate_in(&scope, "wörk 1", None, WAIT).unwrap());
        assert!(activate_in(&scope, "a\nb", None, WAIT).is_err());
    }

    #[test]
    fn activating_a_session_from_its_own_process_does_not_wait() {
        let scope = scope_for(&display());
        let requests = listen(own(&scope, "main")).unwrap();
        assert!(activate_in(&scope, "main", None, Duration::ZERO).unwrap());
        requests.recv_blocking().unwrap();
    }

    #[test]
    fn launch_takes_over_from_an_owner_that_leaves() {
        // The owner exits before it starts to accept connections.
        let name = display();
        let scope = scope_for(&name);
        let listener = own(&scope, "main");
        let mut launch = Launch::new(&name, "main");
        wait_for_connection(&listener);
        drop(listener);
        assert_eq!(launch.next(), "owner");
        launch.stop();

        // The owner's UI has stopped, but its listener thread is still running.
        let name = display();
        drop(listen(own(&scope_for(&name), "main")).unwrap());
        let mut launch = Launch::new(&name, "main");
        assert_eq!(launch.next(), "owner");
        launch.stop();

        // The UI stops without taking a request that was already accepted.
        let name = display();
        let requests = listen(own(&scope_for(&name), "main")).unwrap();
        let mut launch = Launch::new(&name, "main");
        while requests.is_empty() {
            thread::sleep(RETRY);
        }
        drop(requests);
        assert_eq!(launch.next(), "owner");
        launch.stop();
    }

    fn wait_for_connection(listener: &UnixListener) {
        let mut poll = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll points to one valid entry.
        assert_eq!(unsafe { libc::poll(&mut poll, 1, 10_000) }, 1);
    }

    #[test]
    fn sessions_from_versions_without_a_reply_still_attach() {
        let name = display();
        let listener = own(&scope_for(&name), "main");
        let mut launch = Launch::new(&name, "main");
        drop(listener.accept().unwrap());
        drop(listener.accept().unwrap());
        assert_eq!(launch.next(), "attached");
    }

    #[test]
    fn replies_only_after_the_request_is_taken() {
        let socket = format!("{}main", scope_for(&display()));
        let requests = listen(bind(&socket)).unwrap();
        let pending = connect(socket.as_bytes()).unwrap();
        let late = pending.try_clone().unwrap();
        assert!(reply(pending, Instant::now() + SHORT).is_err());
        requests.recv_blocking().unwrap().finish(true);
        assert_eq!(reply(late, soon()).unwrap(), Reply::Taken);

        // Clients that have already gone, as older versions do, still count.
        drop(connect(socket.as_bytes()).unwrap());
        requests.recv_blocking().unwrap();
    }

    #[test]
    fn a_failed_reconnect_is_not_reported_as_success() {
        let scope = scope_for(&display());
        let socket = format!("{scope}main");
        let requests = listen(bind(&socket)).unwrap();
        let mut client = connect(socket.as_bytes()).unwrap();
        let request = requests.recv_blocking().unwrap();
        // Taking the request is not enough while the display is connecting.
        client.set_read_timeout(Some(SHORT)).unwrap();
        assert!(client.read(&mut [0]).is_err());
        request.finish(false);
        assert_eq!(reply(client, soon()).unwrap(), Reply::NoDisplay);
        // The session keeps its name and can succeed later.
        let client = connect(socket.as_bytes()).unwrap();
        requests.recv_blocking().unwrap().finish(true);
        assert_eq!(reply(client, soon()).unwrap(), Reply::Taken);
    }

    #[test]
    fn a_launch_passes_on_its_activation_token() {
        let socket = format!("{}main", scope_for(&display()));
        let requests = listen(bind(&socket)).unwrap();
        let longest = "é".repeat(TOKEN_LIMIT / 2);
        let long = "n".repeat(TOKEN_LIMIT + 1);
        for (sent, received) in [
            (Some("a b/c_TIME1"), Some("a b/c_TIME1")),
            (Some(longest.as_str()), Some(longest.as_str())),
            (Some(long.as_str()), None),
            (Some("a\nb"), None),
            (Some(""), None),
            (None, None),
        ] {
            thread::scope(|threads| {
                let launch = threads.spawn(|| {
                    // The owner's process does not ask itself, so skip that check.
                    let stream = connect(socket.as_bytes()).unwrap();
                    send_token(&stream, sent);
                    reply(stream, soon()).unwrap()
                });
                let request = requests.recv_blocking().unwrap();
                assert_eq!(request.token.as_deref(), received);
                request.finish(true);
                assert_eq!(launch.join().unwrap(), Reply::Taken);
            });
        }
    }

    #[test]
    fn unusable_or_unfinished_tokens_still_show_the_window() {
        let socket = format!("{}main", scope_for(&display()));
        let requests = listen(bind(&socket)).unwrap();
        let long = [b'n'; TOKEN_LIMIT * 3];
        for (data, finished) in [
            (&b""[..], false),
            (b"unfinished", false),
            (b"a\0b", true),
            (b"\xff", true),
            (&long, true),
            (&long, false),
        ] {
            let mut stream = connect(socket.as_bytes()).unwrap();
            stream.write_all(data).unwrap();
            if finished {
                stream.shutdown(Shutdown::Write).unwrap();
            }
            let request = requests.recv_blocking().unwrap();
            assert_eq!(request.token, None);
            request.finish(true);
            assert_eq!(reply(stream, soon()).unwrap(), Reply::Taken);
        }
    }

    #[test]
    fn a_token_does_not_break_owners_that_never_read() {
        let name = display();
        // One that answers.
        let listener = own(&scope_for(&name), "main");
        let mut launch = Launch::with_token(&name, "main", "token");
        let (mut stream, _) = listener.accept().unwrap();
        thread::sleep(SHORT);
        stream.write_all(&[1]).unwrap();
        drop(stream);
        assert_eq!(launch.next(), "attached");

        // One that never does. Closing with the token unread resets the connection.
        let mut launch = Launch::with_token(&name, "main", "token");
        for _ in 0..3 {
            let (stream, _) = listener.accept().unwrap();
            thread::sleep(SHORT);
            drop(stream);
        }
        assert_eq!(launch.next(), "attached");
    }

    #[test]
    fn distinguishes_lost_connections() {
        let socket = format!("{}main", scope_for(&display()));
        let listener = bind(&socket);
        let stream = connect(socket.as_bytes()).unwrap();
        drop(listener.accept().unwrap());
        assert_eq!(reply(stream, soon()).unwrap(), Reply::Closed);
        let stream = connect(socket.as_bytes()).unwrap();
        drop(listener);
        assert_eq!(reply(stream, soon()).unwrap(), Reply::Reset);
    }

    #[test]
    fn full_queue_does_not_block() {
        let scope = scope_for(&display());
        let listener = own(&scope, "main");
        // SAFETY: listen takes no pointers. This shortens the existing queue.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 1) }, 0);
        let mut waiting = Vec::new();
        while let Ok(stream) = connect(format!("{scope}main").as_bytes()) {
            waiting.push(stream);
            assert!(waiting.len() < 10);
        }
        assert!(activate_in(&scope, "main", None, SHORT).is_err());
        assert!(acquire_in(&scope, &options("main"), SHORT).is_err());
    }

    #[test]
    fn name_without_a_listener_is_an_error() {
        // Bound but never listening, as between bind and listen in another launch.
        let scope = scope_for(&display());
        // SAFETY: socket takes no pointers and the new descriptor has one owner.
        let socket = unsafe {
            let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
            assert!(fd >= 0);
            OwnedFd::from_raw_fd(fd)
        };
        let name = format!("\0{scope}main");
        // SAFETY: zeros are valid, and the name fits in sun_path.
        let result = unsafe {
            let mut addr: libc::sockaddr_un = std::mem::zeroed();
            addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
            for (to, from) in addr.sun_path.iter_mut().zip(name.bytes()) {
                *to = from as libc::c_char;
            }
            let len = offset_of!(libc::sockaddr_un, sun_path) + name.len();
            libc::bind(
                socket.as_raw_fd(),
                (&addr as *const libc::sockaddr_un).cast(),
                len as libc::socklen_t,
            )
        };
        assert_eq!(result, 0);
        assert!(sessions_in(&scope).unwrap().is_empty());
        assert!(!activate_in(&scope, "main", None, SHORT).unwrap());
        assert!(acquire_in(&scope, &options("main"), SHORT).is_err());
        thread::scope(|threads| {
            let launch = threads.spawn(|| acquire_in(&scope, &options("main"), WAIT).unwrap());
            thread::sleep(SHORT);
            drop(socket);
            assert!(matches!(launch.join().unwrap(), Instance::Owner(_)));
        });
    }
}

#[cfg(test)]
mod argument_tests {
    use super::*;
    const SHORT: Duration = Duration::from_millis(50);

    pub(super) fn options(name: &str) -> Options {
        Options {
            host: None,
            resume: false,
            focus: None,
            name: name.into(),
            directory: "/tmp".into(),
            count: 1,
            layout: None,
            overview: false,
            ephemeral: false,
            hold: false,
            command: vec![],
            agent: None,
        }
    }

    #[test]
    fn validates_names() {
        for name in ["main", "two words", "日本語", "-", "a/b", &"n".repeat(48)] {
            validate_name(name).unwrap();
        }
        for name in ["", "  ", "\u{3000}", "a\nb", "a\0", "\u{1b}[m", "\u{85}x"] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
        assert!(validate_name(&"n".repeat(49)).is_err());
        assert!(validate_name(&"é".repeat(25)).is_err());
        assert!(acquire_in("acid-test.", &options("a\0b"), SHORT).is_err());
    }

    fn parse(args: &[&str]) -> Result<Action> {
        parse_args(args.iter().map(OsString::from))
    }

    fn run(args: &[&str]) -> Options {
        match parse(args).unwrap() {
            Action::Run(options) => options,
            action => panic!("{action:?}"),
        }
    }

    #[test]
    fn agent_launches_are_explicit_and_bounded() {
        let a = run(&["--agent", "claude"]);
        assert_eq!(a.name, "claude");
        assert_eq!(a.agent, Some(Start::Interactive(Provider::Claude)));
        let b = run(&[
            "--team=codex",
            "--worker",
            "claude",
            "--workers=4",
            "--allow-edits",
        ]);
        assert_eq!(b.name, "team-codex");
        let mut setup = Setup::new(Provider::Codex, &[Provider::Claude; 4]);
        setup.automated = true;
        setup.edits = true;
        assert_eq!(b.agent, Some(Start::Team(setup)));
        // Every CLI can manage or work. The last one named fills the rest.
        let mixed = ["--team", "opencode", "--worker", "pi", "--worker", "codex"];
        let crew = [Provider::Pi, Provider::Codex, Provider::Codex];
        for count in 2..=3 {
            let args = [&mixed[..], &["--workers", ["2", "3"][count - 2]]].concat();
            let setup = Setup::new(Provider::OpenCode, &crew[..count]);
            assert_eq!(run(&args).agent, Some(Start::Team(setup)));
        }
        assert_eq!(run(&["--team", "claude", "-s", "demo"]).name, "demo");
        assert_eq!(
            run(&["--team", "codex"]).agent,
            Some(Start::Team(Setup::default()))
        );
        assert!(matches!(
            run(&["--team", "claude", "--managed"]).agent,
            Some(Start::Team(Setup {
                automated: true,
                edits: false,
                ..
            }))
        ));
        assert!(parse(&["--agent", "claude", "--managed"]).is_err());
        assert!(matches!(
            run(&[
                "--team",
                "claude",
                "--worker",
                "codex",
                "--auto-approve",
                "--worktrees"
            ])
            .agent,
            Some(Start::Team(Setup {
                auto_approve: true,
                worktrees: true,
                edits: false,
                automated: false,
                ..
            }))
        ));
        assert!(parse(&["--team", "claude", "--auto-approve"]).is_err());
        assert!(parse(&["--agent", "codex", "--auto-approve"]).is_err());
        for args in [
            &["--agent", "bad program"][..],
            &["--team", "pi", "--managed"],
            &["--team", "codex", "--worker", "opencode", "--allow-edits"],
            &[
                "--team",
                "codex",
                "--workers",
                "1",
                "--worker",
                "pi",
                "--worker",
                "pi",
            ],
            &["--team", "codex", "--workers", "0"],
            &["--team", "claude", "--workers", "5"],
            &["--agent", "claude", "--allow-edits"],
            &["--agent", "codex", "--", "sh"],
            &["--team", "codex", "--agent", "claude"],
            &["--workers", "1"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn parses_arguments() {
        let defaults = run(&[]);
        assert_eq!((defaults.name.as_str(), defaults.count), ("main", 1));
        assert_eq!(defaults.directory, env::current_dir().unwrap());
        assert!(!defaults.ephemeral && !defaults.overview);

        let short = run(&["-s", "my work", "-d", "/", "-t", "3", "-o"]);
        let long = run(&[
            "--session=my work",
            "--directory=/",
            "--tabs=3",
            "--overview",
        ]);
        for options in [short, long] {
            assert_eq!((options.name.as_str(), options.count), ("my work", 3));
            assert_eq!(options.directory, PathBuf::from("/"));
            assert!(options.overview && !options.ephemeral);
        }
        assert_eq!(run(&["--session=a=b"]).name, "a=b");

        for flag in ["-e", "--"] {
            let options = run(&[flag, "ls", "--list-sessions", "--a=b", "--", "-h"]);
            assert_eq!(
                options.command,
                ["ls", "--list-sessions", "--a=b", "--", "-h"]
            );
            assert!(options.ephemeral && !options.hold);
            let hold = run(&["--hold", flag, "echo", "--hold"]);
            assert!(hold.hold && hold.ephemeral);
            assert_eq!(hold.command, ["echo", "--hold"]);
        }
        for flag in ["-l", "--list-sessions"] {
            assert!(matches!(parse(&[flag]).unwrap(), Action::List));
        }
        assert!(matches!(parse(&["-h"]).unwrap(), Action::Help));
        assert!(matches!(parse(&["--version"]).unwrap(), Action::Version));
    }

    #[test]
    fn a_layout_has_a_session_of_its_own_unless_overridden() {
        let plain = run(&["--layout", "Local work", "-o"]);
        assert_eq!(plain.name, "Local work");
        assert_eq!(plain.layout.as_deref(), Some("Local work"));
        assert!(!plain.ephemeral && plain.overview);
        for args in [
            ["--layout=Local work", "--session=other"],
            ["--session=other", "--layout=Local work"],
        ] {
            let options = run(&args);
            assert_eq!(options.layout.as_deref(), Some("Local work"));
            assert_eq!(options.name, "other");
        }
        let long = "締".repeat(32);
        assert!(parse(&["--layout", &long]).is_err());
        assert_eq!(run(&["--layout", &long, "-s", "dev"]).name, "dev");
        assert!(run(&["--ephemeral", "--layout", &long]).ephemeral);
        assert!(matches!(
            parse(&["--list-layouts"]).unwrap(),
            Action::ListLayouts
        ));
    }

    #[test]
    fn rejects_invalid_arguments() {
        for args in [
            &["-s"][..],
            &["--session="],
            &["-s", "a\tb"],
            &["-d", "/does/not/exist"],
            &["-t", "0"],
            &["-t", "129"],
            &["-t", "many"],
            &["-e"],
            &["--"],
            &["--hold"],
            &["--hold=yes", "--", "true"],
            &["--overview=yes"],
            &["--list-sessions=x"],
            &["--list-layouts=x"],
            &["--layout"],
            &["--layout", ""],
            &["--layout", "../other"],
            &["--layout", "a", "--layout=b"],
            &["--layout", "a", "-t", "1"],
            &["-d", "/", "--layout", "a"],
            &["--layout=a", "--", "echo"],
            &["--layout=a", "-e", "ls"],
            &["--=x"],
            &["-s=x"],
            &["ls"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        let invalid = || OsStr::from_bytes(b"\xff").to_owned();
        assert!(parse_args([invalid()].into_iter()).is_err());
        assert!(parse_args(["-e".into(), invalid()].into_iter()).is_err());
    }
}
