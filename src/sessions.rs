//! The session picker never passes commands or user input to another process.
//! Reconnecting sends the same activation request as a normal launch.
use anyhow::{Context as _, Result};
use gpui::Context;
use std::{
    env,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

use crate::{
    blueprint::Blueprint,
    launch,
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

    pub fn save_layout(&mut self, name: &str) -> Result<()> {
        for term in self.terms.values_mut() {
            term.refresh_process();
        }
        Blueprint::capture(&self.layout, |id| self.terms[&id].cwd.clone())?.save(name)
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
