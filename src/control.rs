//! A running session's control socket, for the command line and for agents.
//!
//! Each process listens on `$XDG_RUNTIME_DIR/acid-ui/<pid>.sock`. Only the
//! same user can open the directory, and the kernel confirms who is calling. A
//! connection carries one request and one reply, each a line of JSON. The
//! launcher's own socket (see `launch`) stays separate: opening Acid again
//! still never sends input or commands to a session.
//!
//! No socket IO happens on the UI thread. A connection has a thread of its own,
//! which waits for the answer and notices when its client gives up.
pub mod keys;
mod panes;
mod server;

pub use panes::{Remote, listen, pane};
pub use server::{Replies, Request, Responder, Server};

use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    time::Duration,
};

use crate::layout::Edge;

/// Where shells find the session that runs them.
pub const SOCKET_VARIABLE: &str = "ACID_UI_SOCKET";
pub const PROGRAM_VARIABLE: &str = "ACID_BIN";
pub const PANE_VARIABLE: &str = "MULTI_TERM_PANE";

/// Far more than a person types, and small enough to hold for a moment.
const REQUEST_LIMIT: u64 = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    Right,
    Above,
    Below,
}

impl From<Side> for Edge {
    fn from(side: Side) -> Self {
        match side {
            Side::Left => Self::Left,
            Side::Right => Self::Right,
            Side::Above => Self::Top,
            Side::Below => Self::Bottom,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    /// A new tab after the last one.
    Tab,
    Split {
        beside: Option<String>,
        side: Side,
        /// How much of the divided pane the new one takes.
        ratio: Option<f32>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewPane {
    pub place: Place,
    #[serde(default)]
    pub directory: Option<PathBuf>,
    /// A program and its arguments, or the user's shell if this is empty.
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub keep_open: bool,
    /// Names the tab.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "yes")]
    pub focus: bool,
    /// Answer once the program exits instead of when it starts.
    #[serde(default)]
    pub wait: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Until {
    /// The pane closes or its program exits.
    Exit,
    /// The shell is back at its prompt, or an agent has finished its turn.
    Idle,
    /// The screen or its history matches this regular expression.
    Text(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScrollTo {
    Top,
    Bottom,
    PageUp,
    PageDown,
    /// Lines towards the history if positive.
    Lines(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Select {
    All,
    /// What the last command printed.
    Output,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    #[default]
    Left,
    Middle,
    Right,
}

/// Input for the interface itself. `window` is the pane of a floating window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Gesture {
    Snapshot,
    Click {
        target: String,
        #[serde(default)]
        button: Button,
        #[serde(default = "one")]
        count: usize,
        #[serde(default)]
        modifiers: Vec<String>,
    },
    Hover {
        target: String,
        #[serde(default)]
        modifiers: Vec<String>,
    },
    Drag {
        from: String,
        to: String,
        #[serde(default)]
        modifiers: Vec<String>,
    },
    /// Lines down the page if positive.
    Scroll {
        target: String,
        lines: f32,
        #[serde(default)]
        modifiers: Vec<String>,
    },
    Drop {
        target: String,
        files: Vec<PathBuf>,
    },
    Keys(Vec<String>),
    Type(String),
}

fn one() -> usize {
    1
}

/// Everything a client can ask. Panes and tabs are named the way the user sees
/// them; see `panes::Remote::pane` for the forms.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "kebab-case")]
pub enum Call {
    /// Who is listening. Answered without the UI thread.
    Hello,
    Session,
    Show,
    Detach,
    Kill {
        force: bool,
    },
    New(NewPane),
    Close {
        pane: String,
        force: bool,
    },
    CloseTab {
        tab: String,
        force: bool,
    },
    Focus {
        pane: String,
    },
    FocusTab {
        tab: String,
    },
    /// The next pane in a direction on screen.
    FocusSide {
        from: Option<String>,
        side: Side,
        wrap: bool,
    },
    Send {
        pane: String,
        text: String,
        enter: bool,
    },
    Keys {
        pane: String,
        keys: Vec<String>,
    },
    Paste {
        pane: String,
        text: String,
    },
    Capture {
        pane: String,
        /// Only this many lines at the end, or the visible screen if `None`.
        history: bool,
        lines: Option<usize>,
        /// Keep every screen row on a line of its own.
        wrapped: bool,
    },
    Status {
        pane: String,
    },
    Wait {
        pane: String,
        until: Until,
    },
    Move {
        pane: String,
        side: Side,
        beside: String,
    },
    BreakOut {
        pane: String,
    },
    Swap {
        first: String,
        second: String,
    },
    Resize {
        pane: String,
        side: Side,
        /// A share of the space the two sides divide.
        by: f32,
    },
    Balance {
        tab: String,
    },
    Zoom {
        pane: String,
        on: Option<bool>,
    },
    Scroll {
        pane: String,
        to: ScrollTo,
    },
    Select {
        pane: String,
        /// Reads the selection if `None`.
        what: Option<Select>,
    },
    Links {
        pane: String,
        open: Option<usize>,
    },
    Find {
        /// Every pane if `None`.
        pane: Option<String>,
        pattern: String,
        regex: bool,
        limit: usize,
    },
    RenameTab {
        tab: String,
        name: String,
    },
    MoveTab {
        tab: String,
        position: usize,
    },
    Action {
        name: String,
        pane: Option<String>,
    },
    SaveLayout {
        name: String,
        replace: bool,
    },
    OpenLayout {
        name: String,
    },
    OpenAgent {
        provider: String,
        parent: Option<String>,
        directory: Option<PathBuf>,
    },
    StartTeam {
        manager: String,
        worker: Option<String>,
        workers: Option<usize>,
        managed: bool,
        edits: bool,
        directory: Option<PathBuf>,
    },
    Message {
        pane: String,
        text: String,
    },
    StopAgent {
        pane: String,
    },
    Ui {
        window: Option<String>,
        gesture: Gesture,
    },
}

/// Why a request failed. The command line turns these into exit codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Code {
    Failed,
    /// The request itself makes no sense.
    Usage,
    /// No such pane, tab or element, or more than one.
    NotFound,
    /// A program is still running and `force` was not given.
    Busy,
    /// The session has no open window, and this needs one.
    NoWindow,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub code: Code,
    pub message: String,
}

impl Failure {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn missing(message: impl Into<String>) -> Self {
        Self::new(Code::NotFound, message)
    }

    pub fn window() -> Self {
        Self::new(
            Code::NoWindow,
            "This session has no open window. Run: acid ctl show",
        )
    }
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self::new(Code::Failed, format!("{error:#}"))
    }
}

pub type Reply = std::result::Result<Value, Failure>;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Answer {
    Ok(Value),
    Error(Failure),
}

/// What a socket says about the session behind it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub name: String,
    pub pid: u32,
    /// Ephemeral sessions do not own their name.
    pub ephemeral: bool,
    /// Sessions with one name can run on several displays.
    pub display: String,
    pub version: String,
}

fn uid() -> u32 {
    // SAFETY: geteuid takes no parameters and cannot fail.
    unsafe { libc::geteuid() }
}

/// The directory of all this user's sockets. Nobody else can look inside.
fn directory() -> Result<PathBuf> {
    let dir = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .map_or_else(
            || PathBuf::from(format!("/tmp/acid-ui-{}", uid())),
            |dir| dir.join("acid-ui"),
        );
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(e).with_context(|| format!("Cannot create {}", dir.display()));
        }
        _ => {}
    }
    // Another user could have made the fallback in a shared directory first.
    let info = fs::symlink_metadata(&dir)?;
    ensure!(
        info.is_dir() && info.uid() == uid() && info.mode() & 0o077 == 0,
        "{} must be a directory only you can open",
        dir.display()
    );
    Ok(dir)
}

/// One request to a running session. `None` waits as long as it takes.
pub fn request(socket: &Path, call: &Call, timeout: Option<Duration>) -> Result<Reply> {
    let mut stream = UnixStream::connect(socket)?;
    ensure!(
        crate::launch::same_user(&stream),
        "The session belongs to another user"
    );
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut line = serde_json::to_vec(call)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut answer = String::new();
    match BufReader::new(&stream).read_line(&mut answer) {
        Ok(0) => bail!("The session closed the connection"),
        Ok(_) => {}
        // Either kind can mean that the read timeout passed.
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            bail!("Timed out")
        }
        Err(e) => return Err(e.into()),
    }
    Ok(match serde_json::from_str(&answer)? {
        Answer::Ok(value) => Ok(value),
        Answer::Error(failure) => Err(failure),
    })
}

/// Every session that answers, sorted by name. Removes sockets whose process
/// has died without cleaning up.
pub fn sessions() -> Result<Vec<(PathBuf, Identity)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory()?)?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|kind| kind != "sock") {
            continue;
        }
        match identity(&path) {
            Ok(identity) => found.push((path, identity)),
            Err(e) => {
                let refused = e
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused);
                let pid = path.file_stem().and_then(|stem| stem.to_str());
                if refused && let Some(pid) = pid.and_then(|s| s.parse::<i32>().ok())
                    && pid > 0
                    // SAFETY: signal 0 checks existence without sending a signal.
                    && unsafe { libc::kill(pid, 0) } < 0
                    && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
    found.sort_by(|(_, a), (_, b)| (&a.name, a.pid).cmp(&(&b.name, b.pid)));
    Ok(found)
}

pub fn identity(socket: &Path) -> Result<Identity> {
    match request(socket, &Call::Hello, Some(Duration::from_secs(2)))? {
        Ok(value) => Ok(serde_json::from_value(value)?),
        Err(failure) => bail!(failure.message),
    }
}

/// Reads one line, or fails if it is longer than any real request.
fn read_request(stream: &UnixStream) -> Result<Call> {
    let mut line = Vec::new();
    BufReader::new(stream.take(REQUEST_LIMIT)).read_until(b'\n', &mut line)?;
    ensure!(
        line.ends_with(b"\n"),
        "The request is incomplete or too long"
    );
    Ok(serde_json::from_slice(&line)?)
}

fn write_reply(mut stream: &UnixStream, reply: Reply) {
    let answer = match reply {
        Ok(value) => Answer::Ok(value),
        Err(failure) => Answer::Error(failure),
    };
    if let Ok(mut line) = serde_json::to_vec(&answer) {
        line.push(b'\n');
        let _ = stream.write_all(&line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(call: Call) {
        let text = serde_json::to_string(&call).unwrap();
        assert!(!text.contains('\n'), "{text}");
        assert_eq!(serde_json::from_str::<Call>(&text).unwrap(), call, "{text}");
    }

    #[test]
    fn requests_fit_on_one_line_and_survive_the_trip() {
        round_trip(Call::Hello);
        round_trip(Call::Send {
            pane: "3".into(),
            text: "two\nlines\r\u{1b}[A é".into(),
            enter: true,
        });
        round_trip(Call::Wait {
            pane: "1".into(),
            until: Until::Text("a|b".into()),
        });
        round_trip(Call::Scroll {
            pane: "1".into(),
            to: ScrollTo::Lines(-4),
        });
        round_trip(Call::Ui {
            window: None,
            gesture: Gesture::Click {
                target: "confirm".into(),
                button: Button::Right,
                count: 2,
                modifiers: vec!["ctrl".into()],
            },
        });
    }

    #[test]
    fn omitted_options_have_defaults() {
        let call: Call =
            serde_json::from_str(r#"{"method":"new","params":{"place":"tab"}}"#).unwrap();
        let Call::New(new) = call else { panic!() };
        assert!(new.focus && new.command.is_empty() && !new.wait);
        let call: Call = serde_json::from_str(
            r#"{"method":"ui","params":{"gesture":{"click":{"target":"confirm"}}}}"#,
        )
        .unwrap();
        let Call::Ui { gesture, .. } = call else {
            panic!()
        };
        assert!(matches!(gesture, Gesture::Click { count: 1, .. }));
    }
}
