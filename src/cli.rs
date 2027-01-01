//! `multi-term COMMAND`: everything the window can do, for scripts and agents.
//! Each command is one request to a running session's control socket; see
//! `control`. Without a command word, `launch` starts or reopens a session.
//!
//! The exit code says what happened: 0 done, 1 failed, 2 wrong usage, 3 no such
//! session, pane or element, 4 no session to talk to. Waiting for a program
//! exits with that program's own status.
mod args;
mod print;
mod skill;

use crate::{
    agents::Provider,
    bindings::{
        Binding, Bindings, action, action_name,
        rebind::{self, Owner, Shortcut},
    },
    blueprint::Blueprint,
    commands::shortcut_commands,
    control::{
        self, Button, Call, Code, Failure, Gesture, Identity, NewPane, PANE_VARIABLE,
        PROGRAM_VARIABLE, Place, SOCKET_VARIABLE, ScrollTo, Select, Side, Until,
    },
    settings::Settings,
    workspace::Workspace,
};
use args::{Args, Opt, Spec, number};
use serde_json::{Value, json};
use std::{
    env,
    ffi::{OsStr, OsString},
    io::{self, IsTerminal, Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};

const PATIENCE: Duration = Duration::from_secs(30);
const START: Duration = Duration::from_secs(20);

/// Why a command stopped, with the exit code it leaves.
#[derive(Debug)]
pub struct Exit {
    pub code: u8,
    pub message: String,
}

impl Exit {
    fn new(code: u8, message: impl Into<String>) -> Self {
        let message = message.into();
        Self { code, message }
    }

    fn usage(message: impl Into<String>) -> Self {
        Self::new(2, message)
    }

    /// Only the code matters, such as a program's own status.
    fn silent(code: u8) -> Self {
        Self::new(code, "")
    }
}

impl From<anyhow::Error> for Exit {
    fn from(error: anyhow::Error) -> Self {
        Self::new(1, format!("{error:#}"))
    }
}

impl From<Failure> for Exit {
    fn from(failure: Failure) -> Self {
        let code = match failure.code {
            Code::Failed | Code::Busy | Code::NoWindow => 1,
            Code::Usage => 2,
            Code::NotFound => 3,
        };
        Self::new(code, failure.message)
    }
}

type Done<T = ()> = Result<T, Exit>;

const PANE: Opt = ("pane", Some('p'), true);
const TAB: Opt = ("tab", Some('t'), true);
const DIRECTORY: Opt = ("directory", Some('d'), true);
const FORCE: Opt = ("force", Some('f'), false);
const TIMEOUT: Opt = ("timeout", None, true);
const LEFT: Opt = ("left", None, false);
const RIGHT: Opt = ("right", None, false);
const ABOVE: Opt = ("above", None, false);
const BELOW: Opt = ("below", None, false);
const RATIO: Opt = ("ratio", None, true);
const ENV: Opt = ("env", Some('E'), true);
const NAME: Opt = ("name", Some('n'), true);
const KEEP: Opt = ("keep-open", Some('k'), false);
const NO_FOCUS: Opt = ("no-focus", None, false);
const WAIT: Opt = ("wait", None, false);
const WINDOW: Opt = ("window", Some('w'), true);
const MODIFIER: Opt = ("modifier", Some('m'), true);
const SHOW: Opt = ("show", None, false);
const REGEX: Opt = ("regex", None, false);

const ANY: usize = usize::MAX;

const fn spec(
    name: &'static str,
    usage: &'static str,
    about: &'static str,
    options: &'static [Opt],
    count: (usize, usize),
) -> Spec {
    Spec {
        name,
        usage,
        about,
        options,
        count,
        program: false,
    }
}

const fn program(mut spec: Spec) -> Spec {
    spec.program = true;
    spec
}

const COMMANDS: &[Spec] = &[
    spec("sessions", "", "List running sessions", &[], (0, 0)),
    spec("ls", "", "List a session's tabs and panes", &[], (0, 0)),
    spec(
        "new",
        "NAME [-d DIR] [--layout LAYOUT] [--overview]",
        "Start a session with its own window",
        &[DIRECTORY, ("layout", None, true), ("overview", None, false)],
        (1, 1),
    ),
    spec("show", "", "Open or raise the window", &[], (0, 0)),
    spec(
        "detach",
        "",
        "Close the window and keep the session",
        &[],
        (0, 0),
    ),
    spec(
        "kill",
        "[--force]",
        "End the session and all its programs",
        &[FORCE],
        (0, 0),
    ),
    program(spec(
        "run",
        "[--left|--right|--above|--below] [-p PANE] [--ratio R] [-d DIR] [-E NAME=VALUE] [-n NAME] [--keep-open] [--no-focus] [--wait] [--] PROGRAM [ARGS]",
        "Run a program in a new tab, or beside a pane",
        &[
            LEFT, RIGHT, ABOVE, BELOW, PANE, RATIO, DIRECTORY, ENV, NAME, KEEP, NO_FOCUS, WAIT,
        ],
        (1, ANY),
    )),
    program(spec(
        "split",
        "[--left|--right|--above|--below] [-p PANE] [--ratio R] [-d DIR] [-E NAME=VALUE] [--keep-open] [--no-focus] [--wait] [[--] PROGRAM [ARGS]]",
        "Divide a pane, to the right by default, and print the new pane's ID",
        &[
            LEFT, RIGHT, ABOVE, BELOW, PANE, RATIO, DIRECTORY, ENV, NAME, KEEP, NO_FOCUS, WAIT,
        ],
        (0, ANY),
    )),
    program(spec(
        "tab new",
        "[-d DIR] [-E NAME=VALUE] [-n NAME] [--keep-open] [--no-focus] [--wait] [[--] PROGRAM [ARGS]]",
        "Open a tab and print its pane's ID",
        &[DIRECTORY, ENV, NAME, KEEP, NO_FOCUS, WAIT],
        (0, ANY),
    )),
    spec("tab focus", "TAB", "Go to a tab", &[], (1, 1)),
    spec(
        "tab rename",
        "[-t TAB] NAME",
        "Name a tab, or use \"\" for its automatic name",
        &[TAB],
        (1, 1),
    ),
    spec(
        "tab move",
        "[-t TAB] POSITION",
        "Move a tab in the bar",
        &[TAB],
        (1, 1),
    ),
    spec(
        "tab close",
        "TAB [--force]",
        "End every program in a tab",
        &[FORCE],
        (1, 1),
    ),
    spec(
        "close",
        "PANE [--force]",
        "End a pane's program and close it",
        &[PANE, FORCE],
        (0, 1),
    ),
    spec(
        "focus",
        "PANE | --left|--right|--above|--below [-p PANE] [--wrap]",
        "Go to a pane",
        &[LEFT, RIGHT, ABOVE, BELOW, PANE, ("wrap", None, false)],
        (0, 1),
    ),
    spec(
        "send",
        "-p PANE [--enter] [TEXT]",
        "Type exact text into a pane, from standard input if none is given",
        &[PANE, ("enter", None, false)],
        (0, ANY),
    ),
    spec(
        "key",
        "-p PANE KEY...",
        "Press keys in a pane, such as ctrl+c or enter",
        &[PANE],
        (1, ANY),
    ),
    spec(
        "paste",
        "-p PANE [TEXT]",
        "Paste into a pane as one block",
        &[PANE],
        (0, ANY),
    ),
    spec(
        "capture",
        "[-p PANE] [--history] [--lines N] [--wrapped]",
        "Print a pane's screen, or its scrollback too",
        &[
            PANE,
            ("history", None, false),
            ("lines", None, true),
            ("wrapped", None, false),
        ],
        (0, 1),
    ),
    spec("status", "[PANE]", "Describe a pane", &[PANE], (0, 1)),
    spec(
        "wait",
        "PANE [--for exit|idle] [--text REGEX] [--timeout SECONDS]",
        "Wait for a program to exit, a prompt, or text on screen or in the scrollback",
        &[PANE, ("for", None, true), ("text", None, true), TIMEOUT],
        (0, 1),
    ),
    spec(
        "move",
        "[-p PANE] --left|--right|--above|--below OTHER | --new-tab",
        "Move a pane beside another, or to its own tab",
        &[PANE, LEFT, RIGHT, ABOVE, BELOW, ("new-tab", None, false)],
        (0, 1),
    ),
    spec(
        "swap",
        "[-p PANE] OTHER",
        "Exchange two panes",
        &[PANE],
        (1, 1),
    ),
    spec(
        "resize",
        "[-p PANE] --left|--right|--above|--below PERCENT",
        "Move a pane's divider",
        &[PANE, LEFT, RIGHT, ABOVE, BELOW],
        (1, 1),
    ),
    spec(
        "balance",
        "[-t TAB]",
        "Give a tab's panes equal space",
        &[TAB],
        (0, 0),
    ),
    spec(
        "zoom",
        "[PANE] [--on|--off]",
        "Fill the tab with one pane, or show them all again",
        &[PANE, ("on", None, false), ("off", None, false)],
        (0, 1),
    ),
    spec(
        "scroll",
        "[-p PANE] top|bottom|page-up|page-down|LINES",
        "Scroll a pane, towards its history if LINES is positive",
        &[PANE],
        (1, 1),
    ),
    spec(
        "select",
        "[-p PANE] [all|output|none]",
        "Select text and print it",
        &[PANE],
        (0, 1),
    ),
    spec(
        "links",
        "[-p PANE] [--open N]",
        "List or open the links on screen",
        &[PANE, ("open", None, true)],
        (0, 0),
    ),
    spec(
        "find",
        "[-p PANE] [--regex] [--limit N] TEXT",
        "Search the scrollback of one pane or all of them",
        &[PANE, REGEX, ("limit", None, true)],
        (1, 1),
    ),
    spec(
        "do",
        "ACTION [-p PANE]",
        "Run any command from the command palette",
        &[PANE],
        (1, 1),
    ),
    spec(
        "actions",
        "",
        "List the actions and their shortcuts",
        &[],
        (0, 0),
    ),
    spec("layout ls", "", "List saved layouts", &[], (0, 0)),
    spec(
        "layout save",
        "NAME [--replace]",
        "Save the session's tabs, splits and folders",
        &[("replace", None, false)],
        (1, 1),
    ),
    spec(
        "layout open",
        "NAME",
        "Add a saved layout's tabs to the session",
        &[],
        (1, 1),
    ),
    spec("agent ls", "", "List agent programs", &[], (0, 0)),
    spec(
        "agent open",
        "NAME [-p PANE] [-d DIR]",
        "Open an agent in a new tab, linked to the agent that asked",
        &[PANE, DIRECTORY],
        (1, 1),
    ),
    spec(
        "agent team",
        "MANAGER [--worker NAME] [--workers N] [--managed] [--allow-edits] [-d DIR]",
        "Open a manager and 1 to 4 workers, using codex or claude",
        &[
            DIRECTORY,
            ("worker", None, true),
            ("workers", None, true),
            ("managed", None, false),
            ("allow-edits", None, false),
        ],
        (1, 1),
    ),
    spec(
        "agent send",
        "-p PANE [TEXT]",
        "Message a managed agent",
        &[PANE],
        (0, ANY),
    ),
    spec(
        "agent stop",
        "-p PANE",
        "Stop a managed team",
        &[PANE],
        (0, 1),
    ),
    spec("config list", "", "Show every preference", &[], (0, 0)),
    spec("config get", "KEY", "Show a preference", &[], (1, 1)),
    spec(
        "config set",
        "KEY VALUE",
        "Change a preference in every session",
        &[],
        (2, 2),
    ),
    spec(
        "config reset",
        "KEY",
        "Return a preference to its default",
        &[],
        (1, 1),
    ),
    spec(
        "config themes",
        "",
        "List theme names for config set theme",
        &[],
        (0, 0),
    ),
    spec(
        "config path",
        "",
        "Show where preferences are saved",
        &[],
        (0, 0),
    ),
    spec("keys list", "", "Show every shortcut", &[], (0, 0)),
    spec(
        "keys set",
        "ACTION KEY [--force]",
        "Set an action's main shortcut",
        &[FORCE],
        (2, 2),
    ),
    spec(
        "keys clear",
        "ACTION",
        "Leave an action without shortcuts",
        &[],
        (1, 1),
    ),
    spec(
        "keys reset",
        "ACTION",
        "Return an action to its default shortcuts",
        &[],
        (1, 1),
    ),
    spec(
        "ui",
        "[-w PANE]",
        "List what is on screen and can be clicked",
        &[WINDOW],
        (0, 0),
    ),
    spec(
        "ui click",
        "TARGET [--button left|middle|right] [--count N] [-m MODIFIER] [-w PANE] [--show]",
        "Click an element",
        &[
            ("button", Some('b'), true),
            ("count", Some('c'), true),
            MODIFIER,
            WINDOW,
            SHOW,
        ],
        (1, 1),
    ),
    spec(
        "ui hover",
        "TARGET [-m MODIFIER] [-w PANE] [--show]",
        "Rest the pointer on an element",
        &[MODIFIER, WINDOW, SHOW],
        (1, 1),
    ),
    spec(
        "ui drag",
        "FROM TO [-m MODIFIER] [-w PANE] [--show]",
        "Drag from one element to another",
        &[MODIFIER, WINDOW, SHOW],
        (2, 2),
    ),
    spec(
        "ui scroll",
        "TARGET LINES [-m MODIFIER] [-w PANE] [--show]",
        "Turn the wheel over an element, down if positive",
        &[MODIFIER, WINDOW, SHOW],
        (2, 2),
    ),
    spec(
        "ui drop",
        "TARGET FILE... [-w PANE] [--show]",
        "Drop files on an element",
        &[WINDOW, SHOW],
        (2, ANY),
    ),
    spec(
        "ui key",
        "KEY... [-w PANE] [--show]",
        "Press keys in the window",
        &[WINDOW, SHOW],
        (1, ANY),
    ),
    spec(
        "ui type",
        "TEXT [-w PANE] [--show]",
        "Type into the open text field",
        &[WINDOW, SHOW],
        (1, 1),
    ),
    spec(
        "skill show",
        "",
        "Print the instructions for agents",
        &[],
        (0, 0),
    ),
    spec(
        "skill status",
        "[AGENT...]",
        "Show where the skill is installed",
        &[],
        (0, 3),
    ),
    spec(
        "skill setup",
        "[AGENT...] [--force]",
        "Install the skill for codex, claude and antigravity",
        &[FORCE],
        (0, 3),
    ),
    spec(
        "skill remove",
        "[AGENT...] [--force]",
        "Remove the skill",
        &[FORCE],
        (0, 3),
    ),
];

fn help() -> String {
    let rows: Vec<_> = COMMANDS
        .iter()
        .map(|spec| vec![format!("  {}", spec.name), spec.about.into()])
        .collect();
    format!(
        "Control a running Multi Term session.

Usage: multi-term COMMAND [OPTIONS]

{}
  -s, --session NAME   A session's name or pid:NUMBER
      --json           Print the whole reply as JSON
  -h, --help           Show a command's options

PANE is an ID from `multi-term ls`, a place such as 2.1, a title or `focused`.
TAB is a position, a name, pane:ID or `current`. Inside a session, commands use
that session and, where PANE is optional, the pane they run in.

Exit codes: 0 done, 1 failed, 2 wrong usage, 3 not found, 4 no session.
A command that waits for a program exits with the program's status.
",
        print::table(&rows)
    )
}

/// The rest of the command line, if it starts with a command.
pub struct Request(Vec<OsString>);

/// `None` leaves the command line to `launch`.
pub fn command() -> Option<Request> {
    request(env::args_os().skip(1).collect())
}

fn request(mut args: Vec<OsString>) -> Option<Request> {
    // `-s NAME COMMAND` and `--json COMMAND` read naturally too.
    let mut leading = 0;
    while let Some(arg) = args.get(leading).and_then(|arg| arg.to_str()) {
        leading += match arg {
            "-s" | "--session" => 2,
            "--json" => 1,
            _ if arg.starts_with("--session=") => 1,
            _ => break,
        };
    }
    let word = args.get(leading)?.to_str()?;
    let help = word == "help";
    let known = help
        || COMMANDS
            .iter()
            .any(|spec| spec.name.split(' ').next() == Some(word));
    if !known {
        return None;
    }
    if leading > 0 {
        let options: Vec<_> = args.drain(..leading).collect();
        // Help is the same for every session.
        if !help {
            let words = find(&args).map_or(1, |spec| spec.name.split(' ').count());
            args.splice(words..words, options);
        }
    }
    Some(Request(args))
}

/// The commands whose names start with a word, such as `tab`.
fn group(word: &OsStr) -> Option<String> {
    let known: Vec<_> = COMMANDS
        .iter()
        .filter(|spec| {
            spec.name
                .split(' ')
                .next()
                .is_some_and(|first| word == first)
        })
        .map(|spec| format!("  multi-term {} {}", spec.name, spec.usage))
        .collect();
    (!known.is_empty()).then(|| format!("Usage:\n{}", known.join("\n")))
}

fn describe(spec: &Spec) -> String {
    format!(
        "{}.\n\nUsage: multi-term {} {}\n",
        spec.about, spec.name, spec.usage
    )
}

/// The longest command that these arguments start with.
fn find(args: &[OsString]) -> Option<&'static Spec> {
    COMMANDS
        .iter()
        .filter(|spec| {
            let mut args = args.iter();
            spec.name
                .split(' ')
                .all(|word| args.next().is_some_and(|arg| arg == word))
        })
        .max_by_key(|spec| spec.name.len())
}

fn parse(args: Vec<OsString>) -> Done<(&'static Spec, Args)> {
    let spec = find(&args).ok_or_else(|| Exit::usage(group(&args[0]).unwrap_or_else(help)))?;
    let words = spec.name.split(' ').count();
    Args::parse(spec, args.into_iter().skip(words))
        .map(|args| (spec, args))
        .map_err(|e| {
            Exit::usage(format!(
                "{}\nUsage: multi-term {} {}",
                e.message, spec.name, spec.usage
            ))
        })
}

/// Whether a command line makes sense, without running it.
#[cfg(test)]
fn check(args: Vec<OsString>) -> Done {
    parse(args).map(drop)
}

impl Request {
    pub fn run(self) -> ExitCode {
        match self.answer() {
            Ok(()) => ExitCode::SUCCESS,
            Err(exit) => {
                if !exit.message.is_empty() {
                    let _ = writeln!(io::stderr(), "multi-term: {}", exit.message);
                }
                ExitCode::from(exit.code)
            }
        }
    }

    fn answer(self) -> Done {
        let mut args = self.0;
        // Asking about a command must never run it, whatever follows its name.
        if args[0] == "help" {
            args.remove(0);
            return out(&match find(&args) {
                Some(spec) => describe(spec),
                None => args
                    .first()
                    .and_then(|word| group(word))
                    .map_or_else(help, |usage| usage + "\n"),
            });
        }
        if find(&args).is_none()
            && args
                .get(1)
                .is_some_and(|arg| arg == "-h" || arg == "--help")
            && let Some(usage) = group(&args[0])
        {
            return out(&(usage + "\n"));
        }
        let (spec, args) = parse(args)?;
        if args.has("help") {
            return out(&describe(spec));
        }
        run(spec.name, &args)
    }
}

fn out(text: &str) -> Done {
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        // The reader, such as head, has seen enough.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result.map_err(anyhow::Error::from)?),
    }
}

/// Prints a reply as JSON or for a person.
fn show(args: &Args, reply: &Value, text: impl FnOnce(&Value) -> String) -> Done {
    if args.has("json") {
        out(&format!("{reply}\n"))
    } else {
        out(&text(reply))
    }
}

fn nothing(_: &Value) -> String {
    String::new()
}

fn new_pane(reply: &Value) -> String {
    format!("{}\n", reply["pane"])
}

/// A running session, and whether this command runs inside it.
struct Session {
    socket: PathBuf,
    inside: bool,
}

impl Session {
    fn find(wanted: Option<&str>) -> Done<Self> {
        let own = env::var_os(SOCKET_VARIABLE).map(PathBuf::from);
        let inside = |socket: &Path| own.as_deref() == Some(socket);
        if wanted.is_none()
            && let Some(socket) = &own
            && control::identity(socket).is_ok()
        {
            return Ok(Self {
                socket: socket.clone(),
                inside: true,
            });
        }
        let found = control::sessions()?;
        if found.is_empty() {
            return Err(Exit::new(
                4,
                "No session is running. To start one, use: multi-term new NAME",
            ));
        }
        let (socket, _) = choose(&found, wanted, &crate::launch::scope())?;
        Ok(Self {
            inside: inside(socket),
            socket: socket.clone(),
        })
    }

    fn call(&self, call: &Call) -> Done<Value> {
        self.wait(call, Some(PATIENCE))
    }

    fn wait(&self, call: &Call, limit: Option<Duration>) -> Done<Value> {
        match control::request(&self.socket, call, limit) {
            Ok(reply) => Ok(reply?),
            Err(e) if e.to_string() == "Timed out" => Err(Exit::new(1, "Timed out")),
            Err(e) => Err(Exit::new(4, format!("The session did not answer: {e:#}"))),
        }
    }

    fn own_pane(&self) -> Option<String> {
        env::var(PANE_VARIABLE).ok().filter(|_| self.inside)
    }

    /// The pane named, the one this command runs in, or the focused one.
    fn pane(&self, args: &Args) -> String {
        named_pane(args)
            .or_else(|| self.own_pane())
            .unwrap_or_else(|| "focused".into())
    }

    fn tab(&self, args: &Args) -> String {
        args.value("tab").map_or_else(
            || {
                self.own_pane()
                    .map_or_else(|| "current".into(), |id| format!("pane:{id}"))
            },
            str::to_owned,
        )
    }
}

fn choose<'a>(
    found: &'a [(PathBuf, Identity)],
    wanted: Option<&str>,
    display: &str,
) -> Done<&'a (PathBuf, Identity)> {
    if let Some(pid) = wanted.and_then(|name| name.strip_prefix("pid:")) {
        let pid: u32 = number(pid)?;
        return found
            .iter()
            .find(|(_, session)| session.pid == pid)
            .ok_or_else(|| Exit::new(3, format!("No session has process ID {pid}")));
    }
    let name = wanted.unwrap_or("main");
    let mut close: Vec<_> = found
        .iter()
        .filter(|(_, session)| session.name == name)
        .collect();
    if close.is_empty() && wanted.is_none() {
        close = found.iter().collect();
    }
    // One user can own a name once on each display.
    for prefer in [
        &|session: &Identity| !session.ephemeral as _,
        &(|session: &Identity| session.display == display) as &dyn Fn(&Identity) -> bool,
    ] {
        if close.len() > 1 && close.iter().any(|(_, session)| prefer(session)) {
            close.retain(|(_, session)| prefer(session));
        }
    }
    let list = || {
        let all = found
            .iter()
            .map(|(_, s)| format!("{} (pid:{})", s.name, s.pid));
        all.collect::<Vec<_>>().join(", ")
    };
    match close[..] {
        [one] => Ok(one),
        [] => Err(Exit::new(
            3,
            format!("No session is named {name:?}. Running: {}", list()),
        )),
        _ => Err(Exit::new(
            3,
            format!("Choose a session with -s. Running: {}", list()),
        )),
    }
}

/// `-p PANE`, or a plain argument for commands that take one.
fn named_pane(args: &Args) -> Option<String> {
    args.value("pane").map(str::to_owned)
}

/// Commands about nothing but a pane also accept it without `-p`.
fn plain_pane(args: &Args) -> Done<Option<String>> {
    match (named_pane(args), args.rest.first()) {
        (Some(_), Some(extra)) => Err(Exit::usage(format!("Unexpected argument {extra:?}"))),
        (named, plain) => Ok(named.or_else(|| plain.cloned())),
    }
}

/// Input and endings need a deliberate choice of pane.
fn required(pane: Option<String>) -> Done<String> {
    pane.ok_or_else(|| Exit::usage("Choose a pane with -p. To list panes, run: multi-term ls"))
}

fn side(args: &Args) -> Done<Option<Side>> {
    let side = args.choice(&["left", "right", "above", "below"])?;
    Ok(side.map(|side| match side {
        "left" => Side::Left,
        "right" => Side::Right,
        "above" => Side::Above,
        _ => Side::Below,
    }))
}

fn required_side(args: &Args) -> Done<Side> {
    side(args)?.ok_or_else(|| Exit::usage("Choose --left, --right, --above or --below"))
}

/// Paths mean what they mean where the command was typed.
fn absolute(path: &str) -> Done<PathBuf> {
    let path = std::path::absolute(path).map_err(anyhow::Error::from)?;
    path.canonicalize()
        .map_err(|e| Exit::usage(format!("Cannot open {}: {e}", path.display())))
}

fn directory(args: &Args) -> Done<Option<PathBuf>> {
    match args.value("directory") {
        Some(dir) => absolute(dir).map(Some),
        None => Ok(env::current_dir().ok()),
    }
}

/// Plain arguments joined by spaces, or standard input.
fn words(args: &Args) -> Done<String> {
    if !args.rest.is_empty() {
        return Ok(args.rest.join(" "));
    }
    if io::stdin().is_terminal() {
        return Err(Exit::usage("Give the text, or pipe it to this command"));
    }
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(anyhow::Error::from)?;
    Ok(text)
}

/// Leaves with a program's own status.
fn finished(args: &Args, reply: &Value) -> Done {
    show(args, reply, nothing)?;
    match reply["status"].as_i64() {
        Some(0) => Ok(()),
        Some(status) => Err(Exit::silent(status.clamp(1, 255) as u8)),
        None => Err(Exit::new(1, "The pane closed before its program exited")),
    }
}

fn open(session: &Session, args: &Args, place: Place) -> Done {
    let mut environment = std::collections::BTreeMap::new();
    for pair in args.all("env") {
        let (name, value) = pair
            .split_once('=')
            .ok_or_else(|| Exit::usage(format!("Write {pair:?} as NAME=VALUE")))?;
        environment.insert(name.to_owned(), value.to_owned());
    }
    let wait = args.has("wait");
    if args.rest.is_empty() && args.has("keep-open") {
        return Err(Exit::usage("Use --keep-open with a program"));
    }
    let call = Call::New(NewPane {
        place,
        directory: directory(args)?,
        command: args.rest.clone(),
        env: environment,
        keep_open: args.has("keep-open"),
        name: args.value("name").map(str::to_owned),
        focus: !args.has("no-focus"),
        wait,
    });
    if wait {
        return finished(args, &session.wait(&call, None)?);
    }
    show(args, &session.call(&call)?, new_pane)
}

fn split(session: &Session, args: &Args, side: Side) -> Done<Place> {
    Ok(Place::Split {
        beside: Some(session.pane(args)),
        side,
        ratio: args.number("ratio")?,
    })
}

fn run(name: &str, args: &Args) -> Done {
    // These need no session.
    match name {
        "sessions" => {
            let found: Vec<_> = control::sessions()?.into_iter().map(|(_, s)| s).collect();
            return show(args, &json!(found), |_| print::sessions(&found));
        }
        "new" => return start(args),
        "actions" | "keys list" => return actions(args),
        "layout ls" => {
            let names = Blueprint::names()?;
            return show(args, &json!(names), print::lines);
        }
        "agent ls" => {
            let agents = Provider::ALL.map(|agent| {
                json!({
                    "name": agent.command(),
                    "installed": agent.executable().is_some(),
                    "teams": agent.managed(),
                })
            });
            return show(args, &json!(agents), |_| {
                let rows = Provider::ALL.map(|agent| {
                    let found = agent.executable().is_some();
                    let state = if found { "" } else { "not installed" };
                    vec![agent.command().into(), state.into()]
                });
                print::table(&rows)
            });
        }
        _ if name.starts_with("config") => return config(name, args),
        _ if name.starts_with("keys") => return keys(name, args),
        _ if name.starts_with("skill") => return skills(name, args),
        _ => {}
    }
    let session = Session::find(args.value("session"))?;
    let first = args.rest.first().map_or("", String::as_str);
    let done = |call: Call| session.call(&call);
    let quiet = |call: Call| show(args, &session.call(&call)?, nothing);
    match name {
        "ls" => show(args, &done(Call::Session)?, print::session),
        "show" => quiet(Call::Show),
        "detach" => quiet(Call::Detach),
        "kill" => {
            quiet(Call::Kill {
                force: args.has("force"),
            })?;
            // Programs get a moment to end. The next command must not find this
            // session on its way out.
            let end = Instant::now() + Duration::from_secs(5);
            while session.socket.exists() && Instant::now() < end {
                thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        }
        "run" => {
            let place = match side(args)? {
                Some(side) => split(&session, args, side)?,
                None if args.has("pane") || args.has("ratio") => {
                    return Err(Exit::usage(
                        "Add --left, --right, --above or --below to run beside a pane",
                    ));
                }
                None => Place::Tab,
            };
            open(&session, args, place)
        }
        "split" => {
            let side = side(args)?.unwrap_or(Side::Right);
            open(&session, args, split(&session, args, side)?)
        }
        "tab new" => open(&session, args, Place::Tab),
        "tab focus" => quiet(Call::FocusTab { tab: first.into() }),
        "tab rename" => quiet(Call::RenameTab {
            tab: session.tab(args),
            name: first.into(),
        }),
        "tab move" => quiet(Call::MoveTab {
            tab: session.tab(args),
            position: number(first)?,
        }),
        "tab close" => quiet(Call::CloseTab {
            tab: first.into(),
            force: args.has("force"),
        }),
        "close" => quiet(Call::Close {
            pane: required(plain_pane(args)?)?,
            force: args.has("force"),
        }),
        "focus" => match side(args)? {
            Some(side) if args.rest.is_empty() => {
                let call = Call::FocusSide {
                    from: Some(session.pane(args)),
                    side,
                    wrap: args.has("wrap"),
                };
                show(args, &done(call)?, new_pane)
            }
            Some(_) => Err(Exit::usage("Use a pane or a direction, not both")),
            None => quiet(Call::Focus {
                pane: required(plain_pane(args)?)?,
            }),
        },
        "send" => quiet(Call::Send {
            pane: required(named_pane(args))?,
            // Only Return, for a line that is already typed.
            text: if args.rest.is_empty() && args.has("enter") && io::stdin().is_terminal() {
                String::new()
            } else {
                words(args)?
            },
            enter: args.has("enter"),
        }),
        "key" => quiet(Call::Keys {
            pane: required(named_pane(args))?,
            keys: args.rest.clone(),
        }),
        "paste" => quiet(Call::Paste {
            pane: required(named_pane(args))?,
            text: words(args)?,
        }),
        "capture" => {
            let call = Call::Capture {
                pane: plain_pane(args)?.unwrap_or_else(|| session.pane(args)),
                history: args.has("history"),
                lines: args.number("lines")?,
                wrapped: args.has("wrapped"),
            };
            show(args, &done(call)?, text)
        }
        "status" => {
            let pane = plain_pane(args)?.unwrap_or_else(|| session.pane(args));
            show(args, &done(Call::Status { pane })?, print::fields)
        }
        "wait" => wait(&session, args),
        "move" => {
            let pane = session.pane(args);
            if args.has("new-tab") {
                if side(args)?.is_some() || !args.rest.is_empty() {
                    return Err(Exit::usage("Use --new-tab alone"));
                }
                return quiet(Call::BreakOut { pane });
            }
            if first.is_empty() {
                return Err(Exit::usage("Name the pane to move it beside"));
            }
            quiet(Call::Move {
                pane,
                side: required_side(args)?,
                beside: first.into(),
            })
        }
        "swap" => quiet(Call::Swap {
            first: session.pane(args),
            second: first.into(),
        }),
        "resize" => {
            let percent: f32 = number(first.trim_end_matches('%'))?;
            quiet(Call::Resize {
                pane: session.pane(args),
                side: required_side(args)?,
                by: percent / 100.,
            })
        }
        "balance" => quiet(Call::Balance {
            tab: session.tab(args),
        }),
        "zoom" => {
            let on = args.choice(&["on", "off"])?.map(|state| state == "on");
            quiet(Call::Zoom {
                pane: plain_pane(args)?.unwrap_or_else(|| session.pane(args)),
                on,
            })
        }
        "scroll" => quiet(Call::Scroll {
            pane: session.pane(args),
            to: match first {
                "top" => ScrollTo::Top,
                "bottom" => ScrollTo::Bottom,
                "page-up" => ScrollTo::PageUp,
                "page-down" => ScrollTo::PageDown,
                lines => ScrollTo::Lines(number(lines)?),
            },
        }),
        "select" => {
            let what = match first {
                "" => None,
                "all" => Some(Select::All),
                "output" => Some(Select::Output),
                "none" => Some(Select::None),
                _ => return Err(Exit::usage("Select all, output or none")),
            };
            let pane = session.pane(args);
            show(args, &done(Call::Select { pane, what })?, text)
        }
        "links" => {
            let call = Call::Links {
                pane: session.pane(args),
                open: args.number("open")?,
            };
            show(args, &done(call)?, print::lines)
        }
        "find" => {
            let reply = done(Call::Find {
                pane: named_pane(args),
                pattern: first.into(),
                regex: args.has("regex"),
                limit: args.number("limit")?.unwrap_or(100),
            })?;
            show(args, &reply, print::matches)?;
            // As with grep, so a script can test for it.
            if reply["total"] == 0 {
                return Err(Exit::silent(1));
            }
            Ok(())
        }
        "do" => {
            let call = Call::Action {
                name: first.into(),
                pane: named_pane(args),
            };
            show(args, &done(call)?, print::fields)
        }
        "layout save" => quiet(Call::SaveLayout {
            name: first.into(),
            replace: args.has("replace"),
        }),
        "layout open" => quiet(Call::OpenLayout { name: first.into() }),
        "agent open" => {
            let call = Call::OpenAgent {
                provider: first.into(),
                parent: named_pane(args).or_else(|| session.own_pane()),
                directory: directory(args)?,
            };
            show(args, &done(call)?, new_pane)
        }
        "agent team" => {
            let call = Call::StartTeam {
                manager: first.into(),
                worker: args.value("worker").map(str::to_owned),
                workers: args.number("workers")?,
                managed: args.has("managed"),
                edits: args.has("allow-edits"),
                directory: directory(args)?,
            };
            show(args, &done(call)?, print::fields)
        }
        "agent send" => quiet(Call::Message {
            pane: required(named_pane(args))?,
            text: words(args)?,
        }),
        "agent stop" => quiet(Call::StopAgent {
            pane: required(plain_pane(args)?)?,
        }),
        _ => {
            let call = Call::Ui {
                window: args.value("window").map(str::to_owned),
                gesture: gesture(name, args)?,
            };
            let all = name == "ui" || args.has("show");
            show(args, &done(call)?, |reply| print::window(reply, all))
        }
    }
}

fn text(reply: &Value) -> String {
    match reply["text"].as_str() {
        None | Some("") => String::new(),
        Some(text) if text.ends_with('\n') => text.into(),
        Some(text) => format!("{text}\n"),
    }
}

fn wait(session: &Session, args: &Args) -> Done {
    let until = match (args.value("text"), args.value("for")) {
        (Some(_), Some(_)) => return Err(Exit::usage("Use --for or --text, not both")),
        (Some(pattern), None) => Until::Text(pattern.into()),
        (None, None | Some("exit")) => Until::Exit,
        (None, Some("idle")) => Until::Idle,
        (None, Some(_)) => return Err(Exit::usage("Wait for exit or idle, or use --text")),
    };
    let limit = args
        .number::<f64>("timeout")?
        .map(|seconds| {
            Duration::try_from_secs_f64(seconds)
                .ok()
                .filter(|limit| !limit.is_zero())
                .ok_or_else(|| Exit::usage("Use a timeout above 0 seconds"))
        })
        .transpose()?;
    let ending = until == Until::Exit;
    let pane = required(plain_pane(args)?)?;
    let reply = session.wait(&Call::Wait { pane, until }, limit)?;
    if ending {
        return finished(args, &reply);
    }
    show(args, &reply, text)
}

fn gesture(name: &str, args: &Args) -> Done<Gesture> {
    let target = args.rest.first().cloned().unwrap_or_default();
    let modifiers: Vec<_> = args.all("modifier").map(str::to_owned).collect();
    Ok(match name {
        "ui" => Gesture::Snapshot,
        "ui click" => Gesture::Click {
            target,
            button: match args.value("button") {
                None | Some("left") => Button::Left,
                Some("middle") => Button::Middle,
                Some("right") => Button::Right,
                Some(_) => return Err(Exit::usage("Use the left, middle or right button")),
            },
            count: args.number("count")?.unwrap_or(1),
            modifiers,
        },
        "ui hover" => Gesture::Hover { target, modifiers },
        "ui drag" => Gesture::Drag {
            from: target,
            to: args.rest[1].clone(),
            modifiers,
        },
        "ui scroll" => Gesture::Scroll {
            target,
            lines: number(&args.rest[1])?,
            modifiers,
        },
        "ui drop" => Gesture::Drop {
            target,
            files: args.rest[1..]
                .iter()
                .map(|file| absolute(file))
                .collect::<Done<_>>()?,
        },
        "ui key" => Gesture::Keys(args.rest.clone()),
        _ => Gesture::Type(target),
    })
}

/// Starts a session that outlives this command.
fn start(args: &Args) -> Done {
    let name = &args.rest[0];
    crate::launch::validate_name(name).map_err(|e| Exit::usage(e.to_string()))?;
    let display = crate::launch::scope();
    let running = || -> Done<Option<Identity>> {
        Ok(control::sessions()?
            .into_iter()
            .map(|(_, session)| session)
            .find(|s| s.name == *name && !s.ephemeral && s.display == display))
    };
    if running()?.is_some() {
        return Err(Exit::new(
            1,
            format!(
                "Session {name:?} is already running. To open it, use: multi-term show -s {name}"
            ),
        ));
    }
    let log = tempfile::tempfile().map_err(anyhow::Error::from)?;
    let mut command = Command::new(env::current_exe().map_err(anyhow::Error::from)?);
    command.arg("--session").arg(name);
    match (args.value("layout"), args.value("directory")) {
        (Some(_), Some(_)) => {
            return Err(Exit::usage("A layout has its own folders. Leave out -d"));
        }
        (Some(layout), None) => {
            command.arg("--layout").arg(layout);
        }
        (None, Some(dir)) => {
            command.arg("--directory").arg(absolute(dir)?);
        }
        (None, None) => {}
    }
    if args.has("overview") {
        command.arg("--overview");
    }
    let mut child = command
        .env_remove(SOCKET_VARIABLE)
        .env_remove(PROGRAM_VARIABLE)
        .env_remove(PANE_VARIABLE)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log.try_clone().map_err(anyhow::Error::from)?)
        // Ctrl+C here must not end it.
        .process_group(0)
        .spawn()
        .map_err(anyhow::Error::from)?;
    let end = Instant::now() + START;
    while Instant::now() < end {
        if let Some(session) = running()? {
            return show(args, &json!(session), |_| String::new());
        }
        if child.try_wait().map_err(anyhow::Error::from)?.is_some() {
            use std::io::Seek;
            let mut log = log;
            let mut problem = String::new();
            let _ = log.rewind();
            let _ = log.read_to_string(&mut problem);
            let problem = problem.trim().trim_start_matches("Error: ");
            return Err(Exit::new(
                1,
                format!("The session did not start. {problem}"),
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(Exit::new(1, "The session has not started yet"))
}

fn actions(args: &Args) -> Done {
    let bindings = Bindings::load(&Workspace::keys_path())?;
    let rows: Vec<_> = shortcut_commands()
        .into_iter()
        .filter_map(|command| {
            let name = action_name(command.action)?;
            let keys: Vec<_> = rebind::target(command.action)
                .map(|target| bindings.own(target))
                .unwrap_or_default()
                .iter()
                .map(ToString::to_string)
                .collect();
            Some((name, command.title, keys))
        })
        .collect();
    let reply: Vec<_> = rows
        .iter()
        .map(|(name, title, keys)| json!({ "name": name, "title": title, "keys": keys }))
        .collect();
    show(args, &json!(reply), |_| {
        let rows: Vec<_> = rows
            .iter()
            .map(|(name, title, keys)| vec![name.clone(), title.clone(), keys.join(" ")])
            .collect();
        print::table(&rows)
    })
}

/// Running sessions watch these files and apply changes at once.
fn config(name: &str, args: &Args) -> Done {
    if name == "config path" {
        let path = Settings::path();
        return show(args, &json!(path), |_| format!("{}\n", path.display()));
    }
    if name == "config themes" {
        let mut themes: Vec<_> = crate::theme::PRESETS
            .iter()
            .map(|preset| preset.id.to_owned())
            .collect();
        let files = std::fs::read_dir(crate::settings::config_dir());
        let mut own: Vec<_> = files
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|file| file.file_name().into_string().ok())
            .filter(|file| {
                file.ends_with(".toml") && !["config.toml", "keys.toml"].contains(&file.as_str())
            })
            .collect();
        own.sort();
        themes.extend(own);
        return show(args, &json!(themes), print::lines);
    }
    let settings = Settings::load()?;
    // Through text, because a direct conversion turns 1.4 into 1.399999976.
    let table = |settings: &Settings| -> Done<toml::Table> {
        let source = toml::to_string(settings).map_err(anyhow::Error::from)?;
        Ok(source.parse().map_err(anyhow::Error::from)?)
    };
    let defaults = table(&Settings::default())?;
    let table = table(&settings)?;
    if name == "config list" {
        return show(args, &json!(table), print::fields_as_written);
    }
    let key = args.rest[0].replace('-', "_");
    let current = table.get(&key).ok_or_else(|| {
        let known: Vec<_> = table.keys().map(String::as_str).collect();
        Exit::usage(format!(
            "Unknown preference {:?}. Choose {}",
            args.rest[0],
            known.join(", ")
        ))
    })?;
    if name == "config get" {
        return show(args, &json!(current), |value| {
            value
                .as_str()
                .map_or_else(|| format!("{value}\n"), |text| format!("{text}\n"))
        });
    }
    let value = if name == "config reset" {
        defaults[&key].clone()
    } else {
        preference(current, &args.rest[1])?
    };
    let mut table = table.clone();
    table.insert(key, value);
    let source = toml::to_string(&table).map_err(anyhow::Error::from)?;
    let after = Settings::parse(&source).map_err(|e| Exit::usage(e.to_string()))?;
    after.palette()?;
    after.save(&settings)?;
    show(args, &Value::Null, nothing)
}

/// Reads a value as the kind of the current one.
fn preference(current: &toml::Value, text: &str) -> Done<toml::Value> {
    Ok(match current {
        toml::Value::Boolean(_) => match text {
            "true" | "on" | "yes" => true.into(),
            "false" | "off" | "no" => false.into(),
            _ => return Err(Exit::usage("Use true or false")),
        },
        toml::Value::Integer(_) => number::<i64>(text)?.into(),
        toml::Value::Float(_) => number::<f64>(text)?.into(),
        _ => text.into(),
    })
}

fn keys(name: &str, args: &Args) -> Done {
    let target = action(&args.rest[0])
        .and_then(rebind::target)
        .ok_or_else(|| {
            Exit::usage(format!(
                "Unknown action {:?}. Run: multi-term actions",
                args.rest[0]
            ))
        })?;
    let path = Workspace::keys_path();
    let edit = |change: &dyn Fn(&str) -> anyhow::Result<String>| {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        crate::settings::atomic_update(&path, change)
    };
    match name {
        "keys set" => {
            let key = shortcut(&args.rest[1])?;
            let owner = Bindings::load(&path)?.owner(&key);
            let taken = match owner {
                Owner::Free => None,
                Owner::User(binding) | Owner::Standard(binding) if binding == target => None,
                Owner::User(binding) | Owner::Standard(binding) => Some(match binding {
                    Binding::Action(other) => action_name(other).unwrap_or_default(),
                    Binding::Tab(n) => format!("tab-{n}"),
                    Binding::Pass | Binding::Default => "the terminal".into(),
                }),
                Owner::Fixed(what) => Some(what.into()),
            };
            if let Some(taken) = taken.filter(|_| !args.has("force")) {
                return Err(Exit::new(
                    1,
                    format!("{key} belongs to {taken}. Add --force to take it"),
                ));
            }
            edit(&|source| rebind::assign(source, target, &key, owner))?;
        }
        "keys clear" => edit(&|source| rebind::clear(source, target))?,
        _ => edit(&|source| rebind::reset(source, target))?,
    }
    show(args, &Value::Null, nothing)
}

/// Both the form in keys.toml, `ctrl-shift-t`, and `ctrl+shift+t`.
fn shortcut(text: &str) -> Done<Shortcut> {
    Shortcut::parse(text)
        .or_else(|e| match control::keys::parse(text) {
            Ok(key) => Shortcut::capture(&key),
            Err(_) => Err(e),
        })
        .map_err(|e| Exit::usage(e.to_string()))
}

fn skills(name: &str, args: &Args) -> Done {
    if name == "skill show" {
        return show(args, &json!(skill::TEXT), |_| skill::TEXT.to_owned());
    }
    let places = skill::places(&args.rest)?;
    if places.is_empty() {
        return Err(Exit::new(
            1,
            "Found no agent. Name one: codex, claude or antigravity",
        ));
    }
    let force = args.has("force");
    match name {
        "skill setup" => places.iter().try_for_each(|place| place.install(force))?,
        "skill remove" => skill::remove(&places, force)?,
        _ => {}
    }
    let mut rows = vec![];
    for place in &places {
        rows.push((place.agent, place.state()?.name(), place.file()));
    }
    let reply: Vec<_> = rows
        .iter()
        .map(|(agent, state, file)| json!({ "agent": agent, "state": state, "file": file }))
        .collect();
    show(args, &json!(reply), |_| {
        let rows: Vec<_> = rows
            .iter()
            .map(|(agent, state, file)| {
                vec![(*agent).into(), (*state).into(), file.display().to_string()]
            })
            .collect();
        print::table(&rows)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions(list: &[(&str, u32, bool, &str)]) -> Vec<(PathBuf, Identity)> {
        list.iter()
            .map(|&(name, pid, ephemeral, display)| {
                let identity = Identity {
                    name: name.into(),
                    pid,
                    ephemeral,
                    display: display.into(),
                    version: String::new(),
                };
                (format!("{pid}.sock").into(), identity)
            })
            .collect()
    }

    #[test]
    fn a_session_is_found_by_name_display_or_process() {
        let found = sessions(&[
            ("main", 1, false, "a"),
            ("main", 2, false, "b"),
            ("main", 3, true, "b"),
            ("work", 4, false, "a"),
        ]);
        let pick = |name| choose(&found, name, "b").map(|(_, s)| s.pid);
        assert_eq!(pick(None).unwrap(), 2);
        assert_eq!(pick(Some("work")).unwrap(), 4);
        assert_eq!(pick(Some("pid:3")).unwrap(), 3);
        assert_eq!(pick(Some("nope")).unwrap_err().code, 3);
        // Two displays, neither of them this one.
        assert_eq!(choose(&found, None, "c").unwrap_err().code, 3);
        // A single session needs no name.
        let one = sessions(&[("work", 4, false, "a")]);
        assert_eq!(choose(&one, None, "").unwrap().1.pid, 4);
        assert_eq!(choose(&one, Some("main"), "").unwrap_err().code, 3);
    }

    #[test]
    fn commands_have_unique_names_and_complete_help() {
        for (i, spec) in COMMANDS.iter().enumerate() {
            assert!(!spec.about.is_empty() && !spec.about.ends_with('.'));
            assert!(
                COMMANDS[i + 1..]
                    .iter()
                    .all(|other| other.name != spec.name)
            );
            for (long, ..) in spec.options {
                assert!(
                    spec.usage.contains(&format!("--{long}"))
                        || spec.options.iter().any(|(name, short, _)| name == long
                            && short.is_some_and(|c| spec.usage.contains(&format!("-{c}"))))
                        || *long == "pane",
                    "{} does not mention --{long}",
                    spec.name
                );
            }
        }
        assert_eq!(find(&["ui".into()]).unwrap().name, "ui");
        assert_eq!(
            find(&["ui".into(), "click".into()]).unwrap().name,
            "ui click"
        );
        assert!(find(&["tab".into(), "nope".into()]).is_none());
    }

    fn words(line: &str) -> Vec<OsString> {
        line.split(' ').map(Into::into).collect()
    }

    #[test]
    fn options_before_a_command_move_behind_its_name() {
        let hoisted = |line| request(words(line)).map(|request| request.0);
        assert_eq!(hoisted("--json ls"), Some(words("ls --json")));
        assert_eq!(
            hoisted("--json -s main tab new sh"),
            Some(words("tab new --json -s main sh"))
        );
        assert_eq!(hoisted("-s main help ls"), Some(words("help ls")));
        assert_eq!(hoisted("-s main"), None);
        assert_eq!(hoisted("--json"), None);
    }

    #[test]
    fn a_word_can_stand_for_its_group_of_commands() {
        let tabs = group(OsStr::new("tab")).unwrap();
        assert!(tabs.contains("multi-term tab rename") && !tabs.contains("multi-term ls"));
        assert!(group(OsStr::new("nope")).is_none());
        // Help for a command that takes a program finds the command alone.
        assert_eq!(find(&words("run echo hi")).unwrap().name, "run");
        assert_eq!(find(&words("tab new sh")).unwrap().name, "tab new");
    }

    #[test]
    fn every_action_can_be_named() {
        for command in shortcut_commands() {
            let name = action_name(command.action).unwrap_or_else(|| panic!("{}", command.title));
            assert_eq!(action(&name), Some(command.action));
        }
    }

    #[test]
    fn preferences_keep_their_kind() {
        let table = toml::Table::try_from(Settings::default()).unwrap();
        let set = |key: &str, text| preference(&table[key], text);
        assert_eq!(set("font_size", "18").unwrap(), 18.into());
        assert_eq!(set("line_height", "1").unwrap(), 1.0.into());
        assert_eq!(set("activity", "off").unwrap(), false.into());
        assert_eq!(set("font", "12").unwrap(), "12".into());
        assert!(set("font_size", "big").is_err() && set("activity", "2").is_err());
    }

    #[test]
    fn shortcuts_can_be_written_with_plus_signs() {
        let key = shortcut("ctrl+shift+t").unwrap();
        assert_eq!(key, shortcut("ctrl-shift-t").unwrap());
        assert!(shortcut("hyper+nope").is_err());
        // Rejected like the other spelling, not bound without the shift.
        assert!(shortcut("ctrl+shift+1").is_err() && shortcut("ctrl-shift-1").is_err());
        assert_eq!(shortcut("ctrl+?").unwrap(), shortcut("ctrl-?").unwrap());
    }
}
