//! The workspace owns the team, so closing a window doesn't cancel a brief.
use super::Workspace;
use crate::{
    agents::{self, Event, Member, Phase, Start, Team, Tone, Transfer},
    layout::Id,
    terminal::Terminal,
    viewport::Viewport,
};
use anyhow::{Context as _, Result, ensure};
use gpui::Context;
use std::{path::PathBuf, time::Instant};

impl Workspace {
    pub fn team(&self, id: Id) -> Option<&Team> {
        self.teams.iter().find(|t| t.member(id).is_some())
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

    pub fn busy(&self, id: Id) -> bool {
        self.terms[&id].busy() || self.team(id).is_some_and(|t| t.running.is_some())
    }

    fn open_clis(
        &mut self,
        providers: impl ExactSizeIterator<Item = agents::Provider>,
        dir: PathBuf,
        viewport: Viewport,
    ) -> Result<()> {
        crate::resources::batch(providers.len())?;
        let first = self.next_id;
        // Reserve the whole set before typing the first command. A failed
        // shell launch cannot leave half a team in the workspace.
        let mut staged = Vec::with_capacity(providers.len());
        for (index, provider) in providers.enumerate() {
            let pane = first + index as Id;
            let shell = self.spawn(pane, dir.clone(), &[], viewport.tab())?;
            staged.push((pane, provider, shell));
        }
        for (pane, provider, mut shell) in staged {
            shell.queue_cli(provider);
            // Also check shells with a silent prompt.
            let _ = self.sender.try_send(pane);
            self.terms.insert(pane, shell);
            self.layout.new_tab(pane);
            self.next_id += 1;
        }
        self.focus(first);
        Ok(())
    }

    pub fn start_agent(&mut self, start: Start, dir: PathBuf, viewport: Viewport) -> Result<Id> {
        let first = self.next_id;
        match start {
            Start::Interactive(provider) => {
                provider.require()?;
                self.open_clis(std::iter::once(provider), dir, viewport)?;
            }
            Start::Team(setup) => {
                let team = Team::new(setup, &dir, first)?;
                if !setup.automated {
                    self.open_clis(team.members.iter().map(|m| m.provider), dir, viewport)?;
                    self.teams.push(team);
                    return Ok(first);
                }
                for member in &team.members {
                    let mut buffer = Terminal::transcript(
                        member.pane,
                        dir.clone(),
                        viewport.tab(),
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
                self.focus(first);
                self.teams.push(team);
            }
        }
        Ok(first)
    }

    pub fn send_message(&mut self, id: Id, text: &str, cx: &mut Context<Self>) -> Result<()> {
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
        team.running = Some(smol::spawn(agents::run(job, tx)));
        self.terms
            .get_mut(&id)
            .unwrap()
            .scroll(alacritty_terminal::grid::Scroll::Bottom);
        self.append(id, Tone::You, text.trim(), cx);
        cx.spawn(async move |desk, cx| {
            while let Ok(event) = rx.recv().await {
                let keep = desk.update(cx, |desk, cx| {
                    let Some(i) = desk
                        .teams
                        .iter()
                        .position(|t| t.manager() == manager && t.generation == generation)
                    else {
                        return false;
                    };
                    let finished = matches!(event, Event::Finished);
                    desk.agent_event(i, event, cx);
                    if desk.main.is_some() || !desk.detached.is_empty() {
                        cx.notify();
                    }
                    !finished
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
        Ok(())
    }

    fn append(&mut self, id: Id, tone: Tone, text: &str, cx: &mut Context<Self>) {
        if let Some(term) = self.terms.get_mut(&id).filter(|term| term.is_transcript()) {
            term.append_message(tone, text);
            if self.previews.visible(id) {
                self.invalidate_preview(id, cx);
            }
        }
    }

    fn agent_event(&mut self, i: usize, event: Event, cx: &mut Context<Self>) {
        let t = &mut self.teams[i];
        match event {
            Event::Line(id, tone, text) => self.append(id, tone, &text, cx),
            Event::Transfer(from, to) => {
                let at = Instant::now();
                // Retain this one bounded round of routes so peer links stay
                // inspectable when the map opens after the animation.
                t.transfers.push(Transfer { from, to, at });
            }
            Event::State(id, phase, detail) => {
                if let Some(node) = t.members.iter_mut().find(|n| n.pane == id) {
                    node.phase = phase;
                    node.detail = detail;
                    if matches!(phase, Phase::Done | Phase::Failed)
                        && !self.visible.contains(&id)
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
            Event::Finished => t.running = None,
        }
    }

    pub fn stop_team(&mut self, id: Id, cx: &mut Context<Self>) {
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
            self.append(pane, Tone::Note, "Stopped by user.", cx);
        }
        cx.notify();
    }

    pub(super) fn remove_agent(&mut self, id: Id, cx: &mut Context<Self>) {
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
        self.stop_team(id, cx);
        if self.teams[i].manager() == id {
            let team = self.teams.remove(i);
            for worker in team.members.iter().skip(1) {
                self.append(
                    worker.pane,
                    Tone::Note,
                    "Manager closed · transcript only",
                    cx,
                );
            }
        } else {
            self.teams[i].members.retain(|m| m.pane != id);
            let manager = self.teams[i].manager();
            self.append(manager, Tone::Note, "A worker left the team.", cx);
        }
    }
}
