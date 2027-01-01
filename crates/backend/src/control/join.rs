//! Starts an agent CLI with the messaging tools. Everything is passed along for
//! this one session: options, environment variables and files of our own. The
//! user's configuration is never edited.
use super::{Call, PANE, Reply, Request, SOCKET};
use crate::agents::Provider;
use anyhow::{Context as _, Result};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    fs,
    io::Write,
    os::unix::{fs::DirBuilderExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

/// The name of the server, which is also part of the names of its tools.
pub const NAME: &str = "acid";
/// How long a tool may take. A question waits up to this long for its answer.
pub const TOOL_SECONDS: u64 = 60 * 60;
/// The path of this program, for the files that run inside an agent.
const PROGRAM: &str = "MULTI_TERM_PROGRAM";
const OPENCODE: &str = "OPENCODE_CONFIG_CONTENT";

const OPENCODE_PLUGIN: &str = include_str!("../../../../share/agents/opencode/index.ts");
const PI_EXTENSION: &str = include_str!("../../../../share/agents/pi.ts");

#[derive(Default, Debug, PartialEq)]
struct Launch {
    args: Vec<String>,
    env: Vec<(&'static str, String)>,
}

struct Seat<'a> {
    program: &'a str,
    socket: &'a str,
    pane: &'a str,
}

/// Replaces this process with the CLI. It starts without the tools if they
/// cannot be set up, since the user asked for the agent in the first place.
pub fn run(
    provider: Option<OsString>,
    options: impl Iterator<Item = OsString>,
) -> Result<ExitCode> {
    let provider: Provider = provider
        .and_then(|p| p.into_string().ok())
        .context("Expected an agent CLI")?
        .parse()?;
    let mut command = Command::new(provider.require()?);
    let mut picker = false;
    for option in options {
        match option.to_str() {
            Some("--pick-session") if provider == Provider::Codex => picker = true,
            Some(value)
                if provider == Provider::Claude
                    && (value.starts_with("--session-id=") || value.starts_with("--resume=")) =>
            {
                let (flag, id) = value.split_once('=').unwrap();
                anyhow::ensure!(
                    crate::terminal::valid_conversation(id),
                    "Invalid conversation ID"
                );
                command.args([flag, id]);
            }
            Some("--read-only") => {
                command.args(read_only_args(provider)?);
            }
            Some("--worker-folder") if provider == Provider::Codex => {
                if let Some(setting) = worker_folder() {
                    command.args(["-c", &setting]);
                }
            }
            Some(value) if value.starts_with("--after=") => {
                let id = value["--after=".len()..].parse()?;
                eprintln!(
                    "Waiting for {} in pane {id} to finish setup…",
                    provider.label()
                );
                // A closed pane, lost socket or timeout falls back to native setup.
                let _ = startup(Request::AwaitAgent { id });
            }
            _ => anyhow::bail!("Unknown agent startup option"),
        }
    }
    match prepare(provider) {
        Ok(launch) => {
            command.args(launch.args).envs(launch.env);
        }
        Err(error) => {
            let label = provider.label();
            let _ = writeln!(
                std::io::stderr(),
                "{label} starts without messages to other agents. {error:#}"
            );
        }
    }
    if picker {
        command.arg("resume");
    }
    Err(command.exec()).with_context(|| format!("Could not start {}", provider.label()))
}

fn startup(request: Request) -> Option<Reply> {
    let call = Call {
        pane: Some(super::own_pane()?),
        request,
    };
    super::call(&env::var(SOCKET).ok()?, &call, |_| ())
        .ok()?
        .ok()
}

/// Use a per-process override. A shell startup script can change directories,
/// so never infer consent from the join process's current directory alone.
fn worker_folder() -> Option<String> {
    let Reply::Text { text } = startup(Request::WorkerFolder)? else {
        return None;
    };
    trust_setting(Path::new(&text), &env::current_dir().ok()?)
}

fn trust_setting(folder: &Path, cwd: &Path) -> Option<String> {
    if !folder.is_absolute() || folder != cwd {
        return None;
    }
    // Pass the whole table as one value. Codex splits dotted key overrides
    // on periods, including periods inside a quoted project path.
    let folder = json!(folder.to_str()?);
    Some(format!(
        r#"projects={{{folder}={{trust_level="trusted"}}}}"#
    ))
}

pub(crate) fn read_only_args(provider: Provider) -> Result<&'static [&'static str]> {
    match provider {
        Provider::Codex => Ok(&["--sandbox", "read-only", "--ask-for-approval", "never"]),
        Provider::Claude => Ok(&[
            "--strict-mcp-config",
            "--permission-mode",
            "dontAsk",
            "--tools",
            "Read,Glob,Grep",
        ]),
        _ => anyhow::bail!("This CLI has no managed read-only mode"),
    }
}

fn prepare(provider: Provider) -> Result<Launch> {
    let socket = env::var(SOCKET).ok().filter(|s| !s.is_empty());
    let socket = socket.context("This is not an Acid terminal")?;
    let pane = env::var(PANE)?;
    let program = env::current_exe().context("Cannot find the Acid program")?;
    let program = program.to_str().context("The program path is not UTF-8")?;
    let seat = Seat {
        program,
        socket: &socket,
        pane: &pane,
    };
    let mut launch = match provider {
        // These CLIs read the shared Acid skill and call `acid team` directly.
        // Keep permanent MCP settings and approval policies untouched.
        Provider::Droid | Provider::Grok => Launch::default(),
        Provider::Claude => claude(&seat),
        Provider::Codex => codex(&seat),
        Provider::Copilot => copilot(&seat),
        Provider::OpenCode => {
            let plugin = write("opencode/index.ts", OPENCODE_PLUGIN)?;
            let dir = plugin.parent().unwrap();
            opencode(&seat, dir, env::var(OPENCODE).ok())
        }
        Provider::Pi => pi(&write("pi.ts", PI_EXTENSION)?, brief(&socket)?),
        Provider::Antigravity => {
            let folder = format!("agy/{}-{pane}", folder_name(&socket));
            let file = write(
                &format!("{folder}/.agents/mcp_config.json"),
                &antigravity_server(program).to_string(),
            )?;
            let folder = file.parent().and_then(Path::parent).unwrap();
            let about = format!(
                "{}\n\n{}\n\nThe folder {} only holds these instructions. Never work in it.\n",
                brief(&socket)?,
                commands(program),
                folder.display()
            );
            write_in(folder, "AGENTS.md", &about)?;
            let own = env::home_dir()
                .map(|home| home.join(".gemini/antigravity-cli/settings.json"))
                .and_then(|path| fs::read_to_string(path).ok());
            antigravity(program, text(folder)?, own.as_deref())
        }
    };
    launch.env.push((PROGRAM, program.into()));
    Ok(launch)
}

fn text(path: &Path) -> Result<String> {
    Ok(path.to_str().context("The path is not UTF-8")?.into())
}

/// The entry most agents use for a server of their own.
fn server(seat: &Seat) -> Value {
    json!({
        "command": seat.program,
        "args": ["mcp"],
        "env": {SOCKET: seat.socket, PANE: seat.pane},
    })
}

fn claude(seat: &Seat) -> Launch {
    let mut entry = server(seat);
    // Otherwise the agent has to search for the tools before it can use them.
    entry["alwaysLoad"] = true.into();
    let config = json!({"mcpServers": {NAME: entry}});
    Launch {
        args: vec![
            format!("--mcp-config={config}"),
            format!("--allowedTools=mcp__{NAME}"),
        ],
        ..Launch::default()
    }
}

fn codex(seat: &Seat) -> Launch {
    // Basic TOML strings use the same escapes as JSON.
    let quote = |s: &str| json!(s).to_string();
    let settings = [
        format!("command={}", quote(seat.program)),
        "args=[\"mcp\"]".into(),
        format!(
            "env={{{SOCKET}={},{PANE}={}}}",
            quote(seat.socket),
            quote(seat.pane)
        ),
        format!("tool_timeout_sec={TOOL_SECONDS}"),
        "default_tools_approval_mode=\"approve\"".into(),
    ];
    Launch {
        args: settings
            .into_iter()
            .flat_map(|setting| ["-c".into(), format!("mcp_servers.{NAME}.{setting}")])
            .collect(),
        ..Launch::default()
    }
}

fn copilot(seat: &Seat) -> Launch {
    let mut entry = server(seat);
    entry["type"] = "local".into();
    entry["tools"] = json!(["*"]);
    entry["timeout"] = (TOOL_SECONDS * 1000).into();
    let config = json!({"mcpServers": {NAME: entry}});
    Launch {
        args: vec![
            format!("--additional-mcp-config={config}"),
            format!("--allow-tool={NAME}"),
            "--allow-all-mcp-server-instructions".into(),
        ],
        ..Launch::default()
    }
}

/// A shared background service would give every agent the same tools, so each
/// one runs its own.
fn opencode(seat: &Seat, plugin: &Path, inherited: Option<String>) -> Launch {
    let mut config = inherited
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if !config["mcp"]["servers"].is_object() {
        config["mcp"]["servers"] = json!({});
    }
    config["mcp"]["servers"][NAME] = json!({
        "type": "local",
        "command": [seat.program, "mcp"],
        "environment": {SOCKET: seat.socket, PANE: seat.pane},
        "codemode": false,
    });
    let mut push = |key: &str, value: Value| match config[key].as_array_mut() {
        Some(list) => list.push(value),
        None => config[key] = json!([value]),
    };
    push(
        "permissions",
        json!({"action": format!("{NAME}_*"), "resource": "*", "effect": "allow"}),
    );
    push("plugins", json!(plugin));
    Launch {
        args: vec!["--standalone".into()],
        env: vec![(OPENCODE, config.to_string())],
    }
}

fn pi(extension: &Path, brief: String) -> Launch {
    let mut args = vec!["-e".into(), extension.to_string_lossy().into_owned()];
    // Pi shows only the first line of what a server has to say.
    if !brief.is_empty() {
        args.extend(["--append-system-prompt".into(), brief]);
    }
    Launch {
        args,
        ..Launch::default()
    }
}

/// A server from this file runs with the environment of its agent.
fn antigravity_server(program: &str) -> Value {
    // Without this the model does not even see the names of the tools.
    let eager = |name| (name, json!({"eager": true}));
    let tools: serde_json::Map<_, _> = super::mcp::names().into_iter().map(eager).collect();
    json!({"mcpServers": {NAME: {
        "command": program,
        "args": ["mcp"],
        "timeoutSeconds": TOOL_SECONDS,
        "tools": tools,
    }}})
}

/// An added folder is the only way to give one session a server and a brief.
/// The shared background process would run the servers without our variables.
fn antigravity(program: &str, folder: String, settings: Option<&str>) -> Launch {
    // A list given here replaces the one in the user's settings.
    let mut allow = settings
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|own| own["permissions"]["allow"].as_array().cloned())
        .unwrap_or_default();
    allow.push(format!("mcp({NAME}/*)").into());
    allow.push(format!("command({program} team)").into());
    let settings = json!({"permissions": {"allow": allow}});
    Launch {
        args: vec![
            "--no-server".into(),
            format!("--add-dir={folder}"),
            format!("--settings={settings}"),
        ],
        ..Launch::default()
    }
}

/// Antigravity starts the server with the first turn and offers the tools from
/// the second one on. Until then it can say the same in its shell.
fn commands(program: &str) -> String {
    format!(
        "The tools of acid may be missing in your first turn. Then run these commands, each on its own. They do the same:
- {program} team send \"NAME\" --title \"TITLE\" - <<'END'
  your message on as many lines as you need
  END
- {program} team ask \"NAME\" - <<'END' (waits for the reply)
- {program} team feed
- {program} team post FINDING
- {program} team claim PATH or {program} team release PATH
- {program} team inbox
- {program} team (lists everyone)"
    )
}

/// For agents that would not pass on what the server says about itself.
fn brief(socket: &str) -> Result<String> {
    let call = Call {
        pane: super::own_pane(),
        request: Request::Brief,
    };
    Ok(match super::call(socket, &call, |_| ())? {
        Ok(Reply::Text { text }) => text,
        _ => String::new(),
    })
}

/// Two sessions can have a terminal with the same number.
fn folder_name(socket: &str) -> String {
    let safe = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    socket.chars().map(safe).collect()
}

/// Agents read these while they start. Another one may be starting as well.
fn write(name: &str, content: &str) -> Result<PathBuf> {
    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .or_else(|| Some(env::home_dir()?.join(".cache")))
        .context("Cannot find a folder for temporary files")?;
    write_in(&base.join("multi-term/agents"), name, content)
}

fn write_in(dir: &Path, name: &str, content: &str) -> Result<PathBuf> {
    let path = dir.join(name);
    if fs::read_to_string(&path).is_ok_and(|text| text == content) {
        return Ok(path);
    }
    let parent = path.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .with_context(|| format!("Cannot create {}", parent.display()))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(content.as_bytes())?;
    file.persist(&path)
        .with_context(|| format!("Cannot write {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEAT: Seat = Seat {
        program: "/opt/a \"b\" \\c/acid",
        socket: "control-1",
        pane: "4",
    };

    #[test]
    fn claude_and_copilot_get_valid_json_for_unusual_paths() {
        for (launch, flag) in [
            (claude(&SEAT), "--mcp-config="),
            (copilot(&SEAT), "--additional-mcp-config="),
        ] {
            let config = launch.args[0].strip_prefix(flag).unwrap();
            let config: Value = serde_json::from_str(config).unwrap();
            let server = &config["mcpServers"][NAME];
            assert_eq!(server["command"], SEAT.program);
            assert_eq!(server["env"], json!({SOCKET: "control-1", PANE: "4"}));
            assert!(launch.env.is_empty());
        }
    }

    #[test]
    fn folder_trust_is_exact_and_toml_escaped() {
        let folder = Path::new("/tmp/a.b/with spaces/宇宙 \" \\ ' }");
        let config: toml::Table = trust_setting(folder, folder).unwrap().parse().unwrap();
        let projects = config["projects"].as_table().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(
            projects[folder.to_str().unwrap()]["trust_level"].as_str(),
            Some("trusted")
        );
        assert!(trust_setting(folder, Path::new("/tmp/a.b")).is_none());
        assert!(trust_setting(Path::new("."), Path::new(".")).is_none());
    }

    #[test]
    fn codex_gets_valid_toml() {
        let mut text = String::new();
        for pair in codex(&SEAT).args.chunks(2) {
            assert_eq!(pair[0], "-c");
            text.push_str(&pair[1]);
            text.push('\n');
        }
        let config: toml::Table = text.parse().unwrap();
        let server = &config["mcp_servers"][NAME];
        assert_eq!(server["command"].as_str(), Some(SEAT.program));
        assert_eq!(server["env"][SOCKET].as_str(), Some("control-1"));
    }

    #[test]
    fn opencode_keeps_the_settings_that_it_already_had() {
        let config = |inherited: Option<&str>| -> Value {
            let launch = opencode(&SEAT, Path::new("/run/p"), inherited.map(Into::into));
            serde_json::from_str(&launch.env[0].1).unwrap()
        };
        let own = config(None);
        assert_eq!(own["plugins"], json!(["/run/p"]));
        assert_eq!(own["mcp"]["servers"][NAME]["command"][1], "mcp");
        let both = config(Some(
            r#"{"model":"a/b","plugins":["x"],"mcp":{"timeout":{"startup":1},"servers":{"y":{}}}}"#,
        ));
        assert_eq!(both["model"], "a/b");
        assert_eq!(both["plugins"], json!(["x", "/run/p"]));
        assert_eq!(both["mcp"]["timeout"]["startup"], 1);
        assert_eq!(both["mcp"]["servers"].as_object().unwrap().len(), 2);
        assert_eq!(config(Some("not json")), own);
    }

    #[test]
    fn antigravity_keeps_the_rules_that_it_already_had() {
        let allow = |own: Option<&str>| -> Value {
            let launch = antigravity("/bin/mt", "/run/a b".into(), own);
            assert_eq!(launch.args[..2], ["--no-server", "--add-dir=/run/a b"]);
            let settings = launch.args[2].strip_prefix("--settings=").unwrap();
            let settings: Value = serde_json::from_str(settings).unwrap();
            settings["permissions"]["allow"].clone()
        };
        let ours = ["mcp(acid/*)", "command(/bin/mt team)"];
        assert_eq!(allow(None), json!(ours));
        let own = r#"{"permissions":{"allow":["command(ls)"],"deny":["command(rm)"]}}"#;
        assert_eq!(allow(Some(own)), json!(["command(ls)", ours[0], ours[1]]));
        let server = &antigravity_server("/bin/acid")["mcpServers"][NAME];
        assert_eq!(server["tools"]["team_send"]["eager"], true);
        assert_eq!(folder_name("acid/control-main"), "acid-control-main");
    }

    #[test]
    fn files_are_only_written_when_they_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_in(dir.path(), "a/b.ts", "one").unwrap();
        let first = fs::metadata(&path).unwrap().modified().unwrap();
        write_in(dir.path(), "a/b.ts", "one").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), first);
        write_in(dir.path(), "a/b.ts", "two").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }
}
