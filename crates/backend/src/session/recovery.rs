//! Resume named sessions after an interruption. No saved shell commands,
//! terminal bytes, credentials, prompts, or pending messages are replayed.
use super::{Job, Session};
use crate::{
    agents::{Phase, Provider, Retry, Team},
    blueprint::Blueprint,
    layout::{Id, Layout},
    terminal::Size,
    worktree::state_dir,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

const MAX_CHECKPOINT: usize = 8 << 20;

#[derive(Serialize, Deserialize)]
struct Saved {
    name: String,
    layout: Blueprint,
    ids: Vec<Id>,
    #[serde(default)]
    notifications: bool,
    teams: Vec<Team>,
    #[serde(default)]
    pending: Vec<(Id, Retry)>,
    agents: Vec<(Id, Provider)>,
    #[serde(default)]
    conversations: Vec<(Id, String)>,
    parents: Vec<(Id, Id)>,
}

struct Writer {
    target: PathBuf,
    closed: bool,
}
pub(super) struct Checkpoint {
    writer: Arc<Mutex<Writer>>,
    last: Option<Vec<u8>>,
    pending: Option<smol::Task<Result<()>>>,
}

pub fn location(server: bool) -> Result<PathBuf> {
    Ok(state_dir()?.join("recovery").join(if server {
        "server".into()
    } else {
        crate::launch::scope()
    }))
}
fn path(server: bool, name: &str) -> Result<PathBuf> {
    let encoded: String = name.as_bytes().iter().map(|n| format!("{n:02x}")).collect();
    Ok(location(server)?.join(format!("{encoded}.json")))
}

pub fn recoverable(server: bool) -> Vec<String> {
    let Ok(dir) = location(server) else {
        return vec![];
    };
    let Ok(files) = fs::read_dir(dir) else {
        return vec![];
    };
    files
        .flatten()
        .filter_map(|file| {
            let data = crate::settings::read_bounded(&file.path(), MAX_CHECKPOINT).ok()?;
            let name = serde_json::from_str::<Saved>(&data).ok()?.name;
            crate::launch::validate_name(&name).ok()?;
            (path(server, &name).ok()? == file.path()).then_some(name)
        })
        .collect()
}

impl Writer {
    fn save(&self, data: &[u8]) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        let dir = self.target.parent().unwrap();
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(data)?;
        temp.as_file().sync_all()?;
        temp.persist(&self.target)?;
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
}
impl Session {
    /// A repeated task runner launch should not quietly discard a checkpoint
    /// or open a different team with more permissions than the user requested.
    pub fn resume_runner(&self, setup: crate::agents::Setup) -> Result<bool> {
        let file = path(false, &self.name)?;
        if !file.try_exists()? {
            return Ok(false);
        }
        let saved: Saved =
            serde_json::from_str(&crate::settings::read_bounded(&file, MAX_CHECKPOINT)?)?;
        // A fresh launch preference is never authority to trust a saved pane's cwd.
        let mut setup = setup;
        setup.auto_approve = false;
        let matches = saved.teams.len() == 1
            && saved.teams[0].setup == setup
            && saved.teams[0].directory == self.directory
            && saved.teams[0].members.len() == setup.members().len();
        ensure!(
            matches,
            "A different session is saved under this name. Resume with -s {} alone or choose a new session name.",
            self.name
        );
        Ok(true)
    }

    /// Start before the initial shells. The listener already owns the name.
    pub fn track(&mut self, server: bool, resume: bool) -> Result<bool> {
        let target = path(server, &self.name)?;
        let restored = if resume && target.try_exists()? {
            self.restore_checkpoint(&target)?;
            true
        } else {
            false
        };
        self.checkpoint = Some(Checkpoint {
            writer: Arc::new(Mutex::new(Writer {
                target,
                closed: false,
            })),
            last: None,
            pending: None,
        });
        self.start_automation();
        self.later(Duration::from_millis(250), Job::Checkpoint);
        Ok(restored)
    }

    /// An explicit project pin keeps the final layout even after Quit.
    pub fn save_project(&mut self) -> Result<()> {
        let data = self.snapshot()?;
        let checkpoint = self
            .checkpoint
            .as_ref()
            .context("No local session to save")?;
        let mut writer = checkpoint.writer.lock().unwrap();
        writer.save(&data)?;
        writer.closed = true;
        Ok(())
    }

    pub fn forget_checkpoint(&mut self) {
        if let Some(c) = self.checkpoint.take() {
            let mut w = c.writer.lock().unwrap();
            w.closed = true;
            let _ = fs::remove_file(&w.target);
        }
    }

    pub(super) fn checkpoint(&mut self) {
        if self.checkpoint.is_none() || self.terms.is_empty() {
            return;
        }
        self.later(Duration::from_secs(1), Job::Checkpoint);
        self.reload_rules();
        self.save_progress();
    }

    pub(super) fn save_progress(&mut self) {
        if self.checkpoint.is_none() || self.terms.is_empty() {
            return;
        }
        let c = self.checkpoint.as_mut().unwrap();
        if c.pending.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        if let Some(task) = c.pending.take()
            && let Err(e) = smol::block_on(task)
        {
            self.alert = Some(format!("Session recovery unavailable · {e}"));
            c.last = None;
            self.changed();
        }
        let data = match self.snapshot() {
            Ok(data) => data,
            Err(e) => {
                let msg = format!("Cannot save session · {e}");
                if self.alert.as_ref() != Some(&msg) {
                    self.alert = Some(msg);
                    self.changed();
                }
                return;
            }
        };
        let c = self.checkpoint.as_mut().unwrap();
        if c.last.as_ref() == Some(&data) {
            return;
        }
        c.last = Some(data.clone());
        let writer = c.writer.clone();
        c.pending = Some(smol::spawn(async move {
            smol::unblock(move || writer.lock().unwrap().save(&data)).await
        }));
    }

    fn snapshot(&self) -> Result<Vec<u8>> {
        let ids = self.layout.all();
        let mut teams: Vec<_> = self.teams.iter().map(Team::shown).collect();
        for t in &mut teams {
            t.setup.auto_approve = false;
            t.transfers.clear();
            t.collaboration = Default::default();
            t.board.notes.clear();
            t.board.allow_hire = false;
            t.running = None;
            for m in &mut t.members {
                if t.setup.automated {
                    if m.phase.active() {
                        m.phase = Phase::Stopped;
                        m.detail = "Interrupted · ready to resume".into();
                    }
                    continue;
                }
                m.report.clear();
                m.detail.clear();
                m.phase = Phase::Idle;
            }
        }
        let agents = ids
            .iter()
            .filter_map(|id| Some((*id, self.terms.get(id)?.launched_cli?)))
            .collect();
        let parents = ids
            .iter()
            .filter_map(|id| Some((*id, *self.agent_parents.get(id)?)))
            .collect();
        let layout = Blueprint::capture(&self.layout, |id| self.terms[&id].cwd.clone())?;
        let data = serde_json::to_vec(&Saved {
            name: self.name.clone(),
            ids: ids.clone(),
            notifications: self.notifications,
            layout,
            agents,
            conversations: ids
                .iter()
                .filter_map(|id| Some((*id, self.terms.get(id)?.conversation.clone()?)))
                .collect(),
            parents,
            teams,
            pending: self
                .teams
                .iter()
                .filter_map(|t| Some((t.manager(), t.retry.clone()?)))
                .collect(),
        })?;
        ensure!(data.len() <= MAX_CHECKPOINT, "Checkpoint too large");
        Ok(data)
    }

    fn restore_checkpoint(&mut self, file: &Path) -> Result<()> {
        let saved: Saved =
            serde_json::from_str(&crate::settings::read_bounded(file, MAX_CHECKPOINT)?)
                .context("Unreadable session checkpoint")?;
        let Saved {
            name,
            layout,
            ids,
            notifications,
            mut teams,
            pending,
            agents,
            conversations,
            parents,
        } = saved;
        let ids_set: HashSet<_> = ids.iter().copied().collect();
        ensure!(
            name == self.name
                && ids_set.len() == ids.len()
                && ids.len() == layout.count()
                && ids.iter().all(|id| *id > 0 && *id < u32::MAX as Id),
            "Invalid recovered panes"
        );
        let mut next = Layout::default();
        let mut ordered = ids.iter();
        let mut dirs = HashMap::new();
        layout.validate()?;
        layout
            .append(&mut next, |dir| {
                let id = *ordered.next().context("Missing saved pane")?;
                dirs.insert(id, dir.to_owned());
                Ok(id)
            })
            .context("A saved project folder is missing. Restore it or use acid recovery forget")?;
        let mut seen = HashSet::new();
        for team in &mut teams {
            team.setup.auto_approve = false;
            team.setup.validate()?;
            team.board.allow_hire = false;
            team.board.awaiting_approval = false;
            team.load_notes();
            team.board.limits.validate()?;
            let mut numbers = HashSet::new();
            ensure!(
                team.members.iter().all(|m| numbers.insert(m.number)),
                "Duplicate team member"
            );
            ensure!(
                team.members.first().is_some_and(|m| m.number == 0)
                    && team
                        .members
                        .iter()
                        .all(|m| ids_set.contains(&m.pane) && seen.insert(m.pane)),
                "Invalid saved team"
            );
        }
        for (manager, retry) in pending {
            let team = teams
                .iter_mut()
                .find(|t| t.setup.automated && t.manager() == manager)
                .context("Missing task owner")?;
            if retry.check(&team.members).is_ok() {
                team.board.awaiting_approval = retry.pending();
                team.retry = Some(retry);
                team.board.can_retry = true;
                if team.board.awaiting_approval {
                    team.members[0].phase = Phase::Blocked;
                    team.members[0].detail = format!("Review plan · /approve {}", team.generation);
                } else {
                    team.members[0].phase = Phase::Incomplete;
                    team.members[0].detail = "Unfinished work · /retry to resume".into();
                }
            } else {
                team.board.can_retry = false;
            }
        }
        let agents: HashMap<_, _> = agents.into_iter().collect();
        crate::resources::batch(ids.len())?;
        let mut terms = HashMap::new();
        for &id in &ids {
            let dir = dirs.remove(&id).unwrap();
            let mut term = self.spawn(id, dir, &[], Size::default())?;
            let team = teams.iter().find(|team| team.member(id).is_some());
            // Older managed checkpoints predate native terminals and have
            // no launched_cli field for their members. Never replay a brief.
            let managed = team.filter(|t| t.setup.automated);
            let provider = managed
                .and_then(|t| t.member(id))
                .map(|m| m.provider)
                .or_else(|| agents.get(&id).copied());
            if let Some(p) = provider.filter(|p| p.executable().is_some()) {
                let linked = team.is_some() || parents.iter().any(|(child, _)| *child == id);
                let command = if linked {
                    self.join_command(id, p, team, &mut term)
                } else {
                    p.command().into()
                };
                term.conversation = conversations
                    .iter()
                    .find(|(pane, _)| *pane == id)
                    .map(|(_, id)| id.clone())
                    .filter(|s| crate::terminal::valid_conversation(s));
                // The picker keeps adjacent Codex workers in the same folder from
                // silently resuming one another's thread. Never guess with --last.
                let command = if p == Provider::Codex && managed.is_none() {
                    if command.contains(" join codex") {
                        format!("{command} --pick-session")
                    } else {
                        format!("{command} resume")
                    }
                } else {
                    command
                };
                term.queue_cli(p, command);
            }
            term.configure(self.settings.terminal_options());
            terms.insert(id, term);
        }
        self.next_id = *ids.iter().max().unwrap() + 1;
        self.layout = next;
        self.terms = terms;
        self.teams = teams;
        self.notifications = notifications;
        self.agent_parents = parents
            .into_iter()
            .filter(|(a, b)| a > b && ids_set.contains(a) && ids_set.contains(b))
            .collect();
        for id in ids {
            let _ = self.sender.try_send(id);
        }
        Ok(())
    }
}

pub fn forget(server: bool, name: &str) -> Result<()> {
    crate::launch::validate_name(name)?;
    let active = if server {
        crate::launch::server_sessions()?
    } else {
        crate::launch::sessions()?
    };
    ensure!(
        !active.iter().any(|n| n == name),
        "End the running session first"
    );
    Ok(fs::remove_file(path(server, name)?)?)
}
