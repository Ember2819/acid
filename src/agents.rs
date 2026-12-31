//! Local agent sessions. Interactive tabs run the unmodified CLI in a PTY.
//! Managed threads use typed CLI events, never another terminal's input,
//! selection, screen, or scrollback.
mod provider;
mod workflow;

use crate::layout::Id;
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    str::FromStr,
    time::Instant,
};

pub use workflow::{Event, Job, Phase, Tone, run};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Codex,
    Claude,
    OpenCode,
    Copilot,
    Pi,
    Gemini,
}

impl Provider {
    pub const ALL: [Self; 6] = [
        Self::Codex,
        Self::Claude,
        Self::OpenCode,
        Self::Copilot,
        Self::Pi,
        Self::Gemini,
    ];

    pub fn command(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::OpenCode => "opencode",
            Self::Copilot => "copilot",
            Self::Pi => "pi",
            Self::Gemini => "gemini",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
            Self::OpenCode => "OpenCode",
            Self::Copilot => "Copilot",
            Self::Pi => "Pi",
            Self::Gemini => "Gemini CLI",
        }
    }

    pub fn managed(self) -> bool {
        matches!(self, Self::Codex | Self::Claude)
    }

    pub fn other(self) -> Self {
        if self == Self::Codex {
            Self::Claude
        } else {
            Self::Codex
        }
    }

    // Resolve from the app's PATH, including the user's account wrappers.
    // Never discover an executable by looking in a project's working directory.
    pub fn executable(self) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        std::env::split_paths(&std::env::var_os("PATH")?)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(self.command()))
            .find(|p| {
                p.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
    }

    pub fn require(self) -> Result<PathBuf> {
        self.executable().ok_or_else(|| {
            anyhow::anyhow!(
                "{} is unavailable · install {} on PATH",
                self.label(),
                self.command()
            )
        })
    }
}

impl FromStr for Provider {
    type Err = anyhow::Error;
    fn from_str(value: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|p| p.command().eq_ignore_ascii_case(value))
            .ok_or_else(|| anyhow::anyhow!("Choose codex, claude, opencode, copilot, pi or gemini"))
    }
}

pub const MAX_WORKERS: usize = 4;
pub const MESSAGE_LIMIT: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub manager: Provider,
    pub worker: Provider,
    pub count: usize,
    pub automated: bool,
    pub edits: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            manager: Provider::Codex,
            worker: Provider::Codex,
            count: 2,
            automated: false,
            edits: false,
        }
    }
}

impl Setup {
    pub fn validate(self) -> Result<()> {
        ensure!(
            !self.edits || self.automated,
            "Editing policy only applies to automated teams"
        );
        ensure!(
            self.manager.managed() && self.worker.managed(),
            "Teams support codex and claude"
        );
        ensure!(
            (1..=MAX_WORKERS).contains(&self.count),
            "Choose 1 to {MAX_WORKERS} workers"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    Interactive(Provider),
    Team(Setup),
}

#[derive(Clone, Debug)]
pub struct Member {
    pub pane: Id,
    pub number: usize,
    pub provider: Provider,
    pub title: String,
    pub session: Option<String>,
    pub phase: Phase,
    pub detail: String,
}

#[derive(Clone, Copy)]
pub struct Transfer {
    pub from: Id,
    pub to: Id,
    pub at: Instant,
}

pub struct Team {
    pub setup: Setup,
    pub directory: PathBuf,
    pub members: Vec<Member>,
    pub transfers: Vec<Transfer>,
    pub running: Option<smol::Task<()>>,
    pub generation: u64,
}

impl Team {
    pub fn new(setup: Setup, directory: &Path, first: Id) -> Result<Self> {
        setup.validate()?;
        setup.manager.require()?;
        setup.worker.require()?;
        ensure!(directory.is_dir(), "The project directory is unavailable");
        let members = (0..=setup.count)
            .map(|number| Member {
                pane: first + number as Id,
                number,
                provider: if number == 0 {
                    setup.manager
                } else {
                    setup.worker
                },
                title: if number == 0 {
                    "Manager".into()
                } else {
                    format!("Worker {number}")
                },
                phase: Phase::Idle,
                session: None,
                detail: String::new(),
            })
            .collect();
        Ok(Self {
            setup,
            directory: directory.to_owned(),
            members,
            running: None,
            transfers: vec![],
            generation: 0,
        })
    }

    pub fn manager(&self) -> Id {
        self.members[0].pane
    }

    pub fn member(&self, pane: Id) -> Option<&Member> {
        self.members.iter().find(|node| node.pane == pane)
    }

    pub fn job(&mut self, pane: Id, input: &str) -> Result<Job> {
        ensure!(
            self.setup.automated,
            "Type directly into the agent terminal"
        );
        ensure!(
            self.running.is_none(),
            "The team is working · stop it or wait for its reply"
        );
        ensure!(!input.trim().is_empty(), "Enter a message");
        if self.member(pane).is_none() {
            bail!("That thread has ended");
        }
        self.generation += 1;
        self.transfers.clear();
        Ok(Job {
            directory: self.directory.clone(),
            members: self.members.clone(),
            edits: self.setup.edits,
            to: pane,
            input: input.trim().to_owned(),
        })
    }
}
