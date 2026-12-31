//! The machine directory combines personal tailnet servers with explicit SSH hosts.
use crate::{
    control::{self, Call, Reply, Request},
    launch,
    remote::{link::Place, serve, tailnet},
    session::{
        automation::{Item, Status},
        recovery,
    },
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Read,
    process::{Command, Stdio},
    time::Duration,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Board {
    pub sessions: Vec<Session>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub name: String,
    pub server: bool,
    pub saved: bool,
    pub items: Vec<Item>,
}

fn chat(address: &str, request: Request) -> Result<Reply> {
    let response = control::call(
        address,
        &Call {
            pane: None,
            request,
        },
        |s| {
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
        },
    )?;
    response.map_err(|e| anyhow::anyhow!(e.message))
}

pub fn focus(name: &str, id: u64) -> Result<()> {
    launch::validate_name(name)?;
    chat(&control::address_of(Some(name)), Request::Select { id })?;
    Ok(())
}

pub fn local(include_desktop: bool) -> Result<Board> {
    let mut board = Board::default();
    for server in [true, false] {
        if !server && !include_desktop {
            continue;
        }
        let names = if server {
            launch::server_sessions()?
        } else {
            launch::sessions()?
        };
        for name in recovery::recoverable(server) {
            if !names.contains(&name) {
                board.sessions.push(Session {
                    name,
                    server,
                    saved: true,
                    items: vec![],
                })
            }
        }
        for name in names {
            let address = if server {
                serve::control_address(&name)
            } else {
                control::address_of(Some(&name))
            };
            let items = match chat(&address, Request::Activity) {
                Ok(Reply::Text { text }) => serde_json::from_str(&text).unwrap_or_default(),
                _ => vec![],
            };
            board.sessions.push(Session {
                name,
                server,
                saved: false,
                items,
            });
        }
    }
    Ok(board)
}

#[derive(Clone, Debug, PartialEq, Eq, Copy)]
pub enum Action {
    Connect,
    Pair,
    Waiting,
    Allow,
    Revoke,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    pub action: Action,
    pub code: String,
    pub name: String,
    pub host: String,
    pub kind: &'static str,
    pub saved: bool,
}

pub fn validate(host: &str) -> Result<()> {
    if host.starts_with("ts:") {
        return tailnet::validate(host);
    }
    ensure!(
        matches!(Place::parse(host)?, Place::Ssh(_))
            && host.len() <= 253
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_:%@".contains(&c))
            && host != "."
            && host != "..",
        "Enter an SSH name, user@host or IP address"
    );
    Ok(())
}

fn hosts() -> std::path::PathBuf {
    crate::settings::config_dir().join("machines")
}
pub fn saved() -> Vec<String> {
    let Ok(entries) = fs::read_dir(hosts()) else {
        return vec![];
    };
    let mut names: Vec<_> = entries
        .flatten()
        .filter_map(|f| f.file_name().into_string().ok())
        .filter(|host| validate(host).is_ok())
        .collect();
    names.sort();
    names
}
pub fn save(host: &str, enabled: bool) -> Result<()> {
    validate(host)?;
    let file = hosts().join(host);
    if enabled {
        fs::create_dir_all(hosts())?;
        if !file.exists() {
            fs::File::create_new(file)?;
        }
    } else {
        if file.try_exists()? {
            fs::remove_file(file)?;
        }
        if host.starts_with("ts:") {
            tailnet::forget(host)?
        }
    }
    Ok(())
}

#[derive(Default)]
pub struct Directory {
    pub machines: Vec<Machine>,
    pub sharing: tailnet::Sharing,
    pub local: Option<String>,
}

pub fn discover() -> Directory {
    let mut rows = vec![];
    let local = tailnet::discover(&mut rows).ok();
    let saved = saved();
    for m in &mut rows {
        m.saved = !matches!(m.action, Action::Allow | Action::Revoke) && saved.contains(&m.host);
    }
    for host in saved {
        if rows.iter().any(|m| m.host == host && m.saved) {
            continue;
        }
        let tailnet = host.starts_with("ts:");
        let name = if tailnet {
            tailnet::label(&host).unwrap_or_else(|| host.clone())
        } else {
            host.clone()
        };
        rows.push(Machine {
            host,
            name,
            kind: if tailnet { "Tailnet" } else { "SSH" },
            action: Action::Connect,
            code: String::new(),
            saved: true,
        });
    }
    rows.sort_by_key(|m| {
        (
            match m.action {
                Action::Allow => 0,
                Action::Waiting => 1,
                Action::Connect if m.host.starts_with("ts:") => 2,
                Action::Pair => 3,
                Action::Revoke => 4,
                _ => 5,
            },
            m.name.clone(),
        )
    });
    Directory {
        machines: rows,
        local,
        sharing: tailnet::status(),
    }
}

fn ssh(host: &str, interactive: bool) -> Result<Command> {
    validate(host)?;
    ensure!(!host.starts_with("ts:"), "Use Pair for a tailnet server");
    let mut cmd = if interactive {
        Command::new(env::var_os(crate::remote::link::SSH).unwrap_or_else(|| "ssh".into()))
    } else {
        let mut c = Command::new("/usr/bin/timeout");
        c.args(["-k", "1", "8"])
            .arg(env::var_os(crate::remote::link::SSH).unwrap_or_else(|| "ssh".into()));
        c.args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=4",
            "-o",
            "StrictHostKeyChecking=yes",
        ]);
        c
    };
    cmd.args(["-T", "-o", "ClearAllForwardings=yes", "--", host]);
    Ok(cmd)
}

pub fn remote(host: &str) -> Result<Board> {
    let board = if host.starts_with("ts:") {
        tailnet::activity(host)?
    } else {
        ssh_activity(host)?
    };
    for s in &board.sessions {
        ensure!(s.server, "Unexpected desktop session");
        launch::validate_name(&s.name)?;
    }
    Ok(board)
}
fn ssh_activity(host: &str) -> Result<Board> {
    let mut c = ssh(host, false)?;
    c.arg(r#"exec sh -c 'PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"; export PATH; for own in multi-term-server multi-term; do command -v "$own" >/dev/null && exec "$own" activity --server; done; echo "Run multi-term machines setup first" >&2; exit 127'"#);
    let mut child = c
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut errors = child.stderr.take().unwrap();
    let log = std::thread::spawn(move || {
        let mut bytes = vec![];
        let _ = (&mut errors).take(8192).read_to_end(&mut bytes);
        bytes
    });
    let mut bytes = vec![];
    child
        .stdout
        .take()
        .unwrap()
        .take(8 << 20)
        .read_to_end(&mut bytes)?;
    let status = child.wait()?;
    let errors = log.join().unwrap_or_default();
    let message = String::from_utf8_lossy(&errors);
    ensure!(
        status.success(),
        "{}",
        message.lines().last().unwrap_or("SSH timed out")
    );
    let board: Board = serde_json::from_slice(&bytes)
        .context("Update the server with multi-term machines setup")?;
    Ok(board)
}

/// Only the explicit setup command transfers an executable. A failed test
/// leaves the old version in place (for example on a different architecture).
fn setup(host: &str) -> Result<()> {
    let binary = env::current_exe()?.with_file_name("multi-term-server");
    let file =
        fs::File::open(&binary).with_context(|| format!("Build {} first", binary.display()))?;
    let mut cmd = ssh(host, true)?;
    let script = r#"exec sh -c 'set -eu; umask 077; mkdir -p "$HOME/.local/bin"; cd "$HOME/.local/bin"; t=$(mktemp .mt-server.XXXXXXXX); trap "rm -f -- $t" EXIT; cat > "$t"; chmod 700 "$t"; "./$t" --version; mv -fT -- "$t" multi-term-server; if ! test -e multi-term && ! test -L multi-term; then ln -s multi-term-server multi-term; fi'"#;
    let status = cmd.arg(script).stdin(file).status()?;
    ensure!(
        status.success(),
        "Could not install on {host}. For another architecture build with make install-server there"
    );
    save(host, true)?;
    println!("Server installed. Reopen Machines and choose {host} to connect.");
    Ok(())
}

pub fn cli(verb: &str, rest: &[String]) -> Result<()> {
    let args: Vec<_> = rest.iter().map(String::as_str).collect();
    match (verb, args.as_slice()) {
        ("activity", ["--server"]) => println!("{}", serde_json::to_string(&local(false)?)?),
        ("activity", []) | ("activity", ["--json"]) => {
            let mut boards = BTreeMap::from([("here".to_string(), local(true)?)]);
            for host in saved() {
                match remote(&host) {
                    Ok(board) => {
                        boards.insert(host, board);
                    }
                    Err(e) => eprintln!("{host} · {e}"),
                }
            }
            if !args.is_empty() {
                println!("{}", serde_json::to_string(&boards)?);
            } else {
                let mut rows = vec![];
                for (host, board) in boards {
                    for s in board.sessions {
                        let host = if host == "here" && s.server {
                            "local"
                        } else {
                            &host
                        };
                        if s.saved {
                            rows.push((
                                Status::Idle.priority(),
                                format!("{host} / {}   Restore", s.name),
                            ));
                        }
                        for item in s.items {
                            rows.push((
                                item.status.priority(),
                                format!(
                                    "{host} / {}  #{}  {}   {}   {}",
                                    s.name, item.id, item.label, item.title, item.task
                                ),
                            ));
                        }
                    }
                }
                rows.sort();
                for (_, row) in rows {
                    println!("{}", row.replace(char::is_control, " "));
                }
            }
        }
        ("machines", ["add", host]) => save(host, true)?,
        ("machines", ["remove", host]) => save(host, false)?,
        ("machines", ["setup", host]) => setup(host)?,
        ("tailnet", []) => tailnet::serve()?,
        ("machines", ["install-command"]) => {
            let (command, description) = tailnet::install_command()?;
            eprintln!("{}", description.trim_start_matches("Copied "));
            println!("{command}");
        }
        ("machines", ["enable"]) => println!("{}", tailnet::share(true)?),
        ("machines", ["disable"]) => println!("{}", tailnet::share(false)?),
        ("machines", ["pair", device]) => println!("{}", tailnet::pair(device)?),
        ("machines", ["allow", device, code]) => tailnet::allow(device, code)?,
        ("machines", ["revoke", device]) => tailnet::revoke(device)?,
        ("machines", []) => {
            let directory = discover();
            println!(
                "{} · {}",
                directory.sharing.label(),
                directory
                    .local
                    .as_deref()
                    .unwrap_or("Tailscale unavailable")
            );
            for m in directory.machines {
                println!(
                    "{:10} {}  {}  {}  {}  {}",
                    m.kind,
                    m.name,
                    m.host,
                    match m.action {
                        Action::Pair => "pair",
                        Action::Waiting => "pending",
                        Action::Allow => "allow",
                        Action::Revoke => "revoke",
                        Action::Connect => "connect",
                    },
                    m.code,
                    if m.saved { "saved" } else { "" }
                )
            }
        }
        ("recovery", ["forget", name]) => recovery::forget(false, name)?,
        ("recovery", ["forget", "--server", name]) => recovery::forget(true, name)?,
        ("recovery", []) => {
            for server in [false, true] {
                for name in recovery::recoverable(server) {
                    println!("{}  {name}", if server { "server" } else { "desktop" });
                }
            }
        }
        ("automations", ["check"]) => {
            println!("{} rules loaded", crate::session::automation::validate()?)
        }
        _ => bail!(
            "Use activity [--json], machines [enable|disable|install-command|pair DEVICE|allow DEVICE CODE|revoke DEVICE|add|remove|setup HOST], recovery [forget [--server] NAME] or automations check"
        ),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_paths_and_command_options() {
        for host in [
            "..", ".", "-v", "ok/name", "host\n", "local", "a b", "hello'",
        ] {
            assert!(validate(host).is_err());
        }
        for host in [
            "devbox",
            "joe@work.local",
            "192.168.1.4",
            "fd7a:1234::1",
            "build.example.ts.net",
        ] {
            assert!(validate(host).is_ok());
        }
    }
}
