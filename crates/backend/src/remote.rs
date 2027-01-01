//! A session in one process and its windows in another, maybe on another computer.
//!
//! [`serve`] owns the session and [`link`] is the other end, which gives a
//! window a [`crate::session::Session`] that behaves as if it was here. They
//! exchange frames over any stream of bytes: a socket on the same computer, or
//! the standard input and output of `ssh`. The optional tailnet listener is separate.
//!
//! Terminals are mirrored, see [`crate::terminal::mirror`]. Everything else is
//! small, so the server sends it again as a whole whenever it has changed.
pub mod command;
pub mod link;
pub mod serve;
pub mod tailnet;

pub use link::{Link, News};

use crate::{
    agents::{Provider, Start, Team, mail::Shown},
    layout::{Axis, Id, Layout},
    settings::{Revision, WriteOutcome},
    terminal::{Size, mirror::Facts},
    theme::Theme,
};
use alacritty_terminal::term::Snapshot;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::{
    fmt,
    io::{self, Read, Write},
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Add one for every change of the types in here, or of any type they contain.
/// Both sides have to agree, and an older one can only say so.
pub const PROTOCOL: u32 = 10;
/// Sent first by both, so that anything else on the line is noticed at once.
const MAGIC: &[u8; 8] = b"mt-link\n";
/// A snapshot with a very long history is the largest.
const MAX_FRAME: usize = 256 << 20;

/// Bytes that are copied at once and not one by one.
#[derive(Clone, PartialEq)]
pub struct Bytes(pub Vec<u8>);

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for Bytes {
    /// Input can contain a password.
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} bytes", self.0.len())
    }
}

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = Bytes;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("bytes")
            }

            fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<Bytes, E> {
                Ok(Bytes(bytes.to_vec()))
            }
        }
        input.deserialize_bytes(Visitor)
    }
}

/// Linux paths can contain arbitrary bytes. Serde's default path codec fails
/// for non-UTF-8 directory names and would drop a whole state update.
pub(crate) mod path {
    use super::*;
    use std::{
        ffi::OsString,
        os::unix::ffi::{OsStrExt, OsStringExt},
        path::Path,
    };

    pub fn serialize<S: Serializer>(path: &Path, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_bytes(path.as_os_str().as_bytes())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<PathBuf, D::Error> {
        // JSON checkpoints encode raw path bytes as an array.
        let bytes = if input.is_human_readable() {
            Vec::<u8>::deserialize(input)?
        } else {
            Bytes::deserialize(input)?.0
        };
        Ok(OsString::from_vec(bytes).into())
    }
}

/// Clocks of two computers have nothing in common, so times are sent relative
/// to a moment that both know. That is when the server first sent one.
static EPOCH: Mutex<Option<Instant>> = Mutex::new(None);

fn epoch() -> Instant {
    *EPOCH.lock().unwrap().get_or_insert_with(Instant::now)
}

/// How long ago the epoch was, for the other side.
fn age() -> Duration {
    epoch().elapsed()
}

fn adopt_epoch(age: Duration) {
    if let Some(time) = Instant::now().checked_sub(age) {
        *EPOCH.lock().unwrap() = Some(time);
    }
}

/// For `#[serde(with = "crate::remote::moment")]`.
pub mod moment {
    use super::*;

    pub fn serialize<S: Serializer>(time: &Instant, out: S) -> Result<S::Ok, S::Error> {
        let epoch = epoch();
        let after = time.saturating_duration_since(epoch).as_micros() as i64;
        let before = epoch.saturating_duration_since(*time).as_micros() as i64;
        (after - before).serialize(out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Instant, D::Error> {
        let micros = i64::deserialize(input)?;
        let distance = Duration::from_micros(micros.unsigned_abs());
        let time = match micros {
            0.. => epoch().checked_add(distance),
            _ => epoch().checked_sub(distance),
        };
        Ok(time.unwrap_or_else(Instant::now))
    }
}

pub mod moment_or_none {
    use super::*;

    #[derive(Serialize, Deserialize)]
    struct Moment(#[serde(with = "moment")] Instant);

    pub fn serialize<S: Serializer>(time: &Option<Instant>, out: S) -> Result<S::Ok, S::Error> {
        time.map(Moment).serialize(out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Instant>, D::Error> {
        Ok(Option::<Moment>::deserialize(input)?.map(|moment| moment.0))
    }
}

/// The preferences of a window that matter to programs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Style {
    pub theme: Theme,
    pub cursor: crate::settings::Cursor,
    pub scrollback: usize,
    pub inherit_directory: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum ToServer {
    /// The first message.
    Hello(Style),
    /// The last paste failure seen by this window accompanies dependent input.
    Typed(Id, Bytes, u64),
    /// Written by the terminal for a program, such as a mouse event.
    Report(Id, Bytes),
    /// The user has pasted. The text can take a while to arrive.
    PasteBegins(Id, u64),
    Paste(Id, u64, String),
    Resize(Id, Size),
    Focus(Id, bool),
    /// The user looks at a terminal, so its mark goes.
    Seen(Id),
    /// Get a terminal out of a mode that a program left behind.
    Reset(Id),
    /// The terminals on the screen.
    Visible(Vec<Id>),
    /// With a number that comes back in [`State`].
    Layout(u64, Layout),
    Style(Style),
    /// The user has read the alert.
    Dismiss,
    Close(Id),
    Ask(u64, Ask),
}

/// Something that has an answer. Each one says what an error would mean.
#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    /// Another shell, in a tab of its own or next to the focused one.
    Add(Option<Axis>, Size),
    Reopen(Size),
    Start(Start, Option<Id>, #[serde(with = "path")] PathBuf, Size),
    AddWorker(Id, Provider),
    /// To any agent.
    Tell(Id, String),
    Interrupt(Id),
    StopTeam(Id),
    Brief(Id, String),
    /// Which of them would lose work.
    Busy(Vec<Id>),
    /// Where a new terminal would start.
    Directory,
    Sessions,
    Layouts,
    /// A saved layout.
    LoadLayout(String),
    OpenLayout(String, Vec<Size>),
    SaveLayout(String, Option<Revision>),
    Review(Id, Option<crate::worktree::Selection>),
    Usage,
    Inventory(Id, Provider, crate::inventory::Change),
    InstallSkill,
    End,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Answer {
    Done,
    Id(Id),
    Flag(bool),
    Ids(Vec<Id>),
    Count(usize),
    Directory(#[serde(with = "path")] PathBuf),
    Names(Vec<String>),
    /// A layout as JSON, because its fields are optional.
    Layout(String),
    Saved(WriteOutcome),
    Diff(String),
    Brief(String),
    Usage(Box<crate::usage::Report>),
    Inventory(Box<crate::inventory::Report>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub name: String,
    /// Reusing a name must never reconnect a window to different programs.
    instance: u128,
    #[serde(with = "path")]
    pub directory: PathBuf,
    /// The computer, for the title of the window.
    pub host: String,
    /// Agents that can be started there.
    pub providers: Vec<Provider>,
    pub skill: bool,
    age: Duration,
}

/// What all windows of a session have in common.
#[derive(Serialize, Deserialize)]
pub struct State {
    /// The last layout of this window that is part of it. While a newer one is
    /// on its way, this would undo it.
    pub echo: u64,
    pub layout: Layout,
    pub teams: Vec<Team>,
    pub parents: Vec<(Id, Id)>,
    pub alert: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub enum ToClient {
    Welcome(Welcome),
    Facts(Id, Box<Facts>),
    Snapshot(Id, Size, Box<Snapshot>),
    Output(Id, Bytes),
    Flush(Id),
    Resized(Id, Size),
    State(Box<State>),
    Mail(Shown),
    Closed(Id, bool),
    /// The last terminal has closed.
    Ended,
    Answer(u64, Result<Answer, String>),
}

fn encode(message: &impl Serialize) -> Vec<u8> {
    // Every type in here can be serialized, so there is nothing to report.
    postcard::to_extend(message, vec![0; 4]).map_or_else(
        |_| vec![],
        |mut frame| {
            let len = (frame.len() - 4) as u32;
            frame[..4].copy_from_slice(&len.to_le_bytes());
            frame
        },
    )
}

/// `None` at the end of the stream.
fn read<T: for<'de> Deserialize<'de>>(from: &mut impl Read) -> Result<Option<T>> {
    let mut len = [0; 4];
    match from.read_exact(&mut len) {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        result => result?,
    }
    let len = u32::from_le_bytes(len) as usize;
    ensure!(len <= MAX_FRAME, "The connection is out of step");
    let mut frame = Vec::new();
    // Grows with what arrives, not with what was announced.
    from.take(len as u64).read_to_end(&mut frame)?;
    if frame.len() < len {
        return Ok(None);
    }
    let message = postcard::from_bytes(&frame).context("The connection is out of step")?;
    Ok(Some(message))
}

fn greet(to: &mut impl Write) -> io::Result<()> {
    to.write_all(MAGIC)?;
    to.write_all(&PROTOCOL.to_le_bytes())?;
    to.flush()
}

fn meet(from: &mut impl Read) -> Result<()> {
    let mut hello = [0; 12];
    from.read_exact(&mut hello)
        .context("The other side closed the connection")?;
    ensure!(
        hello.starts_with(MAGIC),
        "The other side answered with {:?}. Does its shell print something at login?",
        String::from_utf8_lossy(&hello)
    );
    let version = u32::from_le_bytes(hello[8..].try_into().unwrap());
    ensure!(
        version == PROTOCOL,
        "Install the same version of Acid on both computers. This one speaks protocol {PROTOCOL}, the other one {version}"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
