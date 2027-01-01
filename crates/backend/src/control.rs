//! Programs inside a session can see and use its terminals.
//!
//! Every process serves one abstract socket next to the one that raises its
//! window. A request is one line of JSON and so is the answer, which can take
//! as long as the question asks for. Only processes of the same user in the
//! same network namespace can connect, so a sandboxed command cannot.
//!
//! `client` is the command line, `mcp` offers the messages of a team as tools,
//! and `crate::session` carries the requests out.
pub mod client;
pub mod join;
pub mod mcp;
pub mod server;
pub mod skill;
pub mod stats;

use crate::{agents::Provider, launch, layout::Id};
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::OnceLock,
};

/// Set in every terminal, along with `MULTI_TERM_PANE`.
pub static DESKTOP_ENV: OnceLock<[(String, String); 2]> = OnceLock::new();
pub const SOCKET: &str = "MULTI_TERM_SOCKET";
pub const PANE: &str = "MULTI_TERM_PANE";
/// A full message, escaped as JSON, with room for the rest of the request.
const MAX_CALL: u64 = 256 * 1024;
const MAX_ANSWER: u64 = 16 * 1024 * 1024;

pub type Answer = Result<Reply, Fault>;

#[derive(Debug, Serialize, Deserialize)]
pub struct Call {
    /// The terminal the caller runs in.
    pub pane: Option<Id>,
    pub request: Request,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    Right,
    Down,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub to: String,
    pub text: String,
    pub title: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Request {
    Activity,
    Select {
        id: Id,
    },
    List,
    /// What an agent needs to know about its team. Also says that it has the messaging tools.
    Brief,
    /// Consume the one-time folder grant at Codex startup.
    WorkerFolder,
    /// Let a peer finish native onboarding before launching the same CLI.
    AwaitAgent {
        id: Id,
    },
    Team,
    Feed,
    Post {
        text: String,
    },
    Claim {
        path: String,
        release: bool,
    },
    Batch {
        id: Id,
        text: String,
    },
    Result {
        id: Id,
    },
    Stop {
        id: Id,
    },
    Dispatch {
        assignments: Vec<Assignment>,
    },
    Send {
        to: String,
        text: String,
        /// What the task is called on the map of the team.
        title: Option<String>,
        interrupt: bool,
    },
    Ask {
        to: String,
        text: String,
        seconds: u64,
    },
    Inbox {
        seconds: Option<u64>,
    },
    /// The state of an agent that cannot tell its terminal directly.
    Report {
        state: String,
        need: Option<String>,
    },
    /// Read a teammate's screen. `Read` works for any terminal.
    Glance {
        member: String,
        lines: Option<usize>,
    },
    Read {
        target: String,
        lines: Option<usize>,
    },
    Run {
        command: Vec<String>,
        name: Option<String>,
        split: Option<Split>,
        directory: PathBuf,
        path: Option<String>,
    },
    Hire {
        provider: Provider,
        task: String,
    },
    Open {
        agent: Provider,
        name: Option<String>,
        task: Option<String>,
        directory: PathBuf,
    },
    Wait {
        target: String,
        text: Option<String>,
        seconds: u64,
    },
    Type {
        target: String,
        text: String,
        enter: bool,
    },
    Key {
        target: String,
        keys: Vec<String>,
    },
    Close {
        target: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Reply {
    Done,
    Terminals {
        terminals: Vec<TerminalInfo>,
    },
    Team {
        members: Vec<MemberInfo>,
    },
    Sent {
        deliveries: Vec<Delivery>,
    },
    Messages {
        messages: Vec<Message>,
    },
    Text {
        text: String,
    },
    Opened {
        id: Id,
        name: String,
    },
    Finished {
        exit_code: Option<i32>,
        state: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub id: Id,
    pub tab: usize,
    pub name: String,
    pub program: String,
    pub directory: PathBuf,
    pub agent: Option<Provider>,
    pub state: String,
    pub focused: bool,
    /// The caller's own terminal.
    pub you: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MemberInfo {
    pub id: Id,
    pub name: String,
    pub agent: Provider,
    /// `manager`, `worker`, or `agent` outside of the caller's team.
    pub role: String,
    pub state: String,
    /// What it was given to do and how that stands.
    pub task: Option<String>,
    pub unread: usize,
    pub you: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Delivery {
    pub to: String,
    pub status: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub from: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Failed,
    /// No such terminal or agent, or more than one.
    Target,
    Refused,
    Timeout,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Fault {
    pub code: Code,
    pub message: String,
}

impl Fault {
    fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(Code::Failed, message)
    }

    pub fn target(message: impl Into<String>) -> Self {
        Self::new(Code::Target, message)
    }

    pub fn refused(message: impl Into<String>) -> Self {
        Self::new(Code::Refused, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(Code::Timeout, message)
    }
}

impl From<anyhow::Error> for Fault {
    fn from(error: anyhow::Error) -> Self {
        Self::failed(format!("{error:#}"))
    }
}

static ADDRESS: OnceLock<String> = OnceLock::new();

/// The socket this process serves. Its terminals get it in their environment.
pub fn address() -> Option<&'static str> {
    ADDRESS.get().map(String::as_str)
}

/// `None` is an independent window, which has no name to share.
pub fn address_of(session: Option<&str>) -> String {
    match session {
        Some(name) => format!("control-{}{name}", launch::scope()),
        None => format!("control-{}window-{}", launch::scope(), std::process::id()),
    }
}

/// Sends one request and waits for its answer. `started` receives a handle
/// that ends the wait from another thread.
pub fn call(address: &str, call: &Call, started: impl FnOnce(&UnixStream)) -> Result<Answer> {
    let mut stream = match launch::connect(address.as_bytes()) {
        Ok(stream) => stream,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied || sandboxed(&error) => {
            anyhow::bail!(
                "This command runs in a sandbox that cannot reach Acid. Run it again outside the sandbox, as a plain command without pipes or redirections."
            )
        }
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            anyhow::bail!(
                "Acid is not reachable. The session has ended, or this command runs in a sandbox."
            )
        }
        Err(error) => return Err(error).context("Acid is not reachable"),
    };
    anyhow::ensure!(
        launch::same_user(&stream),
        "The session belongs to another user"
    );
    started(&stream);
    let mut line = serde_json::to_vec(call)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut answer = String::new();
    BufReader::new(stream.take(MAX_ANSWER)).read_line(&mut answer)?;
    anyhow::ensure!(!answer.is_empty(), "The session ended");
    serde_json::from_str(&answer).context("This session runs another version of Acid")
}

fn sandboxed(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::EPERM)
}

/// The terminal this process runs in, if any.
pub fn own_pane() -> Option<Id> {
    std::env::var(PANE).ok()?.parse().ok()
}
