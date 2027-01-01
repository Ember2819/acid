//! A window gets the run summary. Only the host holds resumable instructions.
//! Project notes are user-authored and keyed by canonical project directory.
use super::{Member, Team};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{fs, os::unix::fs::DirBuilderExt, path::Path};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Limits {
    pub turns: u32,
    pub rounds: u32,
    pub retries: u32,
    pub minutes: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            turns: 16,
            rounds: 3,
            retries: 1,
            minutes: 30,
        }
    }
}

impl Limits {
    pub(crate) fn validate(self) -> Result<()> {
        ensure!(
            (2..=48).contains(&self.turns)
                && self.rounds <= 6
                && self.retries <= 2
                && (1..=120).contains(&self.minutes),
            "Choose 2–48 turns, 0–6 rounds, 0–2 retries and 1–120 minutes"
        );
        Ok(())
    }

    fn update(&mut self, args: &str) -> Result<String> {
        let mut next = *self;
        for pair in args.split_whitespace() {
            let (key, value) = pair
                .split_once('=')
                .context("Try /limits turns=16 rounds=3 retries=1 minutes=30")?;
            let value = value.parse().context("Limits must be whole numbers")?;
            match key {
                "turns" => next.turns = value,
                "rounds" => next.rounds = value,
                "minutes" => next.minutes = value,
                "retries" => next.retries = value,
                _ => bail!("Choose turns, rounds, retries or minutes"),
            }
        }
        next.validate()?;
        *self = next;
        Ok(format!(
            "{} calls per request · {} peer rounds · {} read-only retries · {} min per call",
            self.turns, self.rounds, self.retries, self.minutes
        ))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub worker: usize,
    #[serde(default)]
    pub title: String,
    pub brief: String,
    pub needs: Vec<usize>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Board {
    pub plan: String,
    pub tasks: Vec<Task>,
    pub turns: u32,
    pub round: u32,
    pub limits: Limits,
    pub can_retry: bool,
    #[serde(default)]
    pub awaiting_approval: bool,
    #[serde(default)]
    pub allow_hire: bool,
    pub notes: String,
    pub past: Vec<String>,
    pub queue: Vec<String>,
}

impl Board {
    pub(super) fn begin(&mut self, members: &[Member]) {
        if !self.tasks.is_empty() {
            let mut line = format!("{} · {}", members[0].phase.label(), self.plan);
            for m in members
                .iter()
                .skip(1)
                .filter(|m| self.tasks.iter().any(|t| t.worker == m.number))
            {
                line.push_str(&format!(
                    "\n  {} · {}   {}",
                    m.title,
                    m.phase.label(),
                    m.report
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(180)
                        .collect::<String>()
                ));
            }
            self.past.insert(0, line);
            self.past.truncate(8);
        }
        self.awaiting_approval = false;
        self.plan.clear();
        self.tasks.clear();
        self.round = 0;
    }
}

pub(super) fn notes(project: &Path, update: Option<&str>) -> Result<String> {
    let dir = crate::worktree::state_dir()?.join("projects");
    let file = dir.join("notes.sqlite3");
    if update.is_none() && !file.try_exists()? {
        return Ok(String::new());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let key = project.canonicalize()?;
    let key = key.as_os_str().as_encoded_bytes();
    let mut db = Connection::open(file)?;
    db.busy_timeout(std::time::Duration::from_millis(150))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS notes(project BLOB PRIMARY KEY, text TEXT NOT NULL)",
    )?;
    let tx = db.transaction_with_behavior(if update.is_some() {
        rusqlite::TransactionBehavior::Immediate
    } else {
        rusqlite::TransactionBehavior::Deferred
    })?;
    let mut text: String = tx
        .query_row("SELECT text FROM notes WHERE project = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or_default();
    if let Some(value) = update {
        if value.is_empty() {
            tx.execute("DELETE FROM notes WHERE project = ?1", [key])?;
            text.clear();
        } else {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(value);
            ensure!(
                text.len() <= 4096,
                "Project notes are full (4 KiB). Review /memory before /forget."
            );
            tx.execute(
                "INSERT OR REPLACE INTO notes VALUES (?1, ?2)",
                rusqlite::params![key, text],
            )?;
        }
    }
    tx.commit()?;
    Ok(text)
}

impl Team {
    pub(crate) fn load_notes(&mut self) {
        self.board.notes = notes(&self.directory, None).unwrap_or_default();
    }

    /// Local commands never call a model, including when used over a remote link.
    pub(crate) fn command(&mut self, input: &str) -> Result<Option<String>> {
        let (cmd, tail) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
        let tail = tail.trim();
        let answer = match cmd {
            "/discard" => {
                ensure!(tail.is_empty(), "Use /discard without arguments");
                ensure!(self.running.is_none() && self.retry.is_some(), "No stopped or pending plan");
                self.retry = None;
                self.board.can_retry = false;
                self.board.awaiting_approval = false;
                self.board.tasks.clear();
                self.board.plan.clear();
                self.members[0].phase = super::Phase::Idle;
                self.members[0].detail.clear();
                self.members[0].report.clear();
                "Plan discarded. Worker files are unchanged.".into()
            }
            "/queue" | "/unqueue" => {
                let queue = &mut self.board.queue;
                if cmd == "/unqueue" {
                    let n: usize = tail.parse().context("Use /unqueue followed by an item number")?;
                    ensure!((1..=queue.len()).contains(&n), "No queued item with that number");
                    queue.remove(n-1);
                } else if !tail.is_empty() {
                    ensure!(!tail.starts_with('/'), "Queue a project brief instead of a command");
                    ensure!(queue.len() < 8 && tail.len() <= 4096, "Queue up to eight briefs, 4 KiB each");
                    queue.push(tail.to_owned());
                }
                if queue.is_empty() { "No queued work.".into() } else {
                    let list = queue.iter().enumerate().map(|(i,v)| format!("{}. {v}",i+1)).collect::<Vec<_>>().join("\n");
                    format!("Queued · /next to start the first brief\n{list}")
                }
            }
            "/limits" => {
                ensure!(self.running.is_none(), "Wait for this run before changing its limits");
                self.board.limits.update(tail)?
            }
            "/remember" | "/memory" | "/forget" => {
                let change = match cmd {
                    "/remember" => { ensure!(!tail.is_empty(), "Use /remember followed by a project note"); Some(tail) }
                    "/forget" => { ensure!(tail == "all", "Use /forget all to clear this project's notes"); Some("") }
                    _ => None,
                };
                self.board.notes = notes(&self.directory, change)?;
                if self.board.notes.is_empty() { "No saved project notes.".into() }
                else { format!("Project notes · shared on the next request\n{}", self.board.notes) }
            }
            "/history" => {
                if self.board.past.is_empty() { "No earlier plans in this team.".into() }
                else { self.board.past.join("\n\n") }
            }
            "/help" if !self.setup.automated => "Message the manager directly or use /remember TEXT, /memory or /forget all for project notes. Use /hire on or /hire off for one additional worker.".into(),
            "/help" => "Task runner\n/plan TEXT   Preview a plan before dispatch\n/approve NUMBER   Start the reviewed plan   ·   /discard   Drop it\n/queue TEXT   Save a brief   ·   /next   Start it   ·   /unqueue N   Remove it\n/retry [answer]   Resume unfinished work\n/history   Earlier plans and results\n/remember TEXT   Save context for this project\n/memory   Read notes   ·   /forget all   Clear notes\n/limits turns=16 rounds=3 retries=1 minutes=30   Set team limits".into(),
            _ => return Ok(None),
        };
        Ok(Some(answer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits_are_bounded_and_atomic() {
        let mut l = Limits::default();
        assert!(l.update("turns=8 retries=3").is_err());
        assert_eq!(l.turns, 16);
        assert!(l.update("turns=8 retries=0 minutes=1 rounds=0").is_ok());
        assert_eq!((l.turns, l.rounds, l.minutes, l.retries), (8, 0, 1, 0));
        assert!(l.update("minutes=0").is_err());
    }
}
