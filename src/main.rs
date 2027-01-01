mod bindings;
mod cli;
mod commands;
mod control;
mod display;
mod icons;
mod keys;
mod miniature;
mod motion;
mod paint;
mod paste;
mod previews;
mod projects;
mod sessions;
mod view;
mod viewport;
mod workspace;

// The names of the backend work as if its modules were here.
pub(crate) use backend::{
    activity, agents, blueprint, contrast, copy_mode, input, launch, layout, prompts, resources,
    settings, terminal, text_index, theme, usage,
};

use anyhow::{Result, ensure};
use launch::{Instance, Options};
use std::process::ExitCode;
use workspace::Workspace;

fn main() -> Result<ExitCode> {
    #[cfg(target_os = "macos")]
    macos_environment();
    match std::env::args_os()
        .nth(1)
        .and_then(|v| v.into_string().ok())
        .as_deref()
    {
        Some("ctl") => return Ok(cli::command().run()),
        Some("doctor") => return doctor(),
        _ => {}
    }
    if let Some(status) = backend::remote::command::run().or_else(backend::control::client::run) {
        return Ok(status);
    }
    // A new session must never advertise the parent desktop to its shells.
    for name in [control::SOCKET_VARIABLE, control::PROGRAM_VARIABLE] {
        // SAFETY: the application has not started any other threads.
        unsafe { std::env::remove_var(name) };
    }
    let Some(mut opts) = Options::parse()? else {
        return Ok(ExitCode::SUCCESS);
    };
    if let Some(place) = opts.host.clone() {
        needs_display()?;
        // Before there is a window, because ssh may ask for something.
        let far = backend::remote::link::connect(place, &opts.name, opts.directory.clone())?;
        return display::run(opts, Instance::Standalone, Some(far), false);
    }
    let (welcome, _welcome_owner) = if std::env::args_os().len() == 1 {
        sessions::first_run(&mut opts)
    } else {
        (false, None)
    };
    let instance = launch::acquire(&opts)?;
    if matches!(instance, Instance::Attached) {
        return Ok(ExitCode::SUCCESS);
    }
    needs_display()?;
    if matches!(instance, Instance::Owner(_)) {
        // Closing the terminal that launched a session must not end it. Shells
        // get the default action back when they are spawned.
        // SAFETY: no handler is installed, and no other thread is running yet.
        unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
    }
    display::run(opts, instance, None, welcome)
}

#[cfg(target_os = "macos")]
fn macos_environment() {
    use std::{env, path::Path};
    // Finder launches with a minimal PATH. Include the app's own command and
    // common user install locations so discovery works before the first shell.
    let mut paths: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
    if let Ok(exe) = env::current_exe()
        && let Some(bin) = exe.parent()
    {
        paths.insert(0, bin.to_owned());
    }
    if let Some(home) = env::home_dir() {
        if env::args_os().len() == 1 && env::current_dir().is_ok_and(|p| p == Path::new("/")) {
            let _ = env::set_current_dir(&home);
        }
        for sub in [".local/bin", ".bun/bin", ".cargo/bin", ".npm-global/bin"] {
            paths.push(home.join(sub));
        }
    }
    paths.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(Into::into));
    let mut seen = std::collections::HashSet::new();
    paths.retain(|p| !p.as_os_str().is_empty() && seen.insert(p.clone()));
    if let Ok(path) = env::join_paths(paths) {
        // SAFETY: startup, before any threads are spawned.
        unsafe { env::set_var("PATH", path) };
    }
}

fn needs_display() -> Result<()> {
    #[cfg(target_os = "linux")]
    ensure!(
        std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some(),
        "Acid needs a Wayland or X11 display"
    );
    ensure!(
        resources::window(),
        "Too few file descriptors for a display"
    );
    Ok(())
}

/// Read-only preflight. This also works over SSH and never launches an agent.
fn doctor() -> Result<ExitCode> {
    ensure!(std::env::args_os().len() == 2, "Usage: acid doctor");
    println!(
        "Acid {} · protocol {}",
        env!("CARGO_PKG_VERSION"),
        backend::remote::PROTOCOL
    );
    #[cfg(target_os = "macos")]
    let display = "macOS · AppKit";
    #[cfg(target_os = "linux")]
    let display = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        "Wayland"
    } else if std::env::var_os("DISPLAY").is_some() {
        "X11"
    } else {
        "no display in this shell"
    };
    println!("Desktop     {display}");
    let installed = agents::Provider::installed();
    let agents = if installed.is_empty() {
        "no agent CLI on PATH".to_string()
    } else {
        installed
            .iter()
            .map(|p| p.command())
            .collect::<Vec<_>>()
            .join(", ")
    };
    println!("Agents      {agents}");
    println!(
        "Skill       {}",
        if backend::control::skill::is_installed() {
            "up to date"
        } else {
            "run acid skill status for details"
        }
    );
    workspace::Documents::read().validate()?;
    println!("Settings    OK · {}", settings::Settings::path().display());
    Ok(ExitCode::SUCCESS)
}
