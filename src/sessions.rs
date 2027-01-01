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
    control::{PANE_VARIABLE, PROGRAM_VARIABLE, SOCKET_VARIABLE},
    launch,
    layout::{Id, Layout},
    settings::{Revision, WriteOutcome},
    terminal::Terminal,
    viewport::Viewport,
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
        let token = cx
            .global::<gpui_platform_linux::Desktop>()
            .activation_token("multi-term");
        cx.spawn(async move |weak, cx| {
            let token = token.await;
            let request = cx
                .background_executor()
                .spawn(async move { open(&name, create, cwd, executable, token) })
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
        viewport: Viewport,
        stop: Arc<AtomicBool>,
    ) -> impl FnOnce() -> Result<Restored> + use<> {
        let theme = self.theme;
        let settings = self.settings.clone();
        let sender = self.sender.clone();
        let count = saved.count();
        let mut next = self.next_id;
        self.next_id += count as Id;
        move || {
            crate::resources::batch(count)?;
            let mut layout = Layout::default();
            let mut directories = Vec::with_capacity(count);
            saved.append(&mut layout, |directory| {
                let id = next;
                next += 1;
                directories.push((id, directory.to_owned()));
                Ok(id)
            })?;
            // Keep hidden panes small until selected. The visible tab uses
            // its own split ratios, independent of the previous tab's size.
            let sizes: HashMap<_, _> = viewport.panes(&layout.current().tree).collect();
            let mut terms = Vec::with_capacity(count);
            for (id, directory) in directories {
                anyhow::ensure!(!stop.load(Ordering::Acquire), "Cancelled");
                let size = sizes.get(&id).copied().unwrap_or_default();
                let mut term = Terminal::spawn(id, directory, &[], size, theme, sender.clone())?;
                term.configure(settings.terminal_options());
                terms.push((id, term));
            }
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

fn open(
    name: &str,
    create: bool,
    cwd: Option<PathBuf>,
    executable: Option<PathBuf>,
    token: Option<String>,
) -> Result<()> {
    launch::validate_name(name)?;
    if launch::activate(name, token.as_deref())? {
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
        .process_group(0)
        // A program from before this version would pass these on.
        .env_remove(SOCKET_VARIABLE)
        .env_remove(PROGRAM_VARIABLE)
        .env_remove(PANE_VARIABLE);
    if let Some(token) = token {
        cmd.env("XDG_ACTIVATION_TOKEN", token);
    }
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
