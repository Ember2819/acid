//! `serve` keeps a session without a window, and `attach` connects one to its
//! standard input and output. Both are part of either program, so a computer
//! that has the window can also have the session.
use super::{ToClient, encode, greet, serve};
use crate::launch;
use anyhow::{Context as _, Result, bail, ensure};
use std::{
    env,
    ffi::OsString,
    io::{self, Read, Write},
    os::unix::{net::UnixStream, process::CommandExt},
    path::PathBuf,
    process::{Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const HELP: &str = "Sessions without a window

  multi-term-server serve [-s NAME] [-d DIR]   Run a session in the foreground
  multi-term-server attach [-s NAME] [-d DIR] [--running]
                                               Connect standard input and output to a
                                               session, and start it unless --running
  multi-term activity [--json]                 Activity across saved machines
  multi-term machines                          Discover Multi Term servers
  multi-term machines install-command   Print one command for another Linux machine
  multi-term machines enable | disable         Toggle personal tailnet sharing
  multi-term machines pair DEVICE              Request shell access
  multi-term machines allow DEVICE CODE        Approve a pending request
  multi-term machines revoke DEVICE            Remove shell access
  multi-term-server tailnet                    Run the listener in the foreground
  multi-term machines add|setup|remove HOST    Manage saved hosts or install via SSH
  multi-term recovery [forget [--server] NAME]  Saved sessions
  multi-term automations check                 Validate event rules
  multi-term-server sessions                   List the sessions of this kind

Use --host ts:DEVICE for direct tailnet connections or --host HOST for SSH.
Closing the window leaves the session running.";

const START: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(10);

struct Options {
    name: String,
    directory: Option<PathBuf>,
    running: bool,
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Option<Options>> {
    let mut options = Options {
        name: "main".into(),
        directory: None,
        running: false,
    };
    while let Some(arg) = args.next() {
        let mut value = |what| args.next().with_context(|| format!("Expected {what}"));
        match arg.to_str() {
            Some("-s" | "--session") => {
                let name = value("a session name")?.into_string();
                options.name = name.ok().context("The session name is not valid UTF-8")?;
                launch::validate_name(&options.name)?;
            }
            Some("-d" | "--directory") => options.directory = Some(value("a directory")?.into()),
            Some("--running") => options.running = true,
            Some("-h" | "--help") => return Ok(None),
            _ => bail!("Unknown option {}\n\n{HELP}", arg.display()),
        }
    }
    Ok(Some(options))
}

/// Runs the command line if it is one of these. Everything else is for others.
pub fn run() -> Option<ExitCode> {
    let mut args = env::args_os().skip(1);
    let verb = args.next()?.into_string().ok()?;
    if matches!(
        verb.as_str(),
        "tailnet" | "activity" | "machines" | "recovery" | "automations"
    ) {
        let args: Vec<_> = args.map(|s| s.to_string_lossy().into_owned()).collect();
        return Some(match crate::hub::cli(&verb, &args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e:#}");
                ExitCode::FAILURE
            }
        });
    }
    if !matches!(verb.as_str(), "serve" | "attach" | "sessions") {
        return None;
    }
    let done = parse(args).and_then(|options| match (options, verb.as_str()) {
        (None, _) => Ok(writeln!(io::stdout(), "{HELP}")?),
        (Some(_), "sessions") => {
            for name in launch::server_sessions()? {
                writeln!(io::stdout(), "{name}")?;
            }
            Ok(())
        }
        (Some(options), "serve") => serve(options),
        (Some(options), _) => attach(options),
    });
    Some(match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "{error:#}");
            ExitCode::FAILURE
        }
    })
}

fn serve(options: Options) -> Result<()> {
    let directory = match options.directory {
        Some(directory) => directory
            .canonicalize()
            .with_context(|| format!("Cannot enter {}", directory.display()))?,
        None => env::current_dir()?,
    };
    ensure!(
        directory.is_dir(),
        "{} is not a directory",
        directory.display()
    );
    let listener = serve::bind(&options.name)?;
    // The end of a login must not end the session. Shells get the default back.
    // SAFETY: no handler is installed, and no other thread is running yet.
    unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
    serve::run(listener, options.name, directory)
}

pub(super) fn tailnet_session(
    name: String,
    directory: String,
    running: bool,
) -> Result<Option<UnixStream>> {
    reach(&Options {
        name,
        directory: (!directory.is_empty()).then(|| directory.into()),
        running,
    })
}

/// Connects to a session, and starts one if there is none.
fn reach(options: &Options) -> Result<Option<UnixStream>> {
    let address = serve::address(&options.name);
    let mut started: Option<std::process::Child> = None;
    let deadline = Instant::now() + START;
    loop {
        match launch::connect(address.as_bytes()) {
            Ok(stream) => {
                ensure!(
                    launch::same_user(&stream),
                    "The session belongs to another user"
                );
                if let Some(mut child) = started.take() {
                    thread::Builder::new()
                        .name("session".into())
                        .spawn(move || {
                            let _ = child.wait();
                        })?;
                }
                return Ok(Some(stream));
            }
            // Its queue is full.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) if e.kind() != io::ErrorKind::ConnectionRefused => return Err(e.into()),
            Err(_) if options.running => return Ok(None),
            Err(_) => match &mut started {
                None => started = Some(start(options)?),
                Some(child) => {
                    let child: &mut std::process::Child = child;
                    if let Some(status) = child.try_wait()? {
                        // Another window may have started it at the same time.
                        if let Ok(stream) = launch::connect(address.as_bytes()) {
                            ensure!(
                                launch::same_user(&stream),
                                "The session belongs to another user"
                            );
                            return Ok(Some(stream));
                        }
                        let mut why = String::new();
                        if let Some(mut errors) = child.stderr.take() {
                            let _ = errors.read_to_string(&mut why);
                        }
                        bail!("The session could not start ({status})\n{}", why.trim());
                    }
                }
            },
        }
        ensure!(Instant::now() < deadline, "The session is not responding");
        thread::sleep(RETRY);
    }
}

fn start(options: &Options) -> Result<std::process::Child> {
    let own = env::current_exe().context("Cannot find this program")?;
    let mut command = Command::new(own);
    command.args(["serve", "-s", &options.name]);
    let home = env::home_dir().filter(|home| home.is_dir());
    let directory = options.directory.clone().or(home);
    command
        .arg("-d")
        .arg(directory.unwrap_or_else(|| "/".into()));
    // Not the pipes of this process, or ssh would wait for the session to end.
    command.stdin(Stdio::null()).stdout(Stdio::null());
    command.stderr(Stdio::piped());
    // SAFETY: setsid is safe to call between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command.spawn().context("Cannot start the session")
}

fn attach(options: Options) -> Result<()> {
    let mut out = io::stdout().lock();
    let Some(stream) = reach(&options)? else {
        greet(&mut out)?;
        out.write_all(&encode(&ToClient::Ended))?;
        return Ok(out.flush()?);
    };
    let to = stream.try_clone()?;
    thread::Builder::new().name("input".into()).spawn(move || {
        let _ = pump(&mut io::stdin().lock(), &mut &to);
        // The window has gone, or ssh.
        let _ = to.shutdown(std::net::Shutdown::Both);
    })?;
    let _ = pump(&mut &stream, &mut out);
    Ok(())
}

/// Passes on whatever is there, without waiting for more.
fn pump(from: &mut impl Read, to: &mut impl Write) -> io::Result<()> {
    let mut buffer = vec![0; 1 << 16];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                to.write_all(&buffer[..n])?;
                to.flush()?;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}
