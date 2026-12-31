//! The session picker never passes commands or user input to another process.
//! Reconnecting sends the same activation request as a normal launch.
use anyhow::{Context as _, Result};
use gpui::Context;
use std::{
    collections::HashMap,
    fs,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    blueprint::Blueprint,
    launch,
    layout::{Id, Layout},
    settings::{Revision, WriteOutcome},
    terminal::{Size, Terminal},
    workspace::Workspace,
};

/// An unpublished set of terminals. Cancelling or failing a restore drops
/// the entire set, shutting down the staged PTYs.
pub(crate) struct Restored {
    layout: Layout,
    terms: Vec<(Id, Terminal)>,
    settings: crate::settings::Settings,
}

impl Workspace {
    /// Returns whether another window was asked to take over.
    pub fn show_session(&self, name: String, create: bool, cx: &mut Context<Self>) -> bool {
        if name == self.name && !self.ephemeral {
            return false;
        }
        let executable = self.executable.clone();
        let cwd = self
            .terms
            .get(&self.layout.focused())
            .map(|t| t.cwd.clone());
        cx.spawn(async move |weak, cx| {
            let request = cx
                .background_executor()
                .spawn(async move { open(&name, create, cwd, executable) })
                .await;
            if let Err(error) = request {
                let _ = weak.update(cx, |desk, cx| {
                    desk.alert = Some(error.to_string());
                    cx.notify();
                });
            }
        })
        .detach();
        true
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

    /// Reserve the pane IDs on the foreground thread. This is the only
    /// mutation before we know that all the new shells could be started.
    pub fn stage_layout(
        &mut self,
        saved: Blueprint,
        stop: Arc<AtomicBool>,
    ) -> impl FnOnce() -> Result<Restored> + use<> {
        let size = self
            .layout
            .tabs
            .get(self.layout.index)
            .and_then(|tab| self.terms.get(&tab.active))
            .map_or_else(Size::default, |t| t.size);
        let theme = self.theme;
        let settings = self.settings.clone();
        let sender = self.sender.clone();
        let count = saved.count();
        let mut next = self.next_id;
        self.next_id += count as Id;
        move || {
            crate::resources::batch(count)?;
            let mut layout = Layout::default();
            let mut terms = Vec::with_capacity(count);
            saved.append(&mut layout, |directory| {
                anyhow::ensure!(!stop.load(Ordering::Acquire), "Cancelled");
                let id = next;
                next += 1;
                let mut term = Terminal::spawn(
                    id,
                    directory.to_path_buf(),
                    &[],
                    size,
                    theme,
                    sender.clone(),
                )?;
                term.configure(settings.terminal_options());
                terms.push((id, term));
                Ok(id)
            })?;
            Ok(Restored {
                layout,
                terms,
                settings,
            })
        }
    }

    pub fn append_layout(&mut self, restored: Restored) -> usize {
        let count = restored.terms.len();
        self.layout.index = self.layout.tabs.len() + restored.layout.index;
        self.layout.tabs.extend(restored.layout.tabs);
        for (id, mut term) in restored.terms {
            if self.settings != restored.settings {
                term.configure(self.settings.terminal_options());
            }
            term.set_theme(self.theme);
            self.terms.insert(id, term);
            // An early notification may have arrived before the pane was
            // registered. Drain its mailbox even if that shell already exited.
            let _ = self.sender.try_send(id);
        }
        count
    }
}

fn open(name: &str, create: bool, cwd: Option<PathBuf>, executable: Option<PathBuf>) -> Result<()> {
    launch::validate_name(name)?;
    if launch::activate(name)? {
        return Ok(());
    }
    anyhow::ensure!(create, "Session {name} has ended");
    // An upgrade may have replaced the binary since this session started.
    let program = executable
        .filter(|path| path.is_file())
        .unwrap_or_else(|| "/proc/self/exe".into());
    let mut cmd = Command::new(program);
    cmd.arg("--session")
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if let Some(cwd) = cwd.filter(|p| p.is_dir()) {
        cmd.current_dir(cwd);
    }
    let mut child = cmd.spawn().context("Unable to start the new session")?;
    smol::spawn(async move {
        let _ = smol::unblock(move || child.wait()).await;
    })
    .detach();
    Ok(())
}
