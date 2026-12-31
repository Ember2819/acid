use super::*;

impl View {
    pub(in crate::view) fn draw_launcher(&mut self, desk: &Workspace, p: &mut Paint) {
        let area = self.size.inset(9.);
        let t = p.theme;
        let page = self.agents.page;
        let (width, height) = match page {
            Page::Open => (414., 140. + self.agents.available.len().max(2) as f32 * 41.),
            Page::Setup => (
                450.,
                if self.agents.setup.automated {
                    410.
                } else {
                    366.
                },
            ),
            Page::Map(manager) => {
                let n = desk.team(manager).map_or(0, |team| team.members.len());
                (624., 164. + 72. * (n.saturating_sub(1).max(2) as f32))
            }
        };
        let target = area.center(width, height).clamp_inside(area);
        let pop = self.motion.animate(
            Key::Menu,
            Pose::new(target.offset(0., 7.), 0., 0.),
            Pose::new(target, 1., 1.),
            175.,
        );
        let r = pop.rect.rounded();
        self.hit(Target::Dismiss, self.size);
        self.hit(Target::Menu, r);
        p.alpha = pop.alpha * 0.30;
        p.round(self.size, p.window_radius, 0x030409);
        p.alpha = pop.alpha;
        p.popup(r, radius::PANEL, 28., 0.34);
        let small = r.h < 280.;
        let pad = if small { 8. } else { 13. };
        let top = Rect::new(
            r.x + pad,
            r.y + pad,
            r.w - 2. * pad,
            if small { 28. } else { 34. },
        );
        let pages = self.agents.pages().collect::<Vec<_>>();
        // A single traveling selection keeps each page in the same place
        // while the surrounding panel grows into the full connection map.
        let segment = |i: usize| {
            let width = (top.w - 4.) / pages.len() as f32;
            Rect::new(top.x + 2. + width * i as f32, top.y + 2., width, top.h - 4.)
        };
        p.round(
            Rect::new(top.x + 3., top.bottom() - 1., top.w - 6., 1.),
            0.,
            t.ink(0.16),
        );
        let chosen = segment(pages.iter().position(|v| *v == page).unwrap_or(0));
        let thumb = Rect::new(chosen.x + 5., top.bottom() - 2., chosen.w - 10., 2.);
        let thumb = self.motion.rect(Key::Segment(100), thumb, thumb, 170.);
        p.round(thumb, 1., t.text());
        for (i, &choice) in pages.iter().enumerate() {
            let hit = Target::Agent(Hit::Page(choice));
            let label = match choice {
                Page::Open => "Open CLI",
                Page::Setup => "New team",
                Page::Map(_) => "Team map",
            };
            let color = if page == choice || self.hover == Some(hit) {
                t.text()
            } else {
                t.secondary(0.72)
            };
            self.hit(hit, segment(i));
            p.centered(
                segment(i),
                label,
                if small { 12. } else { 13. },
                W::MEDIUM,
                color,
            );
        }
        let title_h = if small { 0. } else { 48. };
        let hint_h = if r.h >= 320. || (matches!(page, Page::Map(_)) && !small) {
            34.
        } else {
            0.
        };
        let x = r.x + pad;
        let y = top.bottom() + title_h + if small { 5. } else { 0. };
        let body = Rect::new(
            x,
            y,
            r.w - 2. * pad,
            (r.bottom() - pad - hint_h - y).max(0.),
        );
        if !small {
            let title = Rect::new(x + 6., top.bottom() + 2., body.w - 12., title_h - 2.);
            let (label, folder) = match page {
                Page::Open => ("Open in", &self.agents.project),
                Page::Setup => ("Team in", &self.agents.project),
                Page::Map(id) => (
                    "Team in",
                    desk.team(id)
                        .map_or(&self.agents.project, |team| &team.directory),
                ),
            };
            let name = crate::terminal::short_path(folder);
            let w = p.text(title, label, 13., W::NORMAL, t.secondary(0.69)) + 6.;
            p.identifier(
                Rect::new(title.x + w, title.y, title.w - w, title.h),
                &name,
                13.,
                W::MEDIUM,
                t.text(),
            );
        }
        let mut hint = match page {
            Page::Open if self.agents.available.is_empty() => "",
            Page::Open => "↑ ↓   Choose        Enter   Open        Tab   New team",
            Page::Setup if !self.agents.setup.automated => "Each tab runs its CLI in your shell.",
            Page::Setup if self.agents.setup.edits => {
                "Workers may change files in this shared directory."
            }
            Page::Setup => "The manager assigns work and collects replies.",
            Page::Map(_) => "Choose a thread to view its conversation.",
        };
        match page {
            Page::Open => self.draw_agent_list(body, p),
            Page::Setup => self.draw_team_setup(body, p),
            Page::Map(manager) => {
                if let Some(team) = desk.team(manager) {
                    self.draw_team_graph(body, team, desk.reduced_motion, p);
                    hint = if team.setup.edits {
                        "Workers can edit    ·    Select a thread to open it"
                    } else {
                        "Read only    ·    Select a thread to open it"
                    };
                } else {
                    p.centered(
                        body,
                        "This team has ended",
                        14.,
                        W::MEDIUM,
                        t.secondary(0.72),
                    );
                }
            }
        }
        if hint_h > 0. {
            let footer = Rect::new(body.x + 6., body.bottom() + 5., body.w - 12., hint_h - 2.);
            p.text(footer, hint, 12., W::NORMAL, t.secondary(0.68));
        }
        p.alpha = 1.;
    }

    fn draw_agent_list(&mut self, r: Rect, p: &mut Paint) {
        let count = self.agents.available.len();
        if count == 0 {
            p.centered(
                r.offset(0., -12.),
                "No agent CLI found on PATH",
                14.,
                W::MEDIUM,
                p.theme.text(),
            );
            p.centered(
                r.offset(0., 13.),
                "Install Codex or Claude Code to get started.",
                12.,
                W::NORMAL,
                p.theme.secondary(0.76),
            );
            return;
        }
        let rows = ((r.h / 28.).floor() as usize).clamp(1, count);
        let row = r.h / rows as f32;
        self.choice = self.choice.min(count - 1);
        let first = self.menu_scroll.reveal(self.choice, count, rows);
        let t = p.theme;
        let line = |i: usize| Rect::new(r.x, r.y + i as f32 * row, r.w, row);
        let selection = line(self.choice - first);
        let target = Pose::new(selection, 1., 0.);
        let focus = self.motion.animate(Key::Choice, target, target, 110.).rect;
        p.round(focus, radius::CONTROL, t.ink(0.135));
        for i in 0..rows {
            let provider = self.agents.available[first + i];
            let frame = line(i);
            let here = i + first == self.choice;
            let hit = Target::Agent(Hit::Open(provider));
            let hot = self.hover == Some(hit);
            self.hit(hit, frame);
            if hot && !here {
                p.round(frame, radius::CONTROL, t.ink(0.105));
            }
            let color = if here || hot { t.text() } else { t.ink(0.88) };
            let reserve = if frame.w >= 248. { 132. } else { 52. };
            let name = Rect::new(frame.x + 12., frame.y, frame.w - reserve, frame.h);
            p.text(
                name,
                provider.label(),
                14.,
                if here { W::SEMIBOLD } else { W::MEDIUM },
                color,
            );
            if here || hot {
                if frame.w >= 248. {
                    let label = provider.command();
                    let w = p.measure(label, 12., W::NORMAL).ceil() + 2.;
                    p.text(
                        Rect::new(frame.right() - 40. - w, frame.y, w, frame.h),
                        label,
                        12.,
                        W::NORMAL,
                        t.secondary(0.73),
                    );
                }
                p.icon(
                    Icon::Return,
                    Rect::new(frame.right() - 38., frame.y, 34., frame.h),
                    16.,
                    t.secondary(0.84),
                );
            }
        }
        self.menu_scroll.draw_thumb(p, r, row);
    }

    fn draw_team_setup(&mut self, r: Rect, p: &mut Paint) {
        let t = p.theme;
        let setup = self.agents.setup;
        let gap = if r.h < 190. { 3. } else { 7. };
        let fields = if setup.automated { 5 } else { 4 };
        let height = ((r.h - fields as f32 * gap) / (fields + 1) as f32).max(1.);
        let row = |i| Rect::new(r.x, r.y + i as f32 * (height + gap), r.w, height);
        let small = r.w < 345. || height < 30.;
        let font = if small { 12. } else { 13. };
        let edge = if small { 80. } else { 126. };
        for (i, label) in ["Manager", "Workers", "Count", "Mode", "Access"]
            .into_iter()
            .take(fields)
            .enumerate()
        {
            let box_ = row(i);
            let control = Rect::new(box_.x + edge, box_.y, box_.w - edge - 2., box_.h);
            let fg = if self.choice == i {
                t.text()
            } else {
                t.secondary(0.75)
            };
            p.text(
                Rect::new(box_.x + 6., box_.y, edge - 6., box_.h),
                label,
                font,
                W::MEDIUM,
                fg,
            );
            if i == self.choice {
                p.round(
                    Rect::new(box_.x - 3., box_.cy() - 6., 2., 12.),
                    1.,
                    t.accent,
                );
            }
            let count = if i == 2 { MAX_WORKERS } else { 2 };
            let piece = (control.w - 4.) / count as f32;
            for n in 0..count {
                let segment = Rect::new(
                    control.x + 2. + piece * n as f32,
                    control.y + 2.,
                    piece,
                    control.h - 4.,
                );
                let provider = [Provider::Codex, Provider::Claude][n.min(1)];
                let (item, selected, hit) = match i {
                    0 | 1 => (
                        ["Codex", "Claude"][n].to_owned(),
                        (if i == 0 { setup.manager } else { setup.worker }) == provider,
                        Hit::Provider(i == 0, provider),
                    ),
                    2 => ((n + 1).to_string(), n + 1 == setup.count, Hit::Count(n + 1)),
                    3 => (
                        ["CLI tabs", "Automated"][n].to_owned(),
                        setup.automated == (n == 1),
                        Hit::Automated(n == 1),
                    ),
                    _ => (
                        ["Read only", "Edit files"][n].to_owned(),
                        setup.edits == (n == 1),
                        Hit::Edits(n == 1),
                    ),
                };
                let hit = Target::Agent(hit);
                self.hit(hit, segment);
                if selected {
                    let pose = Pose::new(segment, 1., 0.);
                    let mark = self
                        .motion
                        .animate(Key::Segment(101 + i), pose, pose, 145.)
                        .rect;
                    p.round(mark, radius::SMALL, t.ink(0.165));
                } else if self.hover == Some(hit) {
                    p.round(segment, radius::SMALL, t.ink(0.08));
                }
                let color = if selected {
                    t.text()
                } else {
                    t.secondary(0.68)
                };
                p.centered(segment, &item, font, W::MEDIUM, color);
            }
        }
        let button = row(fields);
        let hit = Target::Agent(Hit::Create);
        if let Some(missing) = self.agents.missing() {
            p.round(button, radius::CONTROL, t.ink(0.12));
            p.centered(
                button,
                &format!("Install {} to continue", missing.command()),
                font,
                W::MEDIUM,
                t.secondary(0.73),
            );
        } else {
            let hover = self.hover == Some(hit) || self.choice == fields;
            let bg = if hover { t.text() } else { t.ink(0.91) };
            p.round(button, radius::CONTROL, bg);
            p.centered(
                button,
                if setup.automated {
                    "Create automated team"
                } else {
                    "Open terminals"
                },
                font,
                W::SEMIBOLD,
                t.background,
            );
            if button.w > 310. {
                p.text(
                    Rect::new(button.right() - 62., button.y, 56., button.h),
                    "Ctrl ↵",
                    12.,
                    W::MEDIUM,
                    mix(t.background, bg, 0.26),
                );
            }
            self.hit(hit, button);
        }
    }
}
