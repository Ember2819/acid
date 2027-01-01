//! Inspect handoffs and jump to the selected native terminal.
use super::{
    graph::{SIGN, Tree, sign, tint},
    *,
};
use crate::{agents::mail::Stage, workspace::short_time};
use gpui::{TextAlign, TextRun, point};

/// The height of a line of a message.
const LEADING: f32 = 19.;
/// Long reports are cut here. The terminal has the rest.
const MAX_LINES: usize = 40;
/// What the map adds to a list of choices.
#[derive(Default)]
pub(super) struct Map {
    /// How far the messages are scrolled back from the latest.
    back: f32,
    feed: bool,
    /// The CLI of the next worker.
    hire: Option<Provider>,
}

/// The state of a member in a word or two, and what it is busy with.
pub(super) fn standing(desk: &Workspace, member: &Member) -> (Doing, String, String) {
    let (doing, status) = activity(desk, member);
    let label = || member.provider.label().to_owned();
    if let Some(team) = desk
        .team(member.pane)
        .filter(|_| desk.batch_status(member.pane).is_some())
    {
        let about = if !member.phase.active() && !member.detail.is_empty() {
            member.detail.clone()
        } else if let Some(task) = team.board.tasks.iter().find(|a| a.worker == member.number) {
            if task.title.is_empty() {
                task.brief.lines().next().unwrap_or("").to_owned()
            } else {
                task.title.clone()
            }
        } else if member.number > 0 && team.board.tasks.is_empty() {
            desk.conversation(team)
                .rev()
                .find(|entry| entry.to == member.pane && entry.from == Some(team.manager()))
                .map_or_else(label, |entry| {
                    entry.text.lines().next().unwrap_or("").to_owned()
                })
        } else {
            label()
        };
        return (doing, status, about);
    }
    let quiet = matches!(doing, Doing::Ready | Doing::Done);
    if member.number == 0 {
        let tasks = desk.tasks_from(member.pane);
        let open = tasks.iter().filter(|t| t.stage.open()).count();
        let about = match (open, tasks.len()) {
            (_, 0) => label(),
            (0, 1) => "1 task, finished".into(),
            (0, n) => format!("{n} tasks, all finished"),
            (open, n) => format!("{} of {n} tasks finished", n - open),
        };
        return if quiet && open > 0 {
            (Doing::Ready, status, about)
        } else {
            (doing, status, about)
        };
    }
    let Some(task) = desk.task(member.pane) else {
        return (doing, status, label());
    };
    let ended = || task.stage.ended().unwrap_or_default().to_owned();
    let (doing, status) = match task.stage {
        Stage::Sent if quiet => (
            Doing::Waiting,
            format!("Queued {}", short_time(task.time())),
        ),
        Stage::Working if task.time().as_secs() > 900 && !matches!(doing, Doing::Failed) => (
            Doing::Waiting,
            format!("Check in · {}", short_time(task.time())),
        ),
        Stage::Working if doing == Doing::Working => {
            (doing, format!("Working {}", short_time(task.time())))
        }
        Stage::Reported if quiet => (Doing::Done, ended()),
        Stage::Silent if quiet => (Doing::Waiting, ended()),
        Stage::Failed if doing != Doing::Working => (Doing::Failed, ended()),
        _ => (doing, status),
    };
    (doing, status, task.title.clone())
}

impl View {
    pub(super) fn map_height(&self, team: &Team, desk: &Workspace) -> f32 {
        let hire = usize::from(desk.can_add_worker(team.manager()));
        let rows = (team.members.len() + hire).max(4) as f32;
        rows * ROW + GUTTER + 220. + FIELD
    }

    pub(super) fn draw_map_page(&mut self, r: Rect, team: &Team, desk: &Workspace, p: &mut Paint) {
        desk.map_shown.set(true);
        let hiring = desk.can_add_worker(team.manager());
        let count = team.members.len();
        self.choice = self.choice.min(count - usize::from(!hiring));
        let rows = count + usize::from(hiring);
        let field = FIELD.min(r.h * 0.45);
        let field = Rect::new(r.x, r.bottom() - field, r.w, field);
        let space = (field.y - r.y - GUTTER).max(0.);
        let list = Rect::new(
            r.x + GUTTER,
            r.y,
            r.w - 2. * GUTTER,
            space.min(rows as f32 * ROW),
        );
        let tree = Tree::new(list, rows);
        let place = tree.rows[self.choice].offset(-r.x, -r.y);
        let focus = self.motion.rect(Key::Choice, place, place, 90.);
        p.selected(focus.offset(r.x, r.y));
        if hiring {
            self.draw_hire(&tree, count, p);
        }
        self.draw_team(&tree, team, desk, p);
        let top = list.bottom() + GUTTER;
        let log = Rect::new(r.x, top, r.w, (field.y - top).max(0.));
        if log.h >= 60. {
            self.draw_talk(log, team, desk, p);
        }
        self.draw_map_actions(field, team, p);
    }

    /// The last row, with the CLIs for one more worker.
    fn draw_hire(&mut self, tree: &Tree, at: usize, p: &mut Paint) {
        let t = p.theme;
        let here = self.choice == at;
        let row = tree.rows[at];
        let color = if here { t.text() } else { t.dim(false) };
        let slot = tree.sign(at);
        p.icon(Icon::Plus, slot, 13., color);
        let list = self.agents.available.clone();
        let chosen = self.agents.map.hire.filter(|_| here);
        let mut end = row.right() - 6.;
        for provider in list.into_iter().rev() {
            let slot = Rect::new(end - 24., row.cy() - 12., 24., 24.).rounded();
            end -= 26.;
            let hit = Target::Agent(Hit::Hire(provider));
            let lit = self.hover == Some(hit) || chosen == Some(provider);
            if lit {
                p.selected(slot);
            }
            let alpha = p.alpha;
            p.alpha *= if lit || here { 1. } else { 0.7 };
            p.icon(sign(provider), slot, SIGN - 1., tint(provider, t));
            p.alpha = alpha;
            self.hit(hit, slot);
        }
        let x = slot.right() + 9.;
        let text = Rect::new(x, row.y, end - x - 8., row.h);
        p.body(text, "Add a worker", color);
    }

    /// Everything the selected agent sent or got. The manager has it all.
    fn draw_talk(&mut self, r: Rect, team: &Team, desk: &Workspace, p: &mut Paint) {
        let t = p.theme;
        p.rule(r.x + 1., r.y, r.w - 2.);
        let list = Rect::new(r.x + INSET, r.y + 1., r.w - 2. * INSET, r.h - 1.);
        let member = team.members.get(self.choice);
        let only = member.filter(|m| m.number > 0).map(|m| m.pane);
        let part = |id| only.is_none_or(|only| only == id);
        let name = |id| team.member(id).map_or("Agent", |m| m.title.as_str());
        let mut entries = Vec::new();
        if self.agents.map.feed {
            for (author, text) in &team.collaboration.posts {
                entries.push((author.clone(), text.as_str(), "Team update".to_owned()));
            }
            for (owner, path) in &team.collaboration.claims {
                entries.push((
                    name(*owner).to_owned(),
                    path.as_str(),
                    "File claim".to_owned(),
                ));
            }
        } else {
            for e in desk
                .conversation(team)
                .filter(|e| part(e.to) || e.from.is_some_and(part))
            {
                let from = e.from.map_or("You", name);
                let route = if e.from == Some(e.to) {
                    from.to_owned()
                } else {
                    format!("{from} → {}", name(e.to))
                };
                entries.push((route, e.text.as_str(), ago(e.at.elapsed().as_secs())));
            }
        }
        if entries.is_empty() {
            let text = if self.agents.map.feed {
                "No updates or active file claims. Agents can share findings with team_post."
            } else {
                "No messages yet. Open a terminal to give an agent a task."
            };
            p.body(
                Rect::new(list.x, list.y + 9., list.w, 20.),
                text,
                t.dim(false),
            );
            return;
        }
        let width = list.w;
        let mut blocks = vec![];
        let mut height = 0.;
        // From the latest up, and no further than what can be seen.
        for entry in entries.iter().rev() {
            let text = entry.1.trim();
            let run = TextRun {
                len: text.len(),
                font: p.fonts.ui.clone(),
                color: crate::paint::ink(t.secondary(0.9), 1.),
                ..Default::default()
            };
            let system = p.window.text_system();
            let lines = system.shape_text(
                text.to_owned().into(),
                px(TEXT),
                &[run],
                Some(px(width)),
                None,
            );
            let lines = lines.unwrap_or_default().into_vec();
            let rows: usize = lines.iter().map(|l| l.wrap_boundaries().len() + 1).sum();
            let tall = rows.min(MAX_LINES) as f32 * LEADING + 20. + 12.;
            height += tall;
            blocks.push((entry, lines, tall));
            if height > list.h + self.agents.map.back + 40. {
                break;
            }
        }
        self.agents.map.back = self.agents.map.back.clamp(0., (height - list.h).max(0.));
        let mut bottom = list.bottom() + self.agents.map.back + 2.;
        let short = height + 9. < list.h;
        if short {
            bottom = list.y + 9. + height;
        }
        p.clip(list, |p| {
            for (entry, lines, tall) in blocks {
                let top = bottom - tall;
                bottom = top;
                if top > list.bottom() || top + tall < list.y {
                    continue;
                }
                let head = Rect::new(list.x, top, width, 20.);
                let left = p.note_end(head, &entry.2, t.dim(false));
                p.note(Rect { w: left, ..head }, &entry.0, t.dim(false));
                let body = Rect::new(list.x, top + 20., width, tall - 32.);
                p.clip(body, |p| {
                    let mut y = body.y;
                    for line in lines {
                        let h = f32::from(line.size(px(LEADING)).height);
                        if y > list.bottom() {
                            break;
                        }
                        let at = point(px(body.x), px(y));
                        let _ = line.paint(at, px(LEADING), TextAlign::Left, None, p.window, p.cx);
                        y += h;
                    }
                });
            }
        });
        let above = (height - list.h - self.agents.map.back).max(0.);
        if !short {
            let track = Rect::new(r.x, r.y + 4., r.w - 2., r.h - 8.);
            p.scroll_thumb(track, above, self.agents.map.back);
        }
    }

    pub(super) fn toggle_feed(&mut self) {
        self.agents.map.feed = !self.agents.map.feed;
        self.agents.map.back = 0.;
    }

    fn draw_map_actions(&mut self, r: Rect, team: &Team, p: &mut Paint) {
        p.rule(r.x + 1., r.y, r.w - 2.);
        let member = team.members.get(self.choice);
        let line = Rect::new(r.x + INSET, r.y, r.w - INSET - 6., r.h);
        let action = member
            .map(|m| ("Open terminal", Hit::Focus(m.pane)))
            .or_else(|| {
                self.agents
                    .map
                    .hire
                    .map(|cli| ("Add worker", Hit::Hire(cli)))
            });
        let Some((label, hit)) = action else { return };
        let mut end = self.button(p, line, label, Target::Agent(hit), Tone::Main);
        if let Some(m) = member.filter(|m| m.checkout.is_some()) {
            end = self.button(
                p,
                Rect {
                    w: end - line.x - 8.,
                    ..line
                },
                "Review",
                Target::Review(super::super::review::Hit::Open(m.pane)),
                Tone::Plain,
            );
        }
        if end - line.x > 235. {
            end = self.button(
                p,
                Rect {
                    w: end - line.x - 8.,
                    ..line
                },
                "Tasks  ·  T",
                Target::Agent(Hit::Tool(Tool::Tasks(team.manager()))),
                Tone::Plain,
            );
        }
        let label = if self.agents.map.feed {
            "Messages  ·  F"
        } else {
            "Team feed  ·  F"
        };
        if end - line.x > 125. {
            let slot = Rect {
                x: line.x - 9.,
                w: 130.,
                ..line
            };
            self.button(p, slot, label, Target::Agent(Hit::ToggleFeed), Tone::Plain);
        }
    }

    /// Returns whether the map used the key. The rest works as on every page.
    pub(super) fn map_key(
        &mut self,
        k: &Keystroke,
        w: &Window,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) -> bool {
        let Some(team) = self.agents.team.and_then(|id| desk.team(id)) else {
            return false;
        };
        let member = team.members.get(self.choice).map(|m| m.pane);
        let hit = match k.key.as_str() {
            "z" if k.modifiers.control && k.modifiers.shift => {
                if let Some(id) = member {
                    self.open_review(id, desk)
                }
                return true;
            }
            "t" => Some(Hit::Tool(Tool::Tasks(team.manager()))),
            "f" => Some(Hit::ToggleFeed),
            "enter" | "space" if member.is_some() => member.map(Hit::Focus),
            "enter" | "space" if member.is_none() => self.agents.map.hire.map(Hit::Hire),
            "left" | "right" if member.is_none() => {
                self.agents.map.hire = self.other_provider(self.agents.map.hire, k.key == "left");
                return true;
            }
            "left" | "right" | "home" | "end" => return false,
            "up" | "down" | "tab" | "escape" => return false,
            "g" if k.modifiers.control => return false,
            "pageup" | "pagedown" => {
                self.scroll_talk(if k.key == "pageup" { 120. } else { -120. });
                return true;
            }
            "c" if k.modifiers.control => {
                if let Some(id) = member
                    && desk.interrupt_agent(id, cx)
                {
                    self.flash("Interrupted".to_owned(), cx);
                }
                return true;
            }
            _ => None,
        };
        match hit {
            Some(hit) => self.agent_click(hit, w, desk, cx),
            None => return false,
        }
        true
    }

    pub(super) fn hire(
        &mut self,
        provider: Provider,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let Some(manager) = self.agents.team else {
            return;
        };
        match desk.add_worker(manager, provider, cx) {
            Ok(id) => {
                let members = desk.team(id).map(|team| &team.members);
                let at = members.and_then(|m| m.iter().position(|m| m.pane == id));
                self.choice = at.unwrap_or(0);
            }
            Err(error) => self.flash(format!("{error:#}"), cx),
        }
    }

    pub(in crate::view) fn scroll_talk(&mut self, by: f32) {
        self.agents.map.back = (self.agents.map.back + by).max(0.);
    }

    pub(super) fn reset_map(&mut self) {
        let hire = self
            .agents
            .map
            .hire
            .filter(|p| self.agents.available.contains(p));
        self.agents.map = Map {
            hire: hire.or_else(|| self.agents.available.first().copied()),
            ..Map::default()
        };
    }
}

fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => "now".into(),
        60..3600 => format!("{} min", seconds / 60),
        _ => format!("{} h", seconds / 3600),
    }
}
