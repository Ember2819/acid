//! An opt-in systemd user service. No root access, SSH setup or changes to
//! Tailscale configuration. The foreground command also works without systemd.
use anyhow::{Context, Result, ensure};
use std::{env, fs, io::Write, process::Command};

// Keep the unit and ownership marker stable across upgrades.
const UNIT: &str = "multi-term-tailnet.service";
const HEADER: &str = "# Managed by multi-term machines enable\n";
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Sharing {
    #[default]
    Off,
    Starting,
    Active,
    Foreground,
}
impl Sharing {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Sharing off",
            Self::Starting => "Waiting for the listener",
            Self::Active => "Sharing on your tailnet",
            Self::Foreground => "Sharing in a terminal",
        }
    }
}
pub fn status() -> Sharing {
    let active = super::access::dir()
        .ok()
        .and_then(|dir| fs::File::open(dir.join("listener.lock")).ok())
        .is_some_and(|f| matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)));
    match (enabled(), active) {
        (true, true) => Sharing::Active,
        (true, false) => Sharing::Starting,
        (false, true) => Sharing::Foreground,
        (false, false) => Sharing::Off,
    }
}
fn enabled() -> bool {
    ["is-active", "is-enabled"].iter().any(|action| {
        Command::new("systemctl")
            .args(["--user", action, "--quiet", UNIT])
            .output()
            .is_ok_and(|o| o.status.success())
    })
}
fn systemctl(args: &[&str]) -> Result<()> {
    let out = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}
pub fn share(on: bool) -> Result<String> {
    ensure!(
        !cfg!(target_os = "macos"),
        "Service management requires Linux. Run acid tailnet in a terminal on macOS."
    );
    if !on {
        systemctl(&["disable", "--now", UNIT])?;
        return Ok("Tailnet sharing is off".into());
    }
    let network = super::nodes::Network::current()?;
    let binary = env::current_exe()?.with_file_name("acid-server");
    ensure!(binary.is_file(), "Install acid-server alongside Acid");
    let exe = binary.to_str().context("Invalid server path")?;
    ensure!(!exe.contains(char::is_control), "Invalid server path");
    let exe = exe
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    let dir = crate::settings::config_dir()
        .parent()
        .unwrap()
        .join("systemd/user");
    fs::create_dir_all(&dir)?;
    let path = dir.join(UNIT);
    if path.try_exists()? {
        ensure!(
            fs::read_to_string(&path)?.starts_with(HEADER),
            "Existing custom service. Manage it with systemctl --user"
        );
    }
    let restart = enabled();
    if !restart {
        drop(network.listen()?)
    }
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    // The listener can be stopped while detached session processes keep running.
    write!(
        file,
        "{HEADER}[Unit]\nDescription=Acid tailnet listener\n\n[Service]\nExecStart=\"{exe}\" tailnet\nRestart=on-failure\nRestartSec=10\nKillMode=process\n\n[Install]\nWantedBy=default.target\n"
    )?;
    file.persist(path)?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", UNIT])?;
    // An atomic upgrade leaves the old executable running until a restart.
    systemctl(&[if restart { "restart" } else { "start" }, UNIT])?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while status() != Sharing::Active {
        ensure!(
            std::time::Instant::now() < deadline,
            "Listener did not start. Check systemctl --user status {UNIT}"
        );
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    Ok(format!(
        "{} is discoverable. Approve requests in Machines.",
        network.local.name
    ))
}
