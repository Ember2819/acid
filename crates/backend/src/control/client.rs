//! `acid VERB ...` for scripts and agents. Results go to standard output,
//! explanations to standard error, and the exit status says what went wrong.
use super::{Answer, Call, Code, MemberInfo, Reply, Request, Split, TerminalInfo, skill, stats};
use crate::{agents::MESSAGE_LIMIT, launch, terminal::short_path};
use anyhow::{Context as _, Result, bail, ensure};
use serde_json::json;
use std::{
    env,
    ffi::OsString,
    io::{self, IsTerminal, Read, Write},
    path::PathBuf,
    process::ExitCode,
};

pub const HELP: &str = "Terminals and agents in a session

  acid ls                          List the terminals, their programs and states
  acid read TERMINAL [-n LINES]    Print the screen, or the last LINES with history
  acid run [--name NAME] [--split right|down] [-d DIR] -- COMMAND...
                                   Run a command in a new tab, print its number
  acid wait TERMINAL [--text TEXT] [--timeout 10m]
                                   Wait until it exits, an agent pauses or TEXT appears
  acid type TERMINAL TEXT [--enter]
  acid key TERMINAL KEY...         Press keys such as enter, ctrl+c or up
  acid close TERMINAL              Close a terminal that you opened
  acid agent CLI [--name NAME] [-d DIR] [TASK]
                                   Open another agent and give it a task

  acid team                        List the agents you can talk to
  acid team dispatch JSON          Queue tasks together, or read JSON from -
  acid team send NAME TEXT [--title TASK] [--interrupt]
                                   Leave a message. NAME can be all
  acid team ask NAME TEXT [--timeout 10m]
                                   Send a message and wait for the reply
  acid team inbox [--wait] [--timeout 10m]
                                   Print unread messages
  acid team post TEXT              Share an update without prompting anyone
  acid team feed                   Read team updates and file claims
  acid team claim PATH             Reserve a project-relative file or folder
  acid team release PATH           Release your claim
  acid team run ID TEXT            Start a separate batch job on a managed team
  acid team result ID              Read the latest batch report
  acid team stop ID                Stop the current batch job

  acid stats [--period today|week|month|all] [--by agent|model|project]
                                   Tokens used by all agents on this computer

  acid skill install|status|show|remove
                                   Teach the agents on this computer these commands

Sessions of acid --host and acid-server have the same commands.
Name a TERMINAL by its number from ls or by its name. A TEXT of - reads standard
input. Add --json for structured output and -s NAME to reach another session.

Exit status: 0 success, 1 failure, 2 usage, 3 no such terminal, 4 not reachable,
124 timeout. After run, wait returns the exit status of the command.";

const VERBS: [&str; 11] = [
    "ls", "read", "run", "wait", "type", "key", "close", "agent", "team", "skill", "stats",
];
const USAGE: u8 = 2;
const UNREACHABLE: u8 = 4;
const DEFAULT_WAIT: u64 = 600;
const MAX_WAIT: u64 = 24 * 60 * 60;

struct Options {
    session: Option<String>,
    json: bool,
}

/// Runs the command line if it starts with a verb. Everything else opens a window.
pub fn run() -> Option<ExitCode> {
    let mut args = env::args_os().skip(1);
    let first = args.next()?.into_string().ok()?;
    let result = match first.as_str() {
        "mcp" => super::mcp::run().map(|()| ExitCode::SUCCESS),
        "join" => super::join::run(args.next(), args),
        "report" => Ok(report(args)),
        verb if VERBS.contains(&verb) => {
            let parsed = args
                .map(|arg| {
                    OsString::into_string(arg)
                        .map_err(|arg| anyhow::anyhow!("{} is not valid UTF-8", arg.display()))
                })
                .collect::<Result<Vec<_>>>();
            match parsed.and_then(|args| parse(verb, args)) {
                Ok(Parsed::Help) => print(HELP).map(|()| ExitCode::SUCCESS),
                Ok(Parsed::Skill(command)) => skill::command(command),
                Ok(Parsed::Stats(options)) => stats::text(&options).and_then(|text| {
                    print(&text)?;
                    Ok(ExitCode::SUCCESS)
                }),
                Ok(Parsed::Call(options, request)) => send(options, request),
                Err(error) => {
                    complain(&format!(
                        "{error:#}\nRun acid {verb} --help for the options."
                    ));
                    return Some(USAGE.into());
                }
            }
        }
        _ => return None,
    };
    Some(result.unwrap_or_else(|error| {
        complain(&format!("{error:#}"));
        ExitCode::FAILURE
    }))
}

/// Called by `share/agents` inside an agent. A failure must not disturb it.
fn report(mut args: impl Iterator<Item = OsString>) -> ExitCode {
    let mut word = || args.next()?.into_string().ok();
    let request = Request::Report {
        state: word().unwrap_or_default(),
        need: word(),
    };
    let pane = super::own_pane();
    match env::var(super::SOCKET) {
        Ok(address) if super::call(&address, &Call { pane, request }, |_| ()).is_ok() => {
            ExitCode::SUCCESS
        }
        _ => UNREACHABLE.into(),
    }
}

fn complain(text: &str) {
    let _ = writeln!(io::stderr(), "{text}");
}

fn print(text: &str) -> Result<()> {
    let mut out = io::stdout().lock();
    let newline = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    match write!(out, "{text}{newline}") {
        // The reader, such as head, has seen enough.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}

#[derive(Debug, PartialEq)]
pub enum SkillCommand {
    Install,
    Status,
    Show,
    Remove,
}

enum Parsed {
    Help,
    Skill(SkillCommand),
    Stats(stats::Options),
    Call(Options, Request),
}

fn parse(verb: &str, args: Vec<String>) -> Result<Parsed> {
    let mut options = Options {
        session: None,
        json: false,
    };
    let mut words: Vec<String> = vec![];
    let mut command = None;
    let mut name = None;
    let mut split = None;
    let mut directory = None;
    let mut lines = None;
    let mut text = None;
    let mut timeout = None;
    let mut title = None;
    let mut usage = stats::Options::default();
    let (mut enter, mut interrupt, mut wait) = (false, false, false);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let (flag, mut inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") && flag.len() > 2 => {
                (flag.to_owned(), Some(value.to_owned()))
            }
            _ => (arg.clone(), None),
        };
        // A message may start with a dash, so options belong before it.
        let literal = match verb {
            "type" => words.len() == 1,
            "key" => !words.is_empty(),
            "team" => {
                (words.len() == 2 && matches!(words[0].as_str(), "send" | "ask" | "run"))
                    || (words.len() == 1 && matches!(words[0].as_str(), "post" | "dispatch"))
            }
            _ => false,
        } && !matches!(
            flag.as_str(),
            "--" | "--help" | "--json" | "--timeout" | "--interrupt" | "--title" | "--enter" | "-s"
        );
        if literal || arg == "-" || !arg.starts_with('-') {
            words.push(arg);
            continue;
        }
        let mut value = |what: &str| {
            inline
                .take()
                .or_else(|| args.next())
                .with_context(|| format!("Expected {what} after {flag}"))
        };
        match (flag.as_str(), verb) {
            ("-h" | "--help", _) => return Ok(Parsed::Help),
            ("--", "run") => {
                command = Some(args.by_ref().collect::<Vec<_>>());
            }
            ("--", _) => words.extend(args.by_ref()),
            ("--json", _) => options.json = true,
            ("-s" | "--session", _) => {
                let session = value("a session name")?;
                launch::validate_name(&session)?;
                options.session = Some(session);
            }
            ("--name", "run" | "agent") => name = Some(value("a name")?),
            ("--split", "run") => {
                split = Some(match value("right or down")?.as_str() {
                    "right" => Split::Right,
                    "down" => Split::Down,
                    other => bail!("Choose right or down instead of {other}"),
                });
            }
            ("-d" | "--directory", "run" | "agent") => {
                let path = PathBuf::from(value("a directory")?);
                directory = Some(
                    path.canonicalize()
                        .with_context(|| format!("Cannot enter {}", path.display()))?,
                );
            }
            ("-n" | "--lines", "read") => {
                lines = Some(
                    value("a number of lines")?
                        .parse()
                        .ok()
                        .filter(|n| (1..=10_000).contains(n))
                        .context("Choose between 1 and 10000 lines")?,
                );
            }
            ("--text", "wait") => text = Some(value("the text to wait for")?),
            ("--timeout", "wait" | "team") => timeout = Some(seconds(&value("a duration")?)?),
            ("--title", "team") => title = Some(value("the name of the task")?),
            ("--period", "stats") => usage.period = stats::period(&value("a period")?)?,
            ("--by", "stats") => usage.group = stats::group(&value("agent, model or project")?)?,
            ("--enter", "type") => enter = true,
            ("--interrupt", "team") => interrupt = true,
            ("--wait", "team") => wait = true,
            _ => bail!("Unknown option {flag}"),
        }
        ensure!(inline.is_none(), "{flag} does not take a value");
    }
    let mut words = words.into_iter();
    let mut word = |what: &str| words.next().with_context(|| format!("Expected {what}"));
    let here = || env::current_dir().context("Cannot open the working directory");
    let limit = timeout.unwrap_or(DEFAULT_WAIT);
    let request = match verb {
        "ls" => Request::List,
        "read" => Request::Read {
            target: word("a terminal")?,
            lines,
        },
        "run" => Request::Run {
            command: command
                .filter(|c| !c.is_empty())
                .context("Expected a command after --")?,
            name,
            split,
            directory: directory.map_or_else(here, Ok)?,
            path: env::var("PATH").ok(),
        },
        "wait" => Request::Wait {
            target: word("a terminal")?,
            text,
            seconds: limit,
        },
        "type" => Request::Type {
            target: word("a terminal")?,
            text: content(word("the text to type")?)?,
            enter,
        },
        "key" => Request::Key {
            target: word("a terminal")?,
            keys: {
                let mut keys = vec![word("a key")?];
                keys.extend(words.by_ref());
                keys
            },
        },
        "close" => Request::Close {
            target: word("a terminal")?,
        },
        "agent" => Request::Open {
            agent: word("an agent CLI name")?.parse()?,
            name,
            task: words.next().map(content).transpose()?,
            directory: directory.map_or_else(here, Ok)?,
        },
        "team" => match words.next().as_deref() {
            None => Request::Team,
            Some("feed") => Request::Feed,
            Some("post") => Request::Post {
                text: content(words.next().context("Expected an update")?)?,
            },
            Some(action @ ("claim" | "release")) => Request::Claim {
                path: words.next().context("Expected a project-relative path")?,
                release: action == "release",
            },
            Some(action @ ("run" | "result" | "stop")) => {
                let id = words
                    .next()
                    .context("Expected a pane number from acid ls")?
                    .parse()?;
                match action {
                    "run" => Request::Batch {
                        id,
                        text: content(words.next().context("Expected a brief")?)?,
                    },
                    "result" => Request::Result { id },
                    _ => Request::Stop { id },
                }
            }
            Some("dispatch") => Request::Dispatch {
                assignments: serde_json::from_str(&content(
                    words.next().context("Expected a JSON array or -")?,
                )?)
                .context(r#"Use a list such as [{"to":"Worker 1","text":"Check the parser"}]"#)?,
            },
            Some("send") => Request::Send {
                to: words.next().context("Expected the name of an agent")?,
                text: content(words.next().context("Expected a message")?)?,
                title,
                interrupt,
            },
            Some("ask") => Request::Ask {
                to: words.next().context("Expected the name of an agent")?,
                text: content(words.next().context("Expected a message")?)?,
                seconds: limit,
            },
            Some("inbox") => Request::Inbox {
                seconds: (wait || timeout.is_some()).then_some(limit),
            },
            Some(other) => bail!("Unknown team command {other}"),
        },
        "stats" => {
            if let Some(extra) = words.next() {
                bail!("Unexpected {extra:?}");
            }
            usage.json = options.json;
            return Ok(Parsed::Stats(usage));
        }
        _ => {
            return Ok(Parsed::Skill(
                match word("install, status, show or remove")?.as_str() {
                    "install" => SkillCommand::Install,
                    "status" => SkillCommand::Status,
                    "show" => SkillCommand::Show,
                    "remove" => SkillCommand::Remove,
                    other => bail!("Unknown skill command {other}"),
                },
            ));
        }
    };
    if let Some(extra) = words.next() {
        bail!("Unexpected {extra:?}. Put quotes around text with spaces");
    }
    Ok(Parsed::Call(options, request))
}

fn content(text: String) -> Result<String> {
    if text != "-" {
        return Ok(text);
    }
    ensure!(
        !io::stdin().is_terminal(),
        "Expected text on standard input"
    );
    let mut text = String::new();
    io::stdin()
        .take(MESSAGE_LIMIT as u64 + 1)
        .read_to_string(&mut text)
        .context("Cannot read standard input")?;
    Ok(text)
}

/// `90`, `90s`, `10m` or `1h`.
fn seconds(text: &str) -> Result<u64> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => 0,
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .filter(|n| (1..=MAX_WAIT).contains(n))
        .with_context(|| format!("Use a duration such as 90s, 10m or 1h instead of {text:?}"))
}

/// The session named on the command line, or the one this terminal belongs to.
fn target(options: &Options) -> Result<(String, Option<super::Id>)> {
    let own = env::var(super::SOCKET).ok().filter(|s| !s.is_empty());
    if let Some(name) = &options.session {
        let mut address = super::address_of(Some(name));
        let server = crate::remote::serve::control_address(name);
        // Whoever is in a session means that one, if both kinds have the name.
        let running = |address: &str| launch::connect(address.as_bytes()).is_ok();
        if own.as_ref() == Some(&server) || !running(&address) && running(&server) {
            address = server;
        }
        let pane = super::own_pane().filter(|_| own.as_ref() == Some(&address));
        return Ok((address, pane));
    }
    match own {
        Some(address) => Ok((address, super::own_pane())),
        None => {
            bail!("This is not an Acid terminal. Use -s NAME to reach a session from outside")
        }
    }
}

fn send(options: Options, request: Request) -> Result<ExitCode> {
    let result = target(&options)
        .and_then(|(address, pane)| super::call(&address, &Call { pane, request }, |_| ()));
    match result {
        Ok(answer) => show(answer, options.json),
        Err(error) => {
            complain(&format!("{error:#}"));
            Ok(UNREACHABLE.into())
        }
    }
}

fn show(answer: Answer, json: bool) -> Result<ExitCode> {
    let reply = match answer {
        Ok(reply) => reply,
        Err(fault) => {
            complain(&fault.message);
            return Ok(match fault.code {
                Code::Failed | Code::Refused => 1,
                Code::Target => 3,
                Code::Timeout => 124,
            }
            .into());
        }
    };
    let exit = match reply {
        Reply::Finished {
            exit_code: Some(code),
            ..
        } => (code as u8).into(),
        _ => ExitCode::SUCCESS,
    };
    if json {
        let value = match reply {
            Reply::Done => json!({"ok": true}),
            Reply::Terminals { terminals } => json!(terminals),
            Reply::Team { members } => json!(members),
            Reply::Sent { deliveries } => json!(deliveries),
            Reply::Messages { messages } => json!(messages),
            Reply::Text { text } => json!({"text": text}),
            Reply::Opened { id, name } => json!({"id": id, "name": name}),
            Reply::Finished { exit_code, state } => json!({"exit_code": exit_code, "state": state}),
        };
        print(&value.to_string())?;
        return Ok(exit);
    }
    let text = plain(reply);
    print(&text)?;
    Ok(exit)
}

/// The answer in words, for a person or for a model.
pub fn plain(reply: Reply) -> String {
    match reply {
        Reply::Done => String::new(),
        Reply::Terminals { terminals } => {
            table(&terminals.iter().map(terminal).collect::<Vec<_>>())
        }
        Reply::Team { members } if members.iter().all(|m| m.you) => {
            "No other agents are open in this session.".into()
        }
        Reply::Team { members } => table(&members.iter().map(member).collect::<Vec<_>>()),
        Reply::Sent { deliveries } => deliveries
            .iter()
            .map(|d| format!("{}: {}\n", d.to, d.status))
            .collect(),
        Reply::Messages { messages } if messages.is_empty() => "No new messages.".into(),
        Reply::Messages { messages } => messages
            .iter()
            .map(|m| format!("Message from {}:\n{}", m.from, m.text.trim_end()))
            .collect::<Vec<_>>()
            .join("\n\n"),
        Reply::Text { text } => text,
        Reply::Opened { id, .. } => id.to_string(),
        Reply::Finished { state, .. } => state,
    }
}

fn terminal(t: &TerminalInfo) -> Vec<String> {
    let mut state = t.state.clone();
    if t.you {
        state.push_str(" (this terminal)");
    }
    vec![
        t.id.to_string(),
        t.name.clone(),
        t.agent.map_or(t.program.clone(), |a| a.label().into()),
        short_path(&t.directory),
        state,
    ]
}

fn member(m: &MemberInfo) -> Vec<String> {
    let mut state = m.state.clone();
    if m.unread > 0 {
        state.push_str(&format!(", {} unread", m.unread));
    }
    if let Some(task) = &m.task {
        state.push_str(&format!(", {task}"));
    }
    if m.you {
        state.push_str(" (you)");
    }
    vec![
        m.name.clone(),
        m.role.clone(),
        m.agent.label().into(),
        state,
    ]
}

pub fn table(rows: &[Vec<String>]) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    let width = |s: &str| s.graphemes(true).count();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<_> = (0..columns)
        .map(|c| {
            rows.iter()
                .filter_map(|row| row.get(c))
                .map(|cell| width(cell))
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut text = String::new();
    for row in rows {
        let mut line = String::new();
        for (cell, size) in row.iter().zip(&widths) {
            line.push_str(cell);
            line.extend(std::iter::repeat_n(' ', size - width(cell) + 2));
        }
        text.push_str(line.trim_end());
        text.push('\n');
    }
    text
}

/// Checks the examples in the skill.
#[cfg(test)]
pub fn understands(line: &str) -> bool {
    let mut words = vec![String::new()];
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            ' ' if !quoted => words.push(String::new()),
            c => words.last_mut().unwrap().push(c),
        }
    }
    words.retain(|w| !w.is_empty());
    matches!(parse(&words[1], words[2..].to_vec()), Ok(Parsed::Call(..)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(line: &[&str]) -> Request {
        match parsed(line).unwrap() {
            Parsed::Call(_, request) => request,
            _ => panic!("{line:?}"),
        }
    }

    fn parsed(line: &[&str]) -> Result<Parsed> {
        parse(line[0], line[1..].iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn messages_are_taken_literally() {
        let send = |to: &str, text: &str, interrupt| Request::Send {
            to: to.into(),
            text: text.into(),
            title: None,
            interrupt,
        };
        assert_eq!(
            request(&["team", "send", "Worker 1", "hi"]),
            send("Worker 1", "hi", false)
        );
        assert_eq!(
            request(&["team", "send", "2", "- a list"]),
            send("2", "- a list", false)
        );
        assert_eq!(
            request(&["team", "send", "--interrupt", "2", "x"]),
            send("2", "x", true)
        );
        assert_eq!(
            request(&["team", "send", "2", "x", "--interrupt"]),
            send("2", "x", true)
        );
        assert_eq!(
            request(&["team", "send", "2", "--", "--json"]),
            send("2", "--json", false)
        );
        assert_eq!(
            request(&["team", "ask", "2", "a=b", "--timeout=5m"]),
            Request::Ask {
                to: "2".into(),
                text: "a=b".into(),
                seconds: 300
            }
        );
        let titled = request(&["team", "send", "2", "x", "--title", "Fix it"]);
        assert!(matches!(titled, Request::Send { title: Some(t), .. } if t == "Fix it"));
        assert!(parsed(&["team", "send", "2", "two", "words"]).is_err());
        assert!(parsed(&["team", "send", "2"]).is_err());
        assert!(parsed(&["team", "dance"]).is_err());
    }

    #[test]
    fn a_command_keeps_its_own_options() {
        let Request::Run {
            command,
            name,
            split,
            ..
        } = request(&[
            "run",
            "--name",
            "dev",
            "--split=down",
            "--",
            "npm",
            "run",
            "dev",
            "--",
            "--json",
        ])
        else {
            panic!()
        };
        assert_eq!(command, ["npm", "run", "dev", "--", "--json"]);
        assert_eq!((name.as_deref(), split), (Some("dev"), Some(Split::Down)));
        for bad in [
            &["run"][..],
            &["run", "ls"],
            &["run", "--"],
            &["run", "--split", "up", "--", "x"],
        ] {
            assert!(parsed(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn waiting_has_a_limit_and_an_inbox_only_waits_when_asked() {
        assert_eq!(
            request(&["team", "inbox"]),
            Request::Inbox { seconds: None }
        );
        assert_eq!(
            request(&["team", "inbox", "--wait"]),
            Request::Inbox { seconds: Some(600) }
        );
        for (text, value) in [("90", 90), ("90s", 90), ("10m", 600), ("1h", 3600)] {
            assert_eq!(seconds(text).unwrap(), value);
        }
        for text in [
            "",
            "0",
            "m",
            "5d",
            "-1",
            "25h",
            "1.5m",
            "99999999999999999999h",
        ] {
            assert!(seconds(text).is_err(), "{text}");
        }
    }

    #[test]
    fn options_only_apply_to_their_own_command() {
        assert!(parsed(&["ls", "--enter"]).is_err());
        assert!(parsed(&["ls", "--json=yes"]).is_err());
        assert!(parsed(&["ls", "-s", ""]).is_err());
        assert!(matches!(parsed(&["read", "--help"]), Ok(Parsed::Help)));
        assert_eq!(
            request(&["key", "3", "ctrl+c", "enter"]),
            Request::Key {
                target: "3".into(),
                keys: vec!["ctrl+c".into(), "enter".into()]
            }
        );
        assert!(matches!(
            parsed(&["skill", "install"]),
            Ok(Parsed::Skill(SkillCommand::Install))
        ));
    }

    #[test]
    fn columns_line_up_without_trailing_space() {
        let rows = [["1", "Zürich", "a"], ["10", "x", ""]];
        let rows = rows.map(|r| r.map(String::from).to_vec()).to_vec();
        assert_eq!(table(&rows), "1   Zürich  a\n10  x\n");
    }
}
