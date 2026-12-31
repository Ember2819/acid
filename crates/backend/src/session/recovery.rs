//! Resume named sessions after an interruption. No saved shell commands,
//! terminal bytes, credentials, prompts, or pending messages are replayed.
use super::{Job, Session};
use crate::{
    agents::{Phase, Provider, Team, Tone},
    blueprint::Blueprint,
    layout::{Id, Layout},
    terminal::{Size, Terminal},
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

#[derive(Serialize, Deserialize)]
struct Saved {
    name: String,
    layout: Blueprint,
    ids: Vec<Id>,
    teams: Vec<Team>,
    agents: Vec<(Id, Provider)>,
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
            let data = crate::settings::read_document(&file.path()).ok()?;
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
            t.transfers.clear();
            t.running = None;
            for m in &mut t.members {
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
            ids,
            layout,
            agents,
            parents,
            teams,
        })?;
        ensure!(
            data.len() <= crate::settings::MAX_DOCUMENT,
            "Checkpoint too large"
        );
        Ok(data)
    }

    fn restore_checkpoint(&mut self, file: &Path) -> Result<()> {
        let saved: Saved = serde_json::from_str(&crate::settings::read_document(file)?)
            .context("Unreadable session checkpoint")?;
        let Saved {
            name,
            layout,
            ids,
            teams,
            agents,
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
            .context(
                "A saved project folder is missing. Restore it or use multi-term recovery forget",
            )?;
        let mut seen = HashSet::new();
        for team in &teams {
            team.setup.validate()?;
            ensure!(
                team.members.first().is_some_and(|m| m.number == 0)
                    && team
                        .members
                        .iter()
                        .all(|m| ids_set.contains(&m.pane) && seen.insert(m.pane)),
                "Invalid saved team"
            );
        }
        let agents: HashMap<_, _> = agents.into_iter().collect();
        crate::resources::batch(ids.len())?;
        let mut terms = HashMap::new();
        for &id in &ids {
            let dir = dirs.remove(&id).unwrap();
            let mut term = if let Some(m) = teams
                .iter()
                .filter(|t| t.setup.automated)
                .find_map(|t| t.member(id))
            {
                let mut t =
                    Terminal::transcript(id, dir, Size::default(), self.theme, self.sender.clone());
                t.title = m.title.clone();
                t.process = m.provider.label().into();
                t.append_message(Tone::Heading, &m.title);
                t.append_message(
                    Tone::Note,
                    if m.session.is_some() {
                        "Conversation restored. Send a message to resume."
                    } else {
                        "Workspace restored. Ready for a new task."
                    },
                );
                t
            } else {
                let mut t = self.spawn(id, dir, &[], Size::default())?;
                if let Some(&p) = agents.get(&id)
                    && p.executable().is_some()
                {
                    let linked =
                        seen.contains(&id) || parents.iter().any(|(child, _)| *child == id);
                    t.queue_cli(
                        p,
                        if linked {
                            self.join_command(p)
                        } else {
                            p.command().into()
                        },
                    );
                }
                t
            };
            term.configure(self.settings.terminal_options());
            terms.insert(id, term);
        }
        self.next_id = *ids.iter().max().unwrap() + 1;
        self.layout = next;
        self.terms = terms;
        self.teams = teams;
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
