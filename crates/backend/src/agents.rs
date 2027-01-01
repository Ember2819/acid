//! Local agent sessions. Interactive tabs run the unmodified CLI in a PTY.
//! Managed threads use typed CLI events, never another terminal's input,
//! selection, screen, or scrollback.
mod collaboration;
pub use collaboration::Collaboration;
pub mod mail;
mod project;
pub use project::{Board, Limits, Task};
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

pub(crate) use workflow::Retry;
pub use workflow::{Event, Job, Phase, Tone, run};

// The launcher, command parser and saved sessions share this order.
macro_rules! providers {
    ($($id:ident => ($command:literal, $label:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "lowercase")]
        pub enum Provider { $($id),+ }

        impl Provider {
            pub const ALL: [Self; [$($command),+].len()] = [$(Self::$id),+];
            pub fn command(self) -> &'static str {
                match self { $(Self::$id => $command),+ }
            }
            pub fn label(self) -> &'static str {
                match self { $(Self::$id => $label),+ }
            }
        }
    };
}

providers! {
    Codex => ("codex", "Codex"),
    Claude => ("claude", "Claude Code"),
    OpenCode => ("opencode", "OpenCode"),
    Copilot => ("copilot", "Copilot"),
    Pi => ("pi", "Pi"),
    Antigravity => ("agy", "Antigravity"),
    Grok => ("grok", "Grok Build"),
    Droid => ("droid", "Factory Droid"),
}

impl Provider {
    /// By the name of its process or the one it reports to the terminal.
    pub fn from_app(name: &str) -> Option<Self> {
        match name {
            "claude-code" => Some(Self::Claude),
            "antigravity" => Some(Self::Antigravity),
            _ => Self::ALL.into_iter().find(|p| p.command() == name),
        }
    }

    pub fn managed(self) -> bool {
        matches!(self, Self::Codex | Self::Claude)
    }

    // Resolve from the app's PATH, including the user's account wrappers.
    // Never discover an executable by looking in a project's working directory.
    pub fn executable(self) -> Option<PathBuf> {
        self.find(&std::env::var_os("PATH")?)
    }

    fn find(self, path: &std::ffi::OsStr) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        std::env::split_paths(path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(self.command()))
            .find(|p| {
                p.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
    }

    /// Those that can be started on this computer.
    pub fn installed() -> Vec<Self> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        Self::ALL
            .into_iter()
            .filter(|p| p.find(&path).is_some())
            .collect()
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
        Self::from_app(&value.to_ascii_lowercase()).ok_or_else(|| {
            anyhow::anyhow!(
                "Choose an agent from {}",
                Self::ALL.map(Self::command).join(", ")
            )
        })
    }
}

pub const MAX_WORKERS: usize = 4;
pub const MESSAGE_LIMIT: usize = 16_384;

/// A manager and its workers. Each one can use a different CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub manager: Provider,
    /// Only the first `count` take part. The rest remember an earlier choice.
    crew: [Provider; MAX_WORKERS],
    count: usize,
    pub automated: bool,
    pub edits: bool,
    pub worktrees: bool,
    /// Explicit consent for this team's Codex worker directories, never for tools.
    #[serde(default)]
    pub auto_approve: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self::new(Provider::Codex, &[Provider::Codex; 2])
    }
}

impl Setup {
    /// More than `MAX_WORKERS` workers do not fit and are left out.
    pub fn new(manager: Provider, workers: &[Provider]) -> Self {
        let last = workers.last().copied().unwrap_or(manager);
        Self {
            manager,
            crew: std::array::from_fn(|i| workers.get(i).copied().unwrap_or(last)),
            count: workers.len().clamp(1, MAX_WORKERS),
            automated: false,
            edits: false,
            worktrees: false,
            auto_approve: false,
        }
    }

    pub fn workers(&self) -> &[Provider] {
        &self.crew[..self.count]
    }

    /// The manager is number 0.
    pub fn member(&self, number: usize) -> Provider {
        match number {
            0 => self.manager,
            n => self.crew[n - 1],
        }
    }

    pub fn assign(&mut self, number: usize, provider: Provider) {
        match number {
            0 => self.manager = provider,
            n => self.crew[n - 1] = provider,
        }
        self.settle();
    }

    /// A new worker uses the same CLI as the one before it.
    pub fn add_worker(&mut self) -> bool {
        if self.count == MAX_WORKERS {
            return false;
        }
        self.crew[self.count] = self.crew[self.count - 1];
        self.count += 1;
        true
    }

    /// The first worker always stays.
    pub fn remove_worker(&mut self, number: usize) -> bool {
        if self.count == 1 || !(1..=self.count).contains(&number) {
            return false;
        }
        self.crew[number - 1..].rotate_left(1);
        self.count -= 1;
        self.settle();
        true
    }

    pub fn members(&self) -> impl ExactSizeIterator<Item = Provider> {
        (0..self.count + 1).map(|n| self.member(n))
    }

    /// The task runner reads the output of these two.
    pub fn can_automate(&self) -> bool {
        self.members().all(Provider::managed)
    }

    pub fn has_codex_workers(&self) -> bool {
        self.workers().contains(&Provider::Codex)
    }

    fn settle(&mut self) {
        if !self.has_codex_workers() {
            self.auto_approve = false;
        }
        if !self.can_automate() {
            self.automated = false;
            self.edits = false;
        }
    }

    pub fn validate(self) -> Result<()> {
        ensure!(
            (1..=MAX_WORKERS).contains(&self.count),
            "Invalid worker count"
        );
        ensure!(
            !self.edits || self.automated,
            "Editing policy only applies to automated teams"
        );
        ensure!(
            !self.automated || self.can_automate(),
            "Automated teams support codex and claude"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Start {
    Interactive(Provider),
    Team(Setup),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Member {
    pub pane: Id,
    pub number: usize,
    pub provider: Provider,
    pub title: String,
    pub session: Option<String>,
    pub phase: Phase,
    pub detail: String,
    pub checkout: Option<crate::worktree::Checkout>,
    pub report: String,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

impl Member {
    pub fn new(pane: Id, number: usize, provider: Provider) -> Self {
        Self {
            pane,
            number,
            provider,
            title: match number {
                0 => "Manager".into(),
                n => format!("Worker {n}"),
            },
            phase: Phase::Idle,
            session: None,
            detail: String::new(),
            checkout: None,
            report: String::new(),
            tokens: 0,
            cost_usd: None,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Transfer {
    pub to: Id,
    #[serde(with = "crate::remote::moment")]
    pub at: Instant,
}

/// The task runner of a team at work. `None` if that is in another process.
pub struct Run(Option<smol::Task<()>>);

impl Run {
    pub fn here(task: smol::Task<()>) -> Self {
        Self(Some(task))
    }

    pub async fn cancel(self) {
        if let Some(task) = self.0 {
            task.cancel().await;
        }
    }
}

/// Only whether there is one.
mod running {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(run: &Option<Run>, out: S) -> Result<S::Ok, S::Error> {
        run.is_some().serialize(out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Run>, D::Error> {
        Ok(bool::deserialize(input)?.then_some(Run(None)))
    }
}

#[derive(Serialize, Deserialize)]
pub struct Team {
    pub setup: Setup,
    #[serde(with = "crate::remote::path")]
    pub directory: PathBuf,
    pub members: Vec<Member>,
    pub transfers: Vec<Transfer>,
    #[serde(with = "running")]
    pub running: Option<Run>,
    pub generation: u64,
    #[serde(default)]
    pub board: Board,
    #[serde(default)]
    pub collaboration: Collaboration,
    #[serde(skip)]
    pub(crate) retry: Option<workflow::Retry>,
}

impl Team {
    pub fn new(setup: Setup, directory: &Path, first: Id) -> Result<Self> {
        setup.validate()?;
        for provider in setup.members() {
            provider.require()?;
        }
        ensure!(directory.is_dir(), "The project directory is unavailable");
        let members = setup
            .members()
            .enumerate()
            .map(|(number, provider)| Member::new(first + number as Id, number, provider))
            .collect();
        Ok(Self {
            setup,
            directory: directory.to_owned(),
            members,
            running: None,
            transfers: vec![],
            generation: 0,
            board: Board::default(),
            collaboration: Collaboration::default(),
            retry: None,
        })
    }

    /// A copy for a window in another process.
    pub fn shown(&self) -> Self {
        Self {
            setup: self.setup,
            directory: self.directory.clone(),
            members: self.members.clone(),
            transfers: self.transfers.clone(),
            running: self.running.is_some().then_some(Run(None)),
            generation: self.generation,
            board: self.board.clone(),
            collaboration: self.collaboration.clone(),
            retry: None,
        }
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
        let approve = input
            .strip_prefix("/approve ")
            .and_then(|n| n.parse::<u64>().ok());
        let manager = pane == self.manager();
        let cmd = input.split_whitespace().next();
        if cmd == Some("/approve") {
            ensure!(
                manager && self.board.awaiting_approval && approve == Some(self.generation),
                "Review the current plan before approving it"
            );
        } else {
            ensure!(
                !self.board.awaiting_approval,
                "Approve or discard the pending plan first"
            );
        }
        if cmd == Some("/plan") {
            ensure!(
                manager && input.starts_with("/plan ") && input.len() > 6,
                "Enter a goal after /plan"
            );
        }
        let retrying = manager && (cmd == Some("/retry") || approve.is_some());
        let notes = project::notes(&self.directory, None)?;
        let retry = if retrying {
            let retry = self
                .retry
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("No unfinished assignments to retry"))?;
            retry.check(&self.members)?;
            let mut retry = retry.clone();
            if approve.is_some() {
                ensure!(retry.pending(), "No pending plan");
                retry.preview = false;
                self.board.awaiting_approval = false;
                self.retry = Some(retry.clone());
            }
            Some(retry)
        } else {
            None
        };
        self.board.notes = notes.clone();
        let initial_turns = if approve.is_some() {
            self.board.turns
        } else {
            0
        };
        self.board.turns = initial_turns;
        if !retrying {
            for member in &mut self.members {
                if manager || member.pane == pane {
                    member.tokens = 0;
                    member.cost_usd = None;
                }
            }
        }
        if pane == self.manager() {
            if !retrying {
                self.board.begin(&self.members);
                self.retry = Some(Retry::new(input.trim()));
                for node in self.members.iter_mut().skip(1) {
                    node.detail.clear();
                    node.report.clear();
                    node.phase = Phase::Idle;
                }
            }
            self.board.can_retry = false;
            self.members[0].report.clear();
        }
        self.generation += 1;
        self.transfers.clear();
        Ok(Job {
            initial_turns,
            retry,
            notes,
            limits: self.board.limits,
            directory: self.directory.clone(),
            members: self.members.clone(),
            edits: self.setup.edits,
            to: pane,
            input: input.trim().to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Provider::{Claude, Codex, OpenCode, Pi};

    #[test]
    fn every_member_can_use_its_own_cli() {
        let mut team = Setup::new(OpenCode, &[Codex, Claude]);
        assert_eq!(
            team.members().collect::<Vec<_>>(),
            [OpenCode, Codex, Claude]
        );
        assert!(team.add_worker());
        team.assign(3, Pi);
        assert_eq!(team.workers(), [Codex, Claude, Pi]);
        assert!(team.remove_worker(1));
        assert_eq!(team.workers(), [Claude, Pi]);
        assert!(team.remove_worker(2) && !team.remove_worker(1));
        assert_eq!(team.workers(), [Claude]);
        for _ in 1..MAX_WORKERS {
            assert!(team.add_worker());
        }
        assert!(!team.add_worker());
    }

    #[test]
    fn the_task_runner_is_only_offered_to_clis_it_understands() {
        let mut team = Setup {
            automated: true,
            edits: true,
            ..Setup::default()
        };
        assert!(team.validate().is_ok());
        team.assign(1, OpenCode);
        assert!(!team.automated && !team.edits);
        team.automated = true;
        assert!(team.validate().is_err());
    }
}
