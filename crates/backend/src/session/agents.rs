//! The session owns the team, so closing a window doesn't cancel a brief.
use super::{Session, Wake};
use crate::{
    agents::{self, Event, Member, Phase, Run, Start, Team, Tone, Transfer},
    layout::Id,
    remote::{Answer, Ask},
    terminal::{Size, Terminal},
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

    /// Only the explicit task runner has a composer. CLI team members
    /// use the same PTY, key handling and clipboard as every other shell.
    pub fn managed_member(&self, id: Id) -> Option<&Member> {
        self.team(id)
            .filter(|team| team.setup.automated)?
            .member(id)
    }

    pub fn busy(&mut self, id: Id) -> bool {
        if self.far.is_some() {
            // Ask the user if there is no answer.
            return !matches!(self.request(Ask::Busy(vec![id])), Ok(Answer::Ids(ids)) if ids.is_empty());
        }
        self.terms[&id].busy() || self.team(id).is_some_and(|t| t.running.is_some())
    }

    /// `linked` agents can write to each other.
    fn open_clis(
        &mut self,
        providers: impl ExactSizeIterator<Item = agents::Provider>,
        linked: bool,
        checkouts: &[crate::worktree::Checkout],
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
            let cwd = index
                .checked_sub(1)
                .and_then(|i| checkouts.get(i))
                .map_or_else(|| dir.clone(), |c| c.directory(&dir));
            let shell = self.spawn(pane, cwd, &[], size)?;
            staged.push((pane, provider, shell));
        }
        for (pane, provider, mut shell) in staged {
            let command = if linked {
                self.join_command(provider)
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
                self.open_clis(one, parent.is_some(), &[], dir, size)?;
                if let Some(parent) = parent {
                    self.agent_parents.insert(first, parent);
                }
            }
            Start::Team(setup) => {
                let mut team = Team::new(setup, &dir, first)?;
                let trees = if setup.worktrees {
                    crate::worktree::create(&dir, team.members.len() - 1)?
                } else {
                    vec![]
                };
                for (node, checkout) in team.members.iter_mut().skip(1).zip(&trees) {
                    node.checkout = Some(checkout.clone());
                }
                if !setup.automated {
                    if let Err(e) = self.open_clis(setup.members(), true, &trees, dir, size) {
                        crate::worktree::discard(&trees);
                        return Err(e);
                    }
                    self.teams.push(team);
                    return Ok(first);
                }
                for member in &team.members {
                    let mut buffer = Terminal::transcript(
                        member.pane,
                        member
                            .checkout
                            .as_ref()
                            .map_or_else(|| dir.clone(), |c| c.directory(&dir)),
                        size,
                        self.theme,
                        self.sender.clone(),
                    );
                    buffer.configure(self.settings.terminal_options());
                    buffer.title = member.title.clone();
                    buffer.process = member.provider.label().into();
                    let name = if member.number == 0 {
                        format!("Manager   ·   {}", member.provider.label())
                    } else {
                        format!("Worker {}   ·   {}", member.number, member.provider.label())
                    };
                    buffer.append_message(Tone::Heading, &name);
                    if member.number == 0 {
                        let access = if setup.edits {
                            "Workers can edit this project"
                        } else {
                            "Read only"
                        };
                        buffer
                            .append_message(Tone::Note, &format!("{}  ·  {access}", buffer.path()));
                        buffer.append_message(
                            Tone::Message,
                            "Send a task to the manager to get started.",
                        );
                    } else {
                        buffer.append_message(
                            Tone::Note,
                            "Waiting for an assignment from the manager.",
                        );
                    }
                    self.terms.insert(member.pane, buffer);
                    self.layout.new_tab(member.pane);
                    self.next_id += 1;
                }
                self.layout.focus(first);
                self.teams.push(team);
            }
        }
        Ok(first)
    }

    pub fn send_message(&mut self, id: Id, text: &str) -> Result<()> {
        if self.far.is_some() {
            return self.request(Ask::Message(id, text.into())).map(|_| ());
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
        let job = team.job(id, text)?;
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
        self.terms
            .get_mut(&id)
            .unwrap()
            .scroll(alacritty_terminal::grid::Scroll::Bottom);
        self.control.mail.record(None, id, text.trim().into());
        self.append(id, Tone::You, text.trim());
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
        Ok(())
    }

    fn append(&mut self, id: Id, tone: Tone, text: &str) {
        if let Some(term) = self.terms.get_mut(&id).filter(|term| term.is_transcript()) {
            term.append_message(tone, text);
            self.emit(super::Event::Output(id));
        }
    }

    pub(super) fn team_event(&mut self, manager: Id, generation: u64, event: Event) {
        let mut teams = self.teams.iter_mut();
        let Some(t) = teams.find(|t| t.manager() == manager && t.generation == generation) else {
            return;
        };
        self.events.push(super::Event::Changed);
        match event {
            Event::Line(id, tone, text) => {
                if matches!(tone, Tone::Message | Tone::Error)
                    && let Some(node) = t.members.iter_mut().find(|m| m.pane == id)
                {
                    node.report = text.chars().take(4096).collect();
                }
                // Reports already have their own worker → manager entry.
                // Keep the copy printed in the manager transcript out of the map.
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
                self.append(id, tone, &text);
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
            Event::Rename(id, title) => {
                if let Some(node) = t.members.iter_mut().find(|n| n.pane == id) {
                    node.title.clone_from(&title);
                    if let Some(term) = self.terms.get_mut(&id) {
                        term.title = title;
                    }
                }
            }
            Event::Retry(retry) => t.retry = Some(retry),
            Event::History(from, to, text) => self.control.mail.record(Some(from), to, text),
            Event::Finished => t.running = None,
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
        let mut interrupted = vec![];
        for member in &mut team.members {
            if member.phase.active() {
                member.phase = Phase::Stopped;
                member.detail.clear();
                interrupted.push(member.pane);
            }
        }
        team.transfers.clear();
        for pane in interrupted {
            self.append(pane, Tone::Note, "Stopped by user.");
        }
        self.changed();
    }

    pub(super) fn remove_agent(&mut self, id: Id) {
        self.agent_parents
            .retain(|child, parent| *child != id && *parent != id);
        let Some(i) = self.teams.iter().position(|t| t.member(id).is_some()) else {
            return;
        };
        if !self.teams[i].setup.automated {
            if self.teams[i].manager() == id {
                // The other real terminals remain intact and independent.
                self.teams.remove(i);
            } else {
                self.teams[i].members.retain(|m| m.pane != id);
            }
            return;
        }
        self.stop_team(id);
        if self.teams[i].manager() == id {
            let team = self.teams.remove(i);
            for worker in team.members.iter().skip(1) {
                self.append(worker.pane, Tone::Note, "Manager closed · transcript only");
            }
        } else {
            self.teams[i].members.retain(|m| m.pane != id);
            let manager = self.teams[i].manager();
            self.append(manager, Tone::Note, "A worker left the team.");
        }
    }
}
