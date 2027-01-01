mod bindings;
mod commands;
mod display;
mod icons;
mod keys;
mod miniature;
mod motion;
mod paint;
mod paste;
mod previews;
mod sessions;
mod view;
mod viewport;
mod workspace;

// The names of the backend work as if its modules were here.
pub(crate) use backend::{
    activity, agents, blueprint, contrast, control, copy_mode, input, launch, layout, prompts,
    resources, settings, terminal, text_index, theme, usage,
};

use anyhow::{Result, ensure};
use launch::{Instance, Options};
use std::process::ExitCode;
use workspace::Workspace;

fn main() -> Result<ExitCode> {
    if let Some(status) = backend::remote::command::run().or_else(control::client::run) {
        return Ok(status);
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

fn needs_display() -> Result<()> {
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
