//! The session owns the team, so closing a window doesn't cancel a brief.
use super::{Session, Wake};
use crate::{
    agents::{self, Event, Member, Phase, Run, Start, Team, Tone, Transfer},
    layout::Id,
    remote::{Answer, Ask},
    terminal::Size,
};
use anyhow::{Context as _, Result, ensure};
use std::{path::PathBuf, time::Instant};

impl Session {
    pub fn team(&self, id: Id) -> Option<&Team> {
        self.teams.iter().find(|t| t.member(id).is_some())
    }

    /// Who leads the agents that a terminal works with, if any do. That is
    /// the manager of its team, or the agent from which the first was opened.
    pub fn lead(&self, id: Id) -> Option<Id> {
        let mut top = id;
        // Each one was opened after its parent, so this ends.
        while let Some(&parent) = self.agent_parents.get(&top)
            && self.works(top)
            && self.works(parent)
        {
            top = parent;
        }
        if let Some(team) = self.team(top) {
            return Some(team.manager());
        }
        let leads = |(&child, &parent): (&Id, &Id)| parent == top && self.works(child);
        (top != id || self.works(id) && self.agent_parents.iter().any(leads)).then_some(top)
    }

    fn works(&self, id: Id) -> bool {
        self.member(id).is_some() || self.terms.get(&id).is_some_and(|t| t.cli.is_some())
    }

    pub fn member(&self, id: Id) -> Option<&Member> {
        self.team(id)?.member(id)
    }

    /// Members with an optional, independent batch workflow. All user input
    /// goes to the interactive CLI, including while a batch is running.
    pub fn managed_member(&self, id: Id) -> Option<&Member> {
        self.team(id)
            .filter(|team| team.setup.automated)?
            .member(id)
    }

    /// A native question or active turn takes precedence over an old batch result.
    pub fn batch_status(&self, id: Id) -> Option<&Member> {
        let member = self.managed_member(id)?;
        let term = self.terms.get(&id)?;
        (member.phase != Phase::Idle
            && !term.refuses()
            && !term.program.working()
            && !term.program.blocked()
            && !self.task(id).is_some_and(|task| task.stage.open()))
        .then_some(member)
    }

    pub fn busy(&mut self, id: Id) -> bool {
        if self.far.is_some() {
            // Ask the user if there is no answer.
            return !matches!(self.request(Ask::Busy(vec![id])), Ok(Answer::Ids(ids)) if ids.is_empty());
        }
        self.locally_busy(id)
    }

    pub fn locally_busy(&self, id: Id) -> bool {
        self.terms[&id].busy() || self.team(id).is_some_and(|t| t.running.is_some())
    }

    /// `linked` agents can write to each other.
    fn open_clis(
        &mut self,
        providers: impl ExactSizeIterator<Item = agents::Provider>,
        linked: bool,
        team: Option<&Team>,
        dir: PathBuf,
        size: Size,
    ) -> Result<()> {
        crate::resources::batch(providers.len())?;
        let first = self.next_id;
        // Reserve the whole set before typing the first command. A failed
        // shell launch cannot leave half a team in the session.
        let mut staged = Vec::with_capacity(providers.len());
        for (index, provider) in providers.enumerate() {
            let pane = first + index as Id;
            let cwd = team
                .and_then(|t| t.member(pane))
                .and_then(|member| member.checkout.as_ref())
                .map_or_else(|| dir.clone(), |c| c.directory(&dir));
            let shell = self.spawn(pane, cwd, &[], size)?;
            staged.push((pane, provider, shell));
        }
        for (pane, provider, mut shell) in staged {
            let command = if linked {
                self.join_command(pane, provider, team, &mut shell)
            } else {
                provider.command().into()
            };
            shell.queue_cli(provider, command);
            // Also check shells with a silent prompt.
            let _ = self.sender.try_send(pane);
            self.terms.insert(pane, shell);
            self.layout.new_tab(pane);
            self.next_id += 1;
        }
        self.layout.focus(first);
        Ok(())
    }

    /// `parent` is the agent this one was opened from.
    pub fn start_agent(
        &mut self,
        start: Start,
        parent: Option<Id>,
        dir: PathBuf,
        size: Size,
    ) -> Result<Id> {
        if self.far.is_some() {
            return self.ask_for_terminal(Ask::Start(start, parent, dir, size));
        }
        let first = self.next_id;
        match start {
            Start::Interactive(provider) => {
                provider.require()?;
                let one = std::iter::once(provider);
                self.open_clis(one, parent.is_some(), None, dir, size)?;
                if let Some(parent) = parent {
                    self.agent_parents.insert(first, parent);
                }
            }
            Start::Team(setup) => {
                let mut team = Team::new(setup, &dir, first)?;
                team.load_notes();
                let trees = if setup.worktrees {
                    crate::worktree::create(&dir, team.members.len() - 1)?
                } else {
                    vec![]
                };
                for (node, checkout) in team.members.iter_mut().skip(1).zip(&trees) {
                    node.checkout = Some(checkout.clone());
                }
                if let Err(e) = self.open_clis(setup.members(), true, Some(&team), dir, size) {
                    crate::worktree::discard(&trees);
                    return Err(e);
                }
                self.teams.push(team);
            }
        }
        Ok(first)
    }

    pub fn run_batch(&mut self, id: Id, text: &str) -> Result<String> {
        let text = text.trim();
        if self.far.is_some() {
            return match self.request(Ask::Brief(id, text.into()))? {
                Answer::Brief(text) => Ok(text),
                _ => anyhow::bail!("Unexpected reply from team"),
            };
        }
        let team = self
            .teams
            .iter_mut()
            .find(|t| t.member(id).is_some())
            .context("This team has ended")?;
        ensure!(
            text.len() <= agents::MESSAGE_LIMIT,
            "Keep the message under 16 KiB"
        );
        let cmd = text.split_whitespace().next().unwrap_or_default();
        if id == team.manager() && cmd == "/hire" {
            ensure!(
                matches!(text, "/hire on" | "/hire off"),
                "Use /hire on or /hire off"
            );
            team.board.allow_hire = text == "/hire on";
            self.changed();
            return Ok("Updated manager hiring permission".into());
        }
        if id == team.manager() && cmd == "/next" {
            ensure!(text.trim() == "/next", "Use /next without arguments");
        }
        if (team.setup.automated || matches!(cmd, "/remember" | "/memory" | "/forget" | "/help"))
            && id == team.manager()
            && let Some(answer) = team.command(text.trim())?
        {
            self.save_progress();
            self.changed();
            return Ok(answer);
        }
        let next = team.setup.automated && id == team.manager() && text.trim() == "/next";
        let queued;
        let text = if next {
            ensure!(
                team.retry.is_none(),
                "Resume the unfinished plan first or send a new brief"
            );
            queued = team
                .board
                .queue
                .first()
                .context("The queue is empty")?
                .clone();
            queued.as_str()
        } else {
            text
        };
        let job = team.job(id, text)?;
        if next {
            team.board.queue.remove(0);
        }
        for m in &team.members {
            if id == team.manager() || m.pane == id {
                self.control.results.remove(&m.pane);
            }
        }
        let generation = team.generation;
        let manager = team.manager();
        let node = team.members.iter_mut().find(|n| n.pane == id).unwrap();
        node.phase = if id == manager {
            Phase::Planning
        } else {
            Phase::Working
        };
        node.detail.clear();
        let (tx, rx) = async_channel::bounded(64);
        team.running = Some(Run::here(smol::spawn(agents::run(job, tx))));
        self.control.mail.record(None, id, text.trim().into());
        let wakes = self.wakes.clone();
        smol::spawn(async move {
            while let Ok(event) = rx.recv().await {
                let wake = Wake::Team {
                    manager,
                    generation,
                    event,
                };
                if wakes.send(wake).await.is_err() {
                    break;
                }
            }
        })
        .detach();
        self.changed();
        Ok(format!(
            "Started batch job. Read it with acid team result {id}"
        ))
    }

    pub(super) fn team_event(&mut self, manager: Id, generation: u64, event: Event) {
        let mut teams = self.teams.iter_mut();
        let Some(t) = teams.find(|t| t.manager() == manager && t.generation == generation) else {
            return;
        };
        self.events.push(super::Event::Changed);
        let checkpoint = matches!(
            event,
            Event::Finished | Event::Checkpoint(_) | Event::Plan(..)
        );
        match event {
            Event::Line(id, tone, text) => {
                if matches!(tone, Tone::Message | Tone::Error)
                    && let Some(node) = t.members.iter_mut().find(|m| m.pane == id)
                {
                    if node.phase == Phase::Reading && !node.report.is_empty() {
                        let original = node.report.chars().take(2048).collect::<String>();
                        node.report = format!(
                            "{original}\n\nPeer review\n{}",
                            text.chars().take(2000).collect::<String>()
                        );
                    } else {
                        node.report = text.chars().take(4096).collect();
                    }
                }
                // Reports already have their own worker → manager entry.
                // Keep the duplicate in the manager result out of the map.
                let phase = t.members[0].phase;
                if matches!(tone, Tone::Message | Tone::Error)
                    && ((id == manager && phase != Phase::Waiting) || !phase.active())
                {
                    self.control.mail.record(
                        Some(id),
                        id,
                        text[..text.floor_char_boundary(4096.min(text.len()))].into(),
                    );
                }
                if matches!(tone, Tone::Message | Tone::Error) {
                    self.control.results.insert(id, text);
                }
            }
            Event::Transfer(to) => {
                let at = Instant::now();
                t.transfers.push(Transfer { to, at });
            }
            Event::State(id, phase, detail) => {
                if let Some(node) = t.members.iter_mut().find(|n| n.pane == id) {
                    node.phase = phase;
                    node.detail = detail;
                    if matches!(
                        phase,
                        Phase::Done
                            | Phase::Failed
                            | Phase::Skipped
                            | Phase::Incomplete
                            | Phase::Blocked
                    ) && !self.visible.contains(&id)
                        && let Some(term) = self.terms.get_mut(&id)
                    {
                        term.activity.ring();
                    }
                }
            }
            Event::Session(id, session) => {
                if let Some(node) = t.members.iter_mut().find(|n| n.pane == id) {
                    node.session = Some(session);
                }
            }
            Event::Checkpoint(retry) => {
                t.board.awaiting_approval = retry.pending();
                t.retry = Some(*retry);
            }
            Event::Complete => {
                t.retry = None;
                t.board.awaiting_approval = false;
                t.board.can_retry = false;
            }
            Event::Usage(id, tokens, cost) => {
                if let Some(m) = t.members.iter_mut().find(|m| m.pane == id) {
                    m.tokens = m.tokens.saturating_add(tokens);
                    if let Some(usd) = cost {
                        m.cost_usd = Some(m.cost_usd.unwrap_or_default() + usd)
                    }
                }
            }
            Event::Turn(count) => t.board.turns = t.board.turns.max(count),
            Event::Plan(plan, tasks) => {
                t.board.tasks = tasks;
                t.board.plan = plan;
                t.board.round = 0;
            }
            Event::Round(round) => t.board.round = round,
            Event::History(from, to, text) => self.control.mail.record(Some(from), to, text),
            Event::Finished => {
                t.running = None;
                t.board.can_retry = t.retry.is_some();
                if t.board.awaiting_approval {
                    t.members[0].detail = format!("Review plan · /approve {}", t.generation);
                }
            }
        }
        if checkpoint {
            self.save_progress();
        }
    }

    pub fn stop_team(&mut self, id: Id) {
        if self.far.is_some() {
            let _ = self.request(Ask::StopTeam(id));
            return;
        }
        let Some(team) = self.teams.iter_mut().find(|t| t.member(id).is_some()) else {
            return;
        };
        let Some(task) = team.running.take() else {
            return;
        };
        // The generation check also discards replies already waiting in the
        // UI queue. A stopped plan cannot launch another wave of work.
        team.generation += 1;
        drop(task);
        for member in &mut team.members {
            if member.phase.active() {
                member.phase = Phase::Stopped;
                member.detail.clear();
            }
        }
        team.transfers.clear();
        team.board.can_retry = team.retry.is_some();
        self.save_progress();
        self.changed();
    }

    pub(super) fn remove_agent(&mut self, id: Id) {
        self.agent_parents
            .retain(|child, parent| *child != id && *parent != id);
        let Some(i) = self.teams.iter().position(|t| t.member(id).is_some()) else {
            return;
        };
        self.stop_team(id);
        if self.teams[i].manager() == id {
            self.teams.remove(i);
        } else {
            self.teams[i].members.retain(|m| m.pane != id);
            if self.teams[i]
                .retry
                .as_ref()
                .is_some_and(|r| r.check(&self.teams[i].members).is_err())
            {
                self.teams[i].retry = None;
                self.teams[i].board.can_retry = false;
                self.teams[i].board.awaiting_approval = false;
            }
        }
    }
}
