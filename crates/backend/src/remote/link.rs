//! The end of a connection at which the windows are.
use super::{
    Answer, Ask, Facts, Id, State, ToClient, ToServer, Welcome, encode, greet, meet, read,
};
use crate::{
    agents::mail::Shown,
    launch,
    session::Wake,
    terminal::{Terminal, mirror::Feed},
};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use async_channel::Sender;
use std::{
    collections::HashMap,
    ffi::OsString,
    io::{BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread,
    time::Duration,
};

/// A window freezes while it waits for an answer, so not forever.
const PATIENCE: Duration = Duration::from_secs(10);
/// Someone may have to type a password first.
const LOGIN: Duration = Duration::from_secs(120);
const FIRST_RETRY: Duration = Duration::from_millis(250);
const LAST_RETRY: Duration = Duration::from_secs(10);
/// Replaces `ssh`, for a wrapper or a test.
pub const SSH: &str = "MULTI_TERM_SSH";

/// What a session learns from the other side.
pub enum News {
    /// A connection, the first or a later one. Everything follows once more.
    Welcome(Welcome),
    Terminal(Id, Box<Terminal>),
    Facts(Id, Box<Facts>),
    State(Box<State>),
    Mail(Shown),
    Closed(Id, bool),
    /// Lost for now. The link goes on trying.
    Lost,
    Ended,
}

/// Where a session runs.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// Another process on this computer.
    Here,
    /// Anything that `ssh` accepts.
    Ssh(String),
    Tailnet(String),
}

impl Place {
    pub fn parse(host: &str) -> Result<Self> {
        ensure!(
            !host.is_empty() && !host.starts_with('-') && !host.contains(char::is_control),
            "Expected the name of a computer"
        );
        Ok(match host {
            "local" => Self::Here,
            host if host.starts_with("ts:") => {
                super::tailnet::validate(host)?;
                Self::Tailnet(host.into())
            }
            host => Self::Ssh(host.into()),
        })
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Here => "the session",
            Self::Ssh(host) | Self::Tailnet(host) => host,
        }
    }

    /// `again` never starts a session and never asks for a password.
    fn command(&self, name: &str, directory: &Path, again: bool) -> Command {
        let mut attach = vec!["attach".to_owned(), "-s".into(), name.into()];
        if again {
            attach.push("--running".into());
        }
        if let Some(directory) = directory.to_str().filter(|dir| !dir.is_empty()) {
            attach.extend(["-d".into(), directory.into()]);
        }
        match self {
            Self::Here => {
                let own = std::env::current_exe().unwrap_or_else(|_| "/proc/self/exe".into());
                let mut command = Command::new(own);
                command.args(attach);
                command
            }
            Self::Tailnet(_) => unreachable!("Tailnet uses a direct stream"),
            Self::Ssh(host) => {
                let ssh = std::env::var_os(SSH).filter(|s| !s.is_empty());
                let mut command = Command::new(ssh.unwrap_or_else(|| OsString::from("ssh")));
                // A dead network ends the connection, so that a new one can begin.
                command.args([
                    "-T",
                    "-C",
                    "-o",
                    "ClearAllForwardings=yes",
                    "-o",
                    "ServerAliveInterval=10",
                ]);
                command.args(["-o", "ServerAliveCountMax=3"]);
                if again {
                    command.args(["-o", "BatchMode=yes"]);
                }
                // Whatever the login shell is, `sh` reads this. A command that is
                // not started from a login shell often lacks these directories.
                let attach = attach.iter().map(|arg| quote(arg));
                let attach = attach.collect::<Vec<_>>().join(" ");
                let script = format!(
                    "PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$PATH\"; export PATH; \
                     for own in acid-server acid multi-term-server multi-term; do \
                     command -v $own >/dev/null && exec $own {attach}; done; \
                     echo 'Install acid-server on this computer first' >&2; exit 127"
                );
                command.arg("--").arg(host);
                command.arg(format!("exec sh -c {}", quote(&script)));
                command
            }
        }
    }
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

type Waiting = HashMap<u64, SyncSender<Result<Answer, String>>>;

struct Shared {
    /// Frames for the other side, unless there is none at the moment.
    out: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    waiting: Mutex<Waiting>,
    next: AtomicU64,
    place: Place,
}

/// Sends to the other side. Cheap to clone, and never waits for the network.
#[derive(Clone)]
pub struct Link(Arc<Shared>);

impl Link {
    fn new(place: Place) -> Self {
        Self(Arc::new(Shared {
            out: Mutex::default(),
            waiting: Mutex::default(),
            next: AtomicU64::new(1),
            place,
        }))
    }

    pub fn place(&self) -> &Place {
        &self.0.place
    }

    /// Without a connection this is lost. The user can see that there is none.
    pub fn send(&self, message: &ToServer) -> bool {
        let out = self.0.out.lock().unwrap();
        let sent = |out: &mpsc::Sender<_>| out.send(encode(message)).is_ok();
        out.as_ref().is_some_and(sent)
    }

    /// Waits for the answer.
    pub fn ask(&self, ask: Ask) -> Result<Answer> {
        let number = self.0.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::sync_channel(1);
        self.0.waiting.lock().unwrap().insert(number, tx);
        // A lost connection drops every sender, but only those from before.
        if !self.send(&ToServer::Ask(number, ask)) {
            self.0.waiting.lock().unwrap().remove(&number);
            bail!("There is no connection to {}", self.0.place.label());
        }
        match rx.recv_timeout(PATIENCE) {
            Ok(answer) => answer.map_err(|error| anyhow!(error)),
            Err(RecvTimeoutError::Timeout) => {
                self.0.waiting.lock().unwrap().remove(&number);
                bail!("{} does not answer", self.0.place.label())
            }
            Err(RecvTimeoutError::Disconnected) => {
                bail!("The connection to {} was lost", self.0.place.label())
            }
        }
    }

    fn cut(&self) {
        *self.0.out.lock().unwrap() = None;
        self.0.waiting.lock().unwrap().clear();
    }
}

/// Both directions of one connection, and how to end it.
struct Line {
    from: Box<dyn Read + Send>,
    to: Box<dyn Write + Send>,
    process: Option<Child>,
}

impl Drop for Line {
    fn drop(&mut self) {
        if let Some(mut process) = self.process.take() {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

type Open = Box<dyn FnMut(bool) -> Result<Line> + Send>;

fn dial(place: &Place, name: &str, directory: &Path, again: bool) -> Result<Line> {
    if let Place::Tailnet(host) = place {
        let stream = super::tailnet::attach(host, name, directory, again)?;
        return Ok(Line {
            to: Box::new(stream.writer()?),
            from: Box::new(stream),
            process: None,
        });
    }
    let mut command = place.command(name, directory, again);
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    if again {
        command.stderr(Stdio::null());
        // Without a terminal to ask on.
        // SAFETY: setsid is safe to call between fork and exec.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    let program = command.get_program().to_owned();
    let mut process = command
        .spawn()
        .with_context(|| format!("Cannot start {}", program.display()))?;
    Ok(Line {
        from: Box::new(process.stdout.take().unwrap()),
        to: Box::new(process.stdin.take().unwrap()),
        process: Some(process),
    })
}

/// Reaches a session, and starts it if there is none. The connection is made
/// again for as long as the session runs.
pub fn connect(place: Place, name: &str, directory: PathBuf) -> Result<Connected> {
    launch::validate_name(name)?;
    let link = Link::new(place.clone());
    let name = name.to_owned();
    connect_with(
        link,
        Box::new(move |again| dial(&place, &name, &directory, again)),
    )
}

/// A connection that a session can take over.
pub struct Connected {
    pub link: Link,
    pub(crate) welcome: Welcome,
    line: Line,
    open: Open,
}

fn connect_with(link: Link, mut open: Open) -> Result<Connected> {
    let line = open(false)?;
    let (line, welcome) = shake_hands(line)?;
    Ok(Connected {
        link,
        welcome,
        line,
        open,
    })
}

/// Waits on a thread of its own, because a pipe cannot be read with a limit.
fn shake_hands(mut line: Line) -> Result<(Line, Welcome)> {
    let mut from = std::mem::replace(&mut line.from, Box::new(std::io::empty()));
    let (tx, rx) = mpsc::sync_channel(1);
    greet(&mut line.to).or_else(|error| match error.kind() {
        // Its message says why.
        std::io::ErrorKind::BrokenPipe => Ok(()),
        _ => Err(error),
    })?;
    thread::Builder::new().name("link".into()).spawn(move || {
        let hello = meet(&mut from).and_then(|()| read(&mut from));
        let _ = tx.send((from, hello));
    })?;
    let Ok((from, hello)) = rx.recv_timeout(LOGIN) else {
        bail!("The other computer does not answer");
    };
    line.from = from;
    match hello? {
        Some(ToClient::Welcome(welcome)) => Ok((line, welcome)),
        Some(ToClient::Ended) => bail!(GONE),
        Some(_) => bail!("The connection is out of step"),
        None => bail!("The other side closed the connection"),
    }
}

impl Connected {
    #[cfg(test)]
    pub(crate) fn over(
        mut open: impl FnMut(bool) -> Result<std::os::unix::net::UnixStream> + Send + 'static,
    ) -> Result<Self> {
        let open = move |again| {
            let stream = open(again)?;
            Ok(Line {
                from: Box::new(stream.try_clone()?),
                to: Box::new(stream),
                process: None,
            })
        };
        connect_with(Link::new(Place::Here), Box::new(open))
    }

    /// From now on `wakes` hears what happens. It must have no limit: a window
    /// can wait for an answer, which comes after everything before it.
    pub(crate) fn run(self, hello: ToServer, terminals: Sender<Id>, wakes: Sender<Wake>) {
        let Self {
            link,
            welcome,
            line,
            mut open,
        } = self;
        let mut news = Receiver {
            link: link.clone(),
            feeds: HashMap::new(),
            facts: HashMap::new(),
            terminals,
            wakes,
        };
        // Before the first message of the session.
        let instance = welcome.instance;
        let first = news.begin(line, welcome, &hello);
        let work = move || {
            let mut line = first;
            loop {
                let ended = news.listen(line);
                link.cut();
                if ended || !news.tell(News::Lost) {
                    return;
                }
                let mut pause = FIRST_RETRY;
                line = loop {
                    thread::sleep(pause);
                    pause = (pause * 2).min(LAST_RETRY);
                    if news.wakes.is_closed() {
                        return;
                    }
                    match open(true).and_then(shake_hands) {
                        Ok((_, welcome)) if welcome.instance != instance => {
                            news.tell(News::Ended);
                            return;
                        }
                        Ok((line, welcome)) => break news.begin(line, welcome, &hello),
                        Err(error) if error.to_string() == GONE => {
                            news.tell(News::Ended);
                            return;
                        }
                        Err(_) => {}
                    }
                };
            }
        };
        // Without the thread the window stays empty, and typing says why.
        let _ = thread::Builder::new().name("link".into()).spawn(work);
    }
}

const GONE: &str = "The session has ended";

struct Receiver {
    link: Link,
    feeds: HashMap<Id, Feed>,
    facts: HashMap<Id, Box<Facts>>,
    terminals: Sender<Id>,
    wakes: Sender<Wake>,
}

impl Receiver {
    fn tell(&self, news: News) -> bool {
        self.wakes.try_send(Wake::Remote(news)).is_ok()
    }

    /// The threads that write end with the connection.
    fn begin(&mut self, mut line: Line, welcome: Welcome, hello: &ToServer) -> Line {
        super::adopt_epoch(welcome.age);
        let mut to = std::mem::replace(&mut line.to, Box::new(std::io::sink()));
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let _ = tx.send(encode(hello));
        *self.link.0.out.lock().unwrap() = Some(tx);
        let _ = thread::Builder::new()
            .name("link writer".into())
            .spawn(move || {
                while let Ok(frame) = rx.recv() {
                    let write = |to: &mut Box<dyn Write + Send>, frame: &[u8]| to.write_all(frame);
                    if write(&mut to, &frame).is_err() {
                        break;
                    }
                    let more = rx.try_iter().try_for_each(|frame| write(&mut to, &frame));
                    if more.and_then(|()| to.flush()).is_err() {
                        break;
                    }
                }
            });
        self.tell(News::Welcome(welcome));
        line
    }

    /// Returns whether the session has ended, and not only the connection.
    fn listen(&mut self, mut line: Line) -> bool {
        let from = std::mem::replace(&mut line.from, Box::new(std::io::empty()));
        let mut from = BufReader::with_capacity(1 << 16, from);
        while let Ok(Some(message)) = read(&mut from) {
            let going_on = match message {
                ToClient::Output(id, bytes) => {
                    self.feed(id, |feed| feed.output(&bytes.0));
                    true
                }
                ToClient::Flush(id) => {
                    self.feed(id, Feed::flush);
                    true
                }
                ToClient::Resized(id, size) => {
                    self.feed(id, |feed| feed.resized(size));
                    true
                }
                ToClient::Snapshot(id, size, snapshot) => match self.feeds.get_mut(&id) {
                    Some(feed) => {
                        feed.replace(size, &snapshot);
                        true
                    }
                    None => {
                        let Some(facts) = self.facts.get(&id) else {
                            return false;
                        };
                        let (terminal, feed) = Terminal::mirror(
                            id,
                            size,
                            &snapshot,
                            (**facts).clone(),
                            self.terminals.clone(),
                            self.link.clone(),
                        );
                        self.feeds.insert(id, feed);
                        self.tell(News::Terminal(id, Box::new(terminal)))
                    }
                },
                ToClient::Facts(id, facts) => {
                    self.facts.insert(id, facts.clone());
                    self.tell(News::Facts(id, facts))
                }
                ToClient::State(state) => self.tell(News::State(state)),
                ToClient::Mail(mail) => self.tell(News::Mail(mail)),
                ToClient::Closed(id, interrupted) => {
                    self.feeds.remove(&id);
                    self.facts.remove(&id);
                    self.tell(News::Closed(id, interrupted))
                }
                ToClient::Answer(number, answer) => {
                    let waiting = self.link.0.waiting.lock().unwrap().remove(&number);
                    if let Some(waiting) = waiting {
                        let _ = waiting.try_send(answer);
                    }
                    true
                }
                ToClient::Ended => {
                    self.tell(News::Ended);
                    return true;
                }
                ToClient::Welcome(_) => return false,
            };
            if !going_on {
                return true;
            }
        }
        false
    }

    fn feed(&mut self, id: Id, act: impl FnOnce(&mut Feed)) {
        if let Some(feed) = self.feeds.get_mut(&id) {
            act(feed);
        }
    }
}
