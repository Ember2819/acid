mod activity;
mod agents;
mod bindings;
mod blueprint;
mod cli;
mod commands;
mod contrast;
mod control;
mod copy_mode;
mod display;
mod icons;
mod input;
mod launch;
mod layout;
mod miniature;
mod motion;
mod paint;
mod paste;
mod previews;
mod prompts;
mod resources;
mod sessions;
mod settings;
mod terminal;
mod text_index;
mod theme;
mod view;
mod viewport;
mod workspace;

use anyhow::{Result, ensure};
use launch::{Instance, Options};
use std::process::ExitCode;
use workspace::Workspace;

fn main() -> Result<ExitCode> {
    if let Some(command) = cli::command() {
        return Ok(command.run());
    }
    // Commands above reach the session they run in. A new session gets its own
    // address, and must not hand its shells an outer one.
    for name in [
        control::SOCKET_VARIABLE,
        control::PROGRAM_VARIABLE,
        control::PANE_VARIABLE,
    ] {
        // SAFETY: no other thread is running yet.
        unsafe { std::env::remove_var(name) };
    }
    let Some(opts) = Options::parse()? else {
        return Ok(ExitCode::SUCCESS);
    };
    let instance = launch::acquire(&opts)?;
    if matches!(instance, Instance::Attached) {
        return Ok(ExitCode::SUCCESS);
    }
    ensure!(
        std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some(),
        "Multi Term needs a Wayland or X11 display"
    );
    ensure!(
        resources::window(),
        "Too few file descriptors for a display"
    );
    if matches!(instance, Instance::Owner(_)) {
        // Closing the terminal that launched a session must not end it. Shells
        // get the default action back when they are spawned.
        // SAFETY: no handler is installed, and no other thread is running yet.
        unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
    }
    display::run(opts, instance)
}
