//! The session picker never passes commands or user input to another process.
//! Reconnecting sends the same activation request as a normal launch.
use anyhow::{Context as _, Result};
use gpui::Context;
use std::{
    collections::HashMap,
    env, fs,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

use crate::{
    blueprint::Blueprint,
    launch,
    settings::{Revision, WriteOutcome},
    terminal::{Size, Terminal},
    workspace::Workspace,
};

impl Workspace {
    pub fn show_session(&self, name: String, create: bool, cx: &mut Context<Self>) {
        if name == self.name && !self.ephemeral {
            return;
        }
        let cwd = self
            .terms
            .get(&self.layout.focused())
            .map(|t| t.cwd.clone())
            .filter(|p| p.is_dir());
        cx.spawn(async move |weak, cx| {
            let request = cx
                .background_executor()
                .spawn(async move { open(&name, create, cwd) })
                .await;
            if let Err(error) = request {
                let _ = weak.update(cx, |desk, cx| {
                    desk.alert = Some(error.to_string());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Sample process directories at the keystroke. Do path lookups,
    /// serialization and the durable file write on a worker.
    pub fn layout_writer(
        &self,
        name: String,
        confirmed: Option<Revision>,
    ) -> impl FnOnce() -> Result<WriteOutcome> + use<> {
        let layout = self.layout.clone();
        let candidates: HashMap<_, _> = self
            .terms
            .iter()
            .map(|(&id, term)| (id, term.layout_directories()))
            .collect();
        move || {
            Blueprint::capture(&layout, |id| {
                let (foreground, shell) = &candidates[&id];
                // A new shell cannot return to a deleted temporary folder. The
                // parent shell is the next best choice, if it's available.
                if let Some(parent) = shell
                    && parent != foreground
                    && fs::metadata(foreground.join(".")).is_err()
                {
                    return parent.clone();
                }
                foreground.clone()
            })?
            .save(&name, confirmed)
        }
    }

    pub fn load_layout(&mut self, name: &str) -> Result<usize> {
        let saved = Blueprint::load(name)?;
        let size = self
            .layout
            .tabs
            .get(self.layout.index)
            .and_then(|tab| self.terms.get(&tab.active))
            .map_or_else(Size::default, |t| t.size);
        let mut staged = Vec::with_capacity(saved.count());
        // Only publish the fresh PTYs once all directories and all spawns have
        // succeeded. Dropping a staged terminal on error shuts down its worker.
        saved.append(&mut self.layout, |directory| {
            let id = self.next_id;
            self.next_id += 1;
            let mut term = Terminal::spawn(
                id,
                directory.to_path_buf(),
                &[],
                size,
                self.theme,
                self.sender.clone(),
            )?;
            term.configure(self.settings.terminal_options());
            staged.push((id, term));
            Ok(id)
        })?;
        self.terms.extend(staged);
        Ok(saved.count())
    }
}

fn open(name: &str, create: bool, cwd: Option<PathBuf>) -> Result<()> {
    launch::validate_name(name)?;
    if launch::activate(name)? {
        return Ok(());
    }
    anyhow::ensure!(create, "Session {name} has ended");
    // An upgrade may have replaced the binary since this session started.
    let program = env::current_exe()
        .ok()
        .filter(|path| path.exists())
        .unwrap_or_else(|| "/proc/self/exe".into());
    let mut cmd = Command::new(program);
    cmd.arg("--session")
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    let mut child = cmd.spawn().context("Unable to start the new session")?;
    smol::spawn(async move {
        let _ = smol::unblock(move || child.wait()).await;
    })
    .detach();
    Ok(())
}
