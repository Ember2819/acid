//! A single, optional team panel beside a full-size native terminal.
use super::*;

const WIDTH: f32 = 276.;
pub(in crate::view) const MIN_WIDTH: f32 = 906.;
pub(in crate::view) const MIN_HEIGHT: f32 = 508.;

fn line(r: Rect, y: f32) -> Rect {
    Rect::new(r.x + 17., y, r.w - 34., 20.)
}

fn paragraph(p: &mut Paint, r: Rect, text: &str, rows: usize) -> f32 {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut rest = clean.as_str();
    let mut at = r;
    for i in 0..rows {
        if rest.is_empty() {
            break;
        }
        let (prefix, suffix) = if i + 1 < rows {
            p.wrap_once(rest, r.w, TEXT, W::NORMAL)
                .unwrap_or((rest, ""))
        } else {
            (rest, "")
        };
        p.body(at, prefix, p.theme.secondary(0.89));
        rest = suffix;
        at.y += 19.;
    }
    at.y
}

impl View {
    pub(in crate::view) fn project_workspace(
        &mut self,
        id: Id,
        r: Rect,
        desk: &Workspace,
        p: &mut Paint,
    ) -> Rect {
        if self.agents.hide_workspace || r.w < MIN_WIDTH || r.h < MIN_HEIGHT {
            return r;
        }
        let Some(team) = desk.team(id) else { return r };
        let panel = Rect {
            x: r.right() - WIDTH,
            w: WIDTH,
            ..r
        };
        p.clip(panel, |p| self.team_panel(id, panel, team, desk, p));
        Rect {
            w: r.w - WIDTH,
            ..r
        }
    }

    fn team_panel(&mut self, id: Id, r: Rect, team: &Team, desk: &Workspace, p: &mut Paint) {
        desk.map_shown.set(true);
        let t = p.theme;
        p.round(r, 0., t.base());
        p.tint(Rect { w: 1., ..r }, 0., parts::EDGE);
        let name = team
            .directory
            .file_name()
            .unwrap_or(team.directory.as_os_str())
            .to_string_lossy();
        let head = line(r, r.y + 16.);
        p.text(
            Rect {
                w: head.w - 34.,
                ..head
            },
            &name,
            15.,
            W::MEDIUM,
            t.text(),
        );
        if self.sidebar(desk) {
            self.icon_button(
                p,
                Rect::new(r.right() - 40., head.y - 3., 26., 26.),
                Icon::Panel,
                Target::Agent(Hit::ToggleWorkspace),
            );
        } else if desk.can_add_worker(team.manager()) {
            self.icon_button(
                p,
                Rect::new(r.right() - 40., head.y - 3., 26., 26.),
                Icon::Plus,
                Target::Agent(Hit::ChooseWorker(id)),
            );
        }
        let folder = if team.setup.worktrees {
            "Git worktrees"
        } else {
            "Shared folder"
        };
        let mode = if team.setup.automated {
            if team.setup.edits {
                "Worker edits"
            } else {
                "Read only"
            }
        } else if desk.far().is_some() {
            "Server"
        } else {
            "Local"
        };
        p.note(
            head.offset(0., 21.),
            &format!("{mode}   ·   {folder}"),
            t.dim(false),
        );
        p.rule(head.x, head.y + 54., head.w);

        let heading = line(r, head.y + 68.);
        let target = Target::Agent(Hit::Tool(Tool::Tasks(team.manager())));
        self.hit(target, heading.inset(-4.));
        if self.hover == Some(target) {
            p.hovered(heading.inset(-4.));
        }
        p.title(heading, "Tasks  ›", t.text());
        let tasks = desk.tasks_from(team.manager());
        let open = tasks.iter().filter(|task| task.stage.open()).count();
        let count = if team.board.awaiting_approval {
            "Review plan".into()
        } else if !team.board.tasks.is_empty() {
            let done = team
                .members
                .iter()
                .filter(|m| m.number > 0 && m.phase == Phase::Done)
                .count();
            format!("{} / {} complete", done, team.board.tasks.len())
        } else if open == 1 {
            "1 active task".into()
        } else if open > 1 {
            format!("{open} active tasks")
        } else {
            format!("{} members", team.members.len())
        };
        p.note_end(heading, &count, t.dim(false));
        let mut y = heading.bottom() + 8.;
        let row_height = if r.h < 610. { 44. } else { 51. };
        for m in &team.members {
            let row = Rect::new(r.x + 8., y, r.w - 16., row_height - 2.);
            let target = Target::Agent(Hit::Focus(m.pane));
            let here = m.pane == id;
            self.hit(target, row);
            if here {
                p.selected(row);
            } else if self.hover == Some(target) {
                p.hovered(row);
            }
            let label = Rect::new(row.x + 34., row.cy() - 19., row.w - 44., 20.);
            graph::draw_sign(p, Rect::new(row.x + 9., label.y, 16., 20.), m.provider);
            let (doing, status, about) = map::standing(desk, m);
            let about = if let Some(task) = team.board.tasks.iter().find(|a| a.worker == m.number) {
                let deps = tasks::dependencies(task);
                format!("{deps}{}", task.title)
            } else {
                about
            };
            let status = if let Some(other) = desk.waiting_on(m.pane).and_then(|id| team.member(id))
            {
                format!("Asking {}", other.title)
            } else if team.board.awaiting_approval && m.number > 0 {
                "Proposed".into()
            } else {
                status
            };
            let color = status_color(doing, t, here);
            let status_area = Rect {
                x: label.x + 89.,
                w: label.w - 89.,
                ..label
            };
            let left = p.note_end(status_area, &status, color);
            p.title(
                Rect {
                    w: left + 80.,
                    ..label
                },
                &m.title,
                t.text(),
            );
            p.note(label.offset(0., 19.), &about, t.dim(here));
            y += row_height;
        }

        let foot = r.bottom() - 48.;
        let mut slot = Rect::new(r.x + 9., foot + 8., 32., 32.);
        p.rule(head.x, foot, head.w);
        for (icon, action) in [
            (Icon::Agents, Action::Agents),
            (Icon::Inbox, Action::Inbox),
            (Icon::Stats, Action::Stats),
            (Icon::Book, Action::Inventory),
        ] {
            self.icon_button(p, slot, icon, Target::Action(action));
            slot.x += 32.;
        }
        if team.setup.worktrees {
            self.button(
                p,
                Rect::new(r.x + 138., foot, r.w - 144., 48.),
                "Review changes",
                Target::Action(Action::Review),
                Tone::Plain,
            );
        }
        if team.running.is_some() && y + 43. < foot {
            let line = line(r, y + 4.);
            let end = self.button(
                p,
                line,
                "Stop batch",
                Target::Agent(Hit::Stop(team.manager())),
                Tone::Plain,
            );
            p.note(
                Rect {
                    w: end - line.x - 6.,
                    ..line
                },
                &format!("{} / {} calls", team.board.turns, team.board.limits.turns),
                t.dim(false),
            );
            y += 38.;
        }
        let collab = &team.collaboration;
        let heading = line(r, y + 21.);
        p.rule(heading.x, y + 8., heading.w);
        let messages = collab.posts.is_empty()
            && collab.claims.is_empty()
            && desk.conversation(team).next().is_some();
        let target = Target::Agent(if messages {
            Hit::Map(team.manager())
        } else {
            Hit::Feed(id)
        });
        self.hit(target, heading.inset(-4.));
        if self.hover == Some(target) {
            p.hovered(heading.inset(-4.));
        }
        p.title(
            heading,
            if messages { "Messages" } else { "Team feed" },
            t.text(),
        );
        p.note_end(heading, "View all  ›", t.dim(true));
        y = heading.bottom() + 12.;
        if !collab.claims.is_empty() && y + 43. <= foot {
            p.note(
                line(r, y),
                &format!("File claims   {}", collab.claims.len()),
                t.dim(false),
            );
            y += 22.;
            for (owner, path) in collab.claims.iter().rev().take(3) {
                if y + 24. > foot {
                    break;
                }
                let Some(m) = team.member(*owner) else {
                    continue;
                };
                let slot = line(r, y);
                let target = Target::Agent(Hit::Focus(*owner));
                self.hit(target, slot);
                if self.hover == Some(target) {
                    p.hovered(slot);
                }
                let w = p.note_end(slot, &m.title, t.dim(true));
                p.identifier(Rect { w, ..slot }, path, TEXT, W::NORMAL, t.text());
                y += 23.;
            }
            y += 10.;
        }
        for (who, update) in collab.posts.iter().rev() {
            if y + 46. > foot {
                break;
            }
            p.note(line(r, y), who, t.dim(true));
            let rows = (((foot - y - 24.) / 19.) as usize).min(3);
            y = paragraph(p, line(r, y + 21.), update, rows) + 14.;
        }
        if collab.posts.is_empty() {
            let mut entries = desk.conversation(team).rev().peekable();
            if entries.peek().is_none() && collab.claims.is_empty() && y + 39. < foot {
                paragraph(
                    p,
                    line(r, y),
                    "Shared updates, file claims and handoffs appear here.",
                    2,
                );
            }
            for entry in entries {
                if y + 49. > foot {
                    break;
                }
                let name = |id| team.member(id).map_or("Agent", |m| m.title.as_str());
                let from = entry.from.map_or("You", name);
                let label = if entry.from == Some(entry.to) {
                    from.to_owned()
                } else {
                    format!("{from} → {}", name(entry.to))
                };
                let slot = line(r, y);
                let target = Target::Agent(Hit::Map(entry.to));
                self.hit(target, slot);
                p.note(slot, &label, t.dim(true));
                let rows = (((foot - y - 24.) / 19.) as usize).min(3);
                y = paragraph(p, line(r, y + 21.), &entry.text, rows) + 14.;
            }
        }
    }
}
