//! Event hooks belong to the session host. Nothing from a terminal is
//! interpreted as a command. Hook programs and filters come from user config.
use super::Session;
use crate::{
    agents::{Phase, mail::Stage},
    layout::Id,
    settings,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Instant, SystemTime},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Blocked,
    Failed,
    Reported,
    Complete,
    Working,
    #[default]
    Idle,
}
impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Blocked => "Needs you",
            Self::Failed => "Failed",
            Self::Reported => "Reported",
            Self::Complete => "Complete",
            Self::Working => "Working",
            Self::Idle => "Ready",
        }
    }
    pub fn priority(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Item {
    pub id: Id,
    pub title: String,
    pub project: String,
    pub task: String,
    pub status: Status,
    pub label: String,
    pub seconds: u64,
    pub isolated: bool,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    event: Trigger,
    session: Option<String>,
    run: Vec<String>,
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Trigger {
    Blocked,
    Failed,
    Reported,
    Complete,
    Working,
    CommandSucceeded,
    CommandFailed,
    Restored,
}
impl Trigger {
    fn key(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Failed => "failed",
            Self::Reported => "reported",
            Self::Complete => "complete",
            Self::Working => "working",
            Self::CommandSucceeded => "command_succeeded",
            Self::CommandFailed => "command_failed",
            Self::Restored => "restored",
        }
    }
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    on: Vec<Rule>,
}
fn file() -> PathBuf {
    settings::config_dir().join("automations.toml")
}
fn read(path: &Path) -> Result<Config> {
    if !path.try_exists()? {
        return Ok(Config::default());
    }
    let rules: Config = toml::from_str(&settings::read_document(path)?)?;
    for rule in &rules.on {
        ensure!(
            rule.run.first().is_some_and(|s| Path::new(s).is_absolute()),
            "Each automation must start with an absolute executable path"
        );
    }
    Ok(rules)
}
pub fn validate() -> Result<usize> {
    Ok(read(&file())?.on.len())
}

struct Change {
    event: Trigger,
    session: String,
    id: Id,
    cwd: PathBuf,
    status: Option<i32>,
    run: Vec<String>,
}
impl Change {
    fn execute(self) -> Result<()> {
        let mut cmd = Command::new(&self.run[0]);
        cmd.args(&self.run[1..])
            .current_dir(&self.cwd)
            .env("MULTI_TERM_EVENT", self.event.key())
            .env("MULTI_TERM_SESSION", &self.session)
            .env(crate::control::PANE, self.id.to_string())
            .env(
                "MULTI_TERM_EXIT_CODE",
                self.status.map(|s| s.to_string()).unwrap_or_default(),
            );
        if let Some(address) = crate::control::address() {
            cmd.env(crate::control::SOCKET, address);
        }
        let status = crate::process::run(cmd, 60, false)
            .context("Could not launch automation")?
            .status;
        ensure!(
            status.success(),
            "{} hook failed ({status})",
            self.event.key()
        );
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Monitor {
    changes: HashMap<Id, (Status, Instant, u64)>,
    rules: Config,
    version: Option<SystemTime>,
    queue: Option<async_channel::Sender<Change>>,
}

impl Session {
    pub(super) fn start_automation(&mut self) {
        let (tx, rx) = async_channel::bounded::<Change>(32);
        self.monitor.queue = Some(tx);
        let wakes = self.wakes.clone();
        smol::spawn(async move {
            while let Ok(job) = rx.recv().await {
                if let Err(error) = smol::unblock(move || job.execute()).await {
                    let _ = wakes.send(super::Wake::Warning(error.to_string())).await;
                }
            }
        })
        .detach();
        self.reload_rules();
        if !self.terms.is_empty() {
            self.hook(self.layout.focused(), Trigger::Restored, None);
        }
    }
    pub(super) fn reload_rules(&mut self) {
        let path = file();
        let version = fs::metadata(&path).and_then(|m| m.modified()).ok();
        if version != self.monitor.version {
            self.monitor.version = version;
            match read(&path) {
                Ok(rules) => self.monitor.rules = rules,
                Err(e) => {
                    self.monitor.rules = Config::default();
                    self.alert = Some(format!("automations.toml · {e}"));
                    self.changed();
                }
            }
        }
    }

    fn hook(&mut self, id: Id, event: Trigger, status: Option<i32>) {
        let Some(sender) = &self.monitor.queue else {
            return;
        };
        for rule in &self.monitor.rules.on {
            if rule.event != event || rule.session.as_ref().is_some_and(|s| s != &self.name) {
                continue;
            }
            if sender
                .try_send(Change {
                    session: self.name.clone(),
                    id,
                    event,
                    status,
                    cwd: self.terms[&id].cwd.clone(),
                    run: rule.run.clone(),
                })
                .is_err()
            {
                self.alert = Some("Automation queue full".into());
            }
        }
    }

    fn status(&self, id: Id) -> Status {
        use crate::activity::Mark;
        let term = &self.terms[&id];
        let phase = self.batch_status(id).map(|m| m.phase);
        let stage = self.task(id).map(|t| t.stage);
        let mark = term.activity.mark();
        if phase == Some(Phase::Blocked) || term.program.blocked() || term.refuses() {
            Status::Blocked
        } else if mark == Mark::Failed
            || matches!(
                phase,
                Some(Phase::Failed | Phase::Skipped | Phase::Incomplete)
            )
            || term.program.state == Some(alacritty_terminal::term::State::Error)
        {
            Status::Failed
        } else if term.program.working() || phase.is_some_and(Phase::active) {
            Status::Working
        } else if matches!(stage, Some(Stage::Silent | Stage::Failed)) {
            Status::Failed
        } else if stage == Some(Stage::Reported) {
            Status::Reported
        } else if phase == Some(Phase::Done)
            || mark == Mark::Ready
            || term.program.state == Some(alacritty_terminal::term::State::Done)
        {
            Status::Complete
        } else if mark == Mark::Running || stage.is_some_and(Stage::open) {
            Status::Working
        } else {
            Status::Idle
        }
    }
    pub(super) fn update_activity(&mut self) {
        if self.monitor.queue.is_none() {
            return;
        }
        self.monitor
            .changes
            .retain(|id, _| self.terms.contains_key(id));
        for id in self.layout.all() {
            let status = self.status(id);
            let (sequence, code) = self.terms[&id].activity.completion();
            let previous =
                self.monitor
                    .changes
                    .entry(id)
                    .or_insert((Status::Idle, Instant::now(), 0));
            let changed = previous.0 != status;
            let finished = sequence > previous.2;
            previous.2 = sequence;
            if changed {
                previous.0 = status;
                previous.1 = Instant::now();
                let event = match status {
                    Status::Idle => None,
                    Status::Failed => Some(Trigger::Failed),
                    Status::Blocked => Some(Trigger::Blocked),
                    Status::Complete => Some(Trigger::Complete),
                    Status::Reported => Some(Trigger::Reported),
                    Status::Working => Some(Trigger::Working),
                };
                if let Some(event) = event {
                    self.hook(id, event, None);
                    if self.notifications
                        && self.visible.is_empty()
                        && matches!(
                            status,
                            Status::Blocked | Status::Failed | Status::Complete | Status::Reported
                        )
                        && self.team(id).is_some_and(|team| {
                            id == team.manager()
                                || matches!(status, Status::Blocked | Status::Failed)
                        })
                    {
                        let message = format!(
                            "{} · {} · {}",
                            self.name,
                            self.plain_name(id),
                            status.label()
                        );
                        smol::spawn(async move {
                            smol::unblock(move || {
                                #[cfg(target_os = "linux")]
                                let mut cmd = Command::new("notify-send");
                                #[cfg(target_os = "linux")]
                                cmd.args(["--app-name=Acid", "--", "Acid", &message]);
                                #[cfg(target_os = "macos")]
                                let mut cmd = Command::new("/usr/bin/osascript");
                                #[cfg(target_os = "macos")]
                                cmd.args([
                                    "-e",
                                    "on run argv",
                                    "-e",
                                    "display notification (item 1 of argv) with title \"Acid\"",
                                    "-e",
                                    "end run",
                                    "--",
                                    &message,
                                ]);
                                let _ = crate::process::run(cmd, 5, false);
                            })
                            .await
                        })
                        .detach();
                    }
                }
            }
            if finished && let Some(code) = code {
                self.hook(
                    id,
                    if code == 0 {
                        Trigger::CommandSucceeded
                    } else {
                        Trigger::CommandFailed
                    },
                    Some(code),
                );
            }
        }
    }
    pub fn background_status(&self) -> Status {
        self.monitor
            .changes
            .values()
            .map(|entry| entry.0)
            .min_by_key(|s| match s {
                Status::Blocked => 0,
                Status::Failed => 1,
                Status::Working => 2,
                _ => 3 + s.priority(),
            })
            .unwrap_or(Status::Idle)
    }
    pub fn activity_items(&self) -> Vec<Item> {
        self.layout
            .all()
            .into_iter()
            .map(|id| {
                let term = &self.terms[&id];
                let status = self.status(id);
                let title = self.plain_name(id);
                let seconds = self
                    .monitor
                    .changes
                    .get(&id)
                    .filter(|(state, ..)| *state == status)
                    .map_or(0, |(_, since, _)| since.elapsed().as_secs());
                let task = self
                    .task(id)
                    .map(|t| t.title.clone())
                    .or_else(|| self.batch_status(id).map(|m| m.detail.clone()))
                    .unwrap_or_else(|| term.program.message.clone());
                let project = self
                    .team(id)
                    .map_or(&term.cwd, |team| &team.directory)
                    .to_string_lossy()
                    .into_owned();
                let label = if let Some(m) = self.batch_status(id)
                    && m.phase != Phase::Idle
                {
                    m.phase.label()
                } else if status == Status::Blocked && term.program.blocked() {
                    term.program.label()
                } else {
                    status.label()
                }
                .into();
                Item {
                    id,
                    title,
                    project,
                    task,
                    status,
                    label,
                    seconds,
                    isolated: self.member(id).is_some_and(|m| m.checkout.is_some()),
                }
            })
            .collect()
    }
}
