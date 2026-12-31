//! The session picker never passes commands or user input to another process.
//! Reconnecting sends the same activation request as a normal launch.
use anyhow::{Context as _, Result};
use gpui::Context;
use std::{
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

use crate::{launch, workspace::Workspace};

impl Workspace {
    /// Returns whether another window was asked to take over.
    pub fn show_session(&self, name: String, create: bool, cx: &mut Context<Self>) -> bool {
        if name == self.session_name() && !self.ephemeral {
            return false;
        }
        let host = self.far().map(|far| match far.link.place() {
            backend::remote::link::Place::Here => "local".to_string(),
            backend::remote::link::Place::Ssh(host)
            | backend::remote::link::Place::Tailnet(host) => host.clone(),
        });
        let cwd = self
            .terms
            .get(&self.layout.focused())
            .map(|t| t.cwd.clone());
        self.open_on(name, host, None, create, cwd, cx);
        true
    }

    pub fn open_on(
        &self,
        name: String,
        host: Option<String>,
        pane: Option<u64>,
        create: bool,
        cwd: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let executable = self.executable.clone();
        let token = cx
            .global::<gpui_platform_linux::Desktop>()
            .activation_token("multi-term");
        cx.spawn(async move |weak, cx| {
            let token = token.await;
            let request = cx
                .background_executor()
                .spawn(async move { open(&name, create, cwd, executable, token, host, pane) })
                .await;
            let request=match request {
                Ok(Some(mut child))=>smol::unblock(move||->Result<()>{
                    let status=child.wait()?;
                    anyhow::ensure!(status.success(),"Session failed to open. Check Machines in the activity inbox for connection details.");
                    Ok(())
                }).await,
                Ok(None)=>Ok(()), Err(e)=>Err(e),
            };
            if let Err(error) = request {
                let _ = weak.update(cx, |desk, cx| {
                    desk.alert = Some(error.to_string());
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

fn open(
    name: &str,
    create: bool,
    cwd: Option<PathBuf>,
    executable: Option<PathBuf>,
    token: Option<String>,
    host: Option<String>,
    pane: Option<u64>,
) -> Result<Option<std::process::Child>> {
    launch::validate_name(name)?;
    if host.is_none() {
        if let Some(id) = pane {
            backend::hub::focus(name, id)?;
        }
        if launch::activate(name, token.as_deref())? {
            return Ok(None);
        }
        anyhow::ensure!(create, "Session {name} has ended");
    }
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
    if let Some(token) = token {
        cmd.env("XDG_ACTIVATION_TOKEN", token);
    }
    if let Some(host) = host {
        cmd.arg("--host").arg(host);
        if let Some(id) = pane {
            cmd.arg("--focus-pane").arg(id.to_string());
        }
        if create && let Some(cwd) = cwd {
            cmd.arg("--directory").arg(cwd);
        }
    } else if let Some(cwd) = cwd.filter(|p| p.is_dir()) {
        cmd.current_dir(cwd);
    }
    Ok(Some(
        cmd.spawn().context("Unable to start the new session")?,
    ))
}

/// Run setup in a local PTY so that SSH can ask about host trust or sign-in
/// without passing a password to the current (possibly remote) session.
pub fn setup(host: &str) -> Result<()> {
    backend::hub::validate(host)?;
    let exe = std::env::current_exe()?;
    let mut child = Command::new(&exe)
        .args(["--hold", "--"])
        .arg(&exe)
        .args(["machines", "setup", host])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;

    smol::spawn(async move {
        let _ = smol::unblock(move || child.wait()).await;
    })
    .detach();
    Ok(())
}
