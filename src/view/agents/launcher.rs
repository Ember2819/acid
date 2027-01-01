use super::{
    graph::{SIGN, Tree, draw_sign},
    *,
};

const BAR: f32 = FIELD;
/// The words above the two lists of the builder.
const HEAD: f32 = 24.;

impl View {
    pub(in crate::view) fn draw_launcher(&mut self, desk: &Workspace, p: &mut Paint) {
        let area = self.size.inset(6.);
        let page = self.agents.page;
        let team = match page {
            Page::Map(manager) => desk.team(manager),
            _ => None,
        };
        let count = self.agents.available.len();
        let top = BAR + 1. + GUTTER;
        let offered = page == Page::Open && self.agents.skill != Skill::Known;
        let runner = page == Page::Open && !self.agents.available.is_empty() && area.h >= 200.;
        let foot = (usize::from(offered) + usize::from(runner)) as f32 * BAR;
        let (width, height) = match page {
            Page::Open => (440., count.max(2) as f32 * ROW + GUTTER + foot),
            Page::Setup => (
                560.,
                HEAD + self.builder_rows() as f32 * ROW + 10. + 2. * BAR + self.trust_height(),
            ),
            Page::Map(_) => (680., team.map_or(80., |team| self.map_height(team, desk))),
        };
        let mut target = area.center(width, top + height);
        // The upper edge stays in place while the pages change below it.
        target.y = self.drop(area);
        let target = target.clamp_inside(area);
        let pop = self.motion.animate(
            Key::Menu,
            Pose::new(target.offset(0., -6.), 0., 0.),
            Pose::new(target, 1., 1.),
            155.,
        );
        let r = pop.rect.rounded();
        self.hit(Target::Dismiss, self.size);
        self.hit(Target::Menu, r);
        p.alpha = pop.alpha;
        p.surface(r);
        let folder = team.map_or(&self.agents.project, |team| &team.directory);
        let bar = Rect::new(r.x, r.y, r.w, BAR);
        self.draw_pages(bar, &crate::terminal::short_path(folder), p);
        p.rule(r.x + 1., r.y + BAR, r.w - 2.);
        let body = Rect::new(r.x, r.y + top, r.w, (r.h - top).max(0.));
        p.clip(r, |p| match page {
            Page::Open => {
                let list = Rect::new(
                    r.x + GUTTER,
                    body.y,
                    r.w - 2. * GUTTER,
                    (body.h - GUTTER - foot).max(0.),
                );
                self.draw_agent_list(list, p);
                if runner {
                    let y = r.bottom() - foot;
                    let t = p.theme;
                    p.rule(r.x + 1., y, r.w - 2.);
                    let row = Rect::new(
                        r.x + GUTTER,
                        y + GUTTER,
                        r.w - 2. * GUTTER,
                        BAR - 2. * GUTTER,
                    );
                    let hit = Target::Agent(Hit::Page(Page::Setup));
                    self.hit(hit, row);
                    if self.hover == Some(hit) {
                        p.hovered(row);
                    }
                    let icon = Rect::new(r.x + INSET, row.y, SIGN, row.h);
                    p.icon(Icon::Agents, icon, SIGN, t.accent);
                    let label = Rect::new(
                        icon.right() + 9.,
                        row.y,
                        r.w - 2. * INSET - SIGN - 9.,
                        row.h,
                    );
                    let w = p.note_end(label, "T", t.dim(false));
                    p.title(Rect { w, ..label }, "Set up a team", t.text());
                }
                if offered {
                    let line = Rect::new(r.x, r.bottom() - BAR, r.w, BAR);
                    self.draw_skill(line, p);
                }
            }
            Page::Setup => self.draw_builder(body, p),
            Page::Map(_) => match team {
                Some(team) => self.draw_map_page(body, team, desk, p),
                None => {
                    let line = Rect::new(r.x + INSET, body.y, r.w - 2. * INSET, ROW);
                    p.body(line, "This team has ended", p.theme.dim(false));
                }
            },
        });
        p.alpha = 1.;
    }

    /// Below the agents, for those that run outside of a team.
    fn draw_skill(&mut self, r: Rect, p: &mut Paint) {
        let t = p.theme;
        p.rule(r.x + 1., r.y, r.w - 2.);
        let row = Rect::new(
            r.x + GUTTER,
            r.y + 1. + GUTTER,
            r.w - 2. * GUTTER,
            r.h - 1. - 2. * GUTTER,
        );
        let line = Rect::new(r.x + INSET, row.y, r.w - 2. * INSET, row.h);
        if self.agents.skill == Skill::Added {
            let check = Rect::new(line.x, line.y, SIGN, line.h);
            p.icon(Icon::Check, check, 14., t.dim(false));
            let text = Rect::new(line.x + SIGN + 9., line.y, line.w - SIGN - 9., line.h);
            p.body(text, "Skill installed", t.dim(false));
            return;
        }
        let hit = Target::Agent(Hit::Skill);
        self.hit(hit, row);
        if self.hover == Some(hit) {
            p.hovered(row);
        }
        let left = p.note_end(line, "S", t.dim(false));
        p.body(Rect { w: left, ..line }, "Install agent skill", t.text());
    }

    /// The pages by name, with the folder beside them.
    fn draw_pages(&mut self, r: Rect, folder: &str, p: &mut Paint) {
        let t = p.theme;
        let pages: Vec<_> = self.agents.pages().collect();
        let label = |page: &Page| match page {
            Page::Open => "Open agent",
            Page::Setup => "New team",
            Page::Map(_) => "Team map",
        };
        let pad = INSET - 6.;
        let widths = pages.iter().map(|page| {
            let text = p.measure(label(page), TEXT, W::NORMAL).ceil() + 1.;
            text + 2. * pad
        });
        let widths: Vec<_> = widths.collect();
        let scale = ((r.w - 12.) / widths.iter().sum::<f32>()).min(1.);
        let mut x = r.x + 6.;
        let mut slots = vec![];
        for width in widths {
            slots.push(Rect::new(x, r.y + 7., width * scale, r.h - 14.));
            x += width * scale + 2.;
        }
        let at = pages.iter().position(|page| *page == self.agents.page);
        // Relative, since the whole panel moves and grows as well.
        let chosen = slots[at.unwrap_or(0)].offset(-r.x, -r.y);
        let thumb = self.motion.rect(Key::Segment(100), chosen, chosen, 130.);
        p.selected(thumb.offset(r.x, r.y).rounded());
        for (page, slot) in pages.iter().zip(slots) {
            let hit = Target::Agent(Hit::Page(*page));
            self.hit(hit, slot);
            let lit = self.agents.page == *page || self.hover == Some(hit);
            let color = if lit { t.text() } else { t.dim(false) };
            p.centered(slot, label(page), TEXT, W::NORMAL, color);
        }
        let width = p.measure("Skills & MCP", TEXT, W::NORMAL).ceil() + 36.;
        if r.right() - x > width + 5. {
            let slot = Rect::new(x + 4., r.y + 7., width, r.h - 14.);
            let hit = Target::Agent(Hit::Inventory);
            self.hit(hit, slot);
            if self.hover == Some(hit) {
                p.hovered(slot);
            }
            p.icon(
                Icon::Book,
                Rect::new(slot.x + 6., slot.y, 16., slot.h),
                15.,
                t.dim(false),
            );
            p.body(
                Rect::new(slot.x + 27., slot.y, slot.w - 32., slot.h),
                "Skills & MCP",
                t.text(),
            );
            x = slot.right();
        }
        let space = r.right() - INSET - x - 16.;
        if space > 60. {
            let width = (p.measure(folder, NOTE, W::NORMAL).ceil() + 1.).min(space);
            let slot = Rect::new(r.right() - INSET - width, r.y, width, r.h);
            p.identifier(slot, folder, NOTE, W::NORMAL, t.dim(false));
        }
    }

    fn draw_agent_list(&mut self, r: Rect, p: &mut Paint) {
        let count = self.agents.available.len();
        let t = p.theme;
        if count == 0 {
            let line = Rect::new(r.x + INSET - GUTTER, r.y, r.w - 2. * INSET, ROW);
            p.body(line, "No agent CLI found on PATH", t.text());
            let hint = "Install Codex, Claude Code or OpenCode to get started.";
            p.note(line.offset(0., 22.), hint, t.dim(false));
            return;
        }
        let rows = ((r.h / ROW).round() as usize).clamp(1, count);
        self.choice = self.choice.min(count - 1);
        let first = self.menu_scroll.reveal(self.choice, count, rows);
        let line = |i: usize| Rect::new(r.x, r.y + i as f32 * ROW, r.w, ROW);
        let target = line(self.choice - first).offset(-r.x, -r.y);
        let focus = self.motion.rect(Key::Choice, target, target, 90.);
        p.selected(focus.offset(r.x, r.y));
        for i in 0..rows {
            let provider = self.agents.available[first + i];
            let frame = line(i);
            let here = i + first == self.choice;
            let hit = Target::Agent(Hit::Open(provider));
            self.hit(hit, frame);
            if self.hover == Some(hit) && !here {
                p.hovered(frame);
            }
            let sign = Rect::new(frame.x + INSET - GUTTER, frame.y, SIGN, frame.h);
            draw_sign(p, sign, provider);
            let x = sign.right() + 9.;
            let text = Rect::new(x, frame.y, frame.right() - INSET + GUTTER - x, frame.h);
            let left = p.note_end(text, provider.command(), t.dim(here));
            p.body(Rect { w: left, ..text }, provider.label(), t.text());
        }
        self.menu_scroll.draw_thumb(p, r, ROW);
    }

    /// Both lists of the builder keep their place while the team grows.
    fn builder_rows(&self) -> usize {
        (MAX_WORKERS + 1).max(self.agents.available.len())
    }

    fn trust_height(&self) -> f32 {
        if self.agents.setup.has_codex_workers() {
            BAR
        } else {
            0.
        }
    }

    /// The new team looks the way its map will, next to the CLIs for whoever
    /// is selected in it.
    fn draw_builder(&mut self, r: Rect, p: &mut Paint) {
        let t = p.theme;
        let setup = self.agents.setup;
        let spots = spots(&setup);
        self.choice = self.choice.min(spots.len() - 1);
        let spot = spots[self.choice];
        let foot = Rect::new(r.x, r.bottom() - BAR, r.w, BAR);
        let workspace = foot.offset(0., -BAR - self.trust_height());
        let lists = Rect::new(
            r.x + GUTTER,
            r.y + HEAD,
            r.w - 2. * GUTTER,
            (workspace.y - r.y - HEAD - 4.).max(0.),
        );
        let middle = (lists.x + lists.w * 0.56).round();
        let left = Rect {
            w: middle - GUTTER - lists.x,
            ..lists
        };
        let right = Rect::new(
            middle + 1. + GUTTER,
            lists.y,
            lists.right() - middle - 1. - GUTTER,
            lists.h,
        );
        let role = |number| match number {
            0 => "Manager".into(),
            n => format!("Worker {n}"),
        };
        let head = |r: Rect| Rect::new(r.x + INSET - GUTTER, r.y - HEAD, r.w - 20., HEAD - 4.);
        p.note(head(left), "Team", t.dim(false));
        let whose = format!("{} runs", role(self.agents.member));
        p.note(head(right), &whose, t.dim(false));
        let rule = Rect::new(middle, r.y - GUTTER, 1., workspace.y - r.y + GUTTER);
        p.tint(rule, 0., parts::EDGE);

        let workers = setup.workers().len();
        let full = workers == MAX_WORKERS;
        let tree = Tree::new(left, workers + 1 + usize::from(!full));
        let member = tree.rows[self.agents.member];
        let place = match spot {
            Spot::Add => tree.rows[workers + 1],
            _ => member,
        };
        let place = place.offset(-r.x, -r.y);
        let focus = self.motion.rect(Key::Choice, place, place, 90.);
        if matches!(spot, Spot::Member(_) | Spot::Add) {
            p.selected(focus.offset(r.x, r.y));
        } else {
            p.hovered(member);
        }
        let names = p.measure("Worker 4", TEXT, W::NORMAL).ceil() + 14.;
        for number in 0..=workers {
            let row = tree.rows[number];
            let hit = Target::Agent(Hit::Member(number));
            let remove = Target::Agent(Hit::RemoveWorker(number));
            let here = number == self.agents.member;
            let hot = self.hover == Some(hit) || self.hover == Some(remove);
            self.hit(hit, row);
            if hot && !here {
                p.hovered(row);
            }
            let provider = setup.member(number);
            let sign = tree.sign(number);
            draw_sign(p, sign, provider);
            let mut text = Rect::new(sign.right() + 9., row.y, names, row.h);
            p.body(text, &role(number), t.text());
            // In one column below each other, although the manager is further left.
            text.x = tree.sign(1).right() + 9. + names;
            text.w = row.right() - 30. - text.x;
            p.body(text, provider.label(), t.dim(here));
            if number > 0 && workers > 1 && (hot || here) {
                let slot = Rect::new(row.right() - 24., row.cy() - 10., 20., 20.).rounded();
                self.icon_button(p, slot, Icon::Remove, remove);
            }
        }
        if !full {
            let row = tree.rows[workers + 1];
            let hit = Target::Agent(Hit::AddWorker);
            let hot = self.hover == Some(hit);
            self.hit(hit, row);
            if hot && spot != Spot::Add {
                p.hovered(row);
            }
            let sign = tree.sign(workers + 1);
            let lit = hot || spot == Spot::Add;
            let color = if lit { t.text() } else { t.dim(false) };
            p.icon(Icon::Plus, sign, 13., color);
            let x = sign.right() + 9.;
            let text = Rect::new(x, row.y, row.right() - x - 8., row.h);
            p.body(text, "Add worker", color);
        }
        self.draw_providers(right, p);
        p.rule(r.x + 1., foot.y, r.w - 2.);
        let row = workspace;
        p.rule(r.x + 1., row.y, r.w - 2.);
        let items = [
            ("Shared folder", Target::Agent(Hit::Worktrees(false))),
            ("Git worktrees", Target::Agent(Hit::Worktrees(true))),
        ];
        let width = p.values_width(&items).min(row.w - 12.);
        let slot = Rect::new(row.x + 6., row.y + 7., width, 26.);
        if spot == Spot::Worktrees {
            p.hovered(slot.inset(-2.));
        }
        self.values(
            p,
            slot,
            &items,
            usize::from(setup.worktrees),
            Key::Segment(104),
            row,
        );
        p.note_end(
            Rect::new(
                slot.right() + 8.,
                row.y,
                row.right() - slot.right() - 22.,
                row.h,
            ),
            if setup.worktrees {
                "One branch per worker from HEAD"
            } else {
                "All workers use the same files"
            },
            t.dim(false),
        );
        if setup.has_codex_workers() {
            let row = foot.offset(0., -BAR);
            p.rule(r.x + 1., row.y, r.w - 2.);
            let items = [
                ("Ask first", Target::Agent(Hit::AutoApprove(false))),
                ("Auto-approve", Target::Agent(Hit::AutoApprove(true))),
            ];
            let width = p.values_width(&items).min(row.w - 12.);
            let slot = Rect::new(row.x + 6., row.y + 7., width, 26.);
            if spot == Spot::AutoApprove {
                p.hovered(slot.inset(-2.));
            }
            self.values(
                p,
                slot,
                &items,
                usize::from(setup.auto_approve),
                Key::Segment(105),
                row,
            );
            let note = if setup.auto_approve {
                "Codex worker folders · settings can run code"
            } else {
                "Folder trust for Codex workers"
            };
            p.note_end(
                Rect::new(
                    slot.right() + 8.,
                    row.y,
                    row.right() - slot.right() - 22.,
                    row.h,
                ),
                note,
                t.dim(false),
            );
        }
        self.draw_create(foot, spot, p);
    }

    /// The CLIs on this computer, with a check at the one the member uses.
    fn draw_providers(&mut self, r: Rect, p: &mut Paint) {
        let t = p.theme;
        let current = self.agents.setup.member(self.agents.member);
        let list = self.agents.available.clone();
        if list.is_empty() {
            let line = Rect::new(r.x + INSET - GUTTER, r.y, r.w - 20., ROW);
            p.body(line, "No agent CLI found on PATH", t.dim(false));
            return;
        }
        let row = (r.h / list.len() as f32).min(ROW);
        for (i, provider) in list.into_iter().enumerate() {
            let frame = Rect::new(r.x, r.y + i as f32 * row, r.w, row);
            let hit = Target::Agent(Hit::Assign(provider));
            let hot = self.hover == Some(hit);
            self.hit(hit, frame);
            if hot {
                p.hovered(frame);
            }
            let sign = Rect::new(frame.x + INSET - GUTTER, frame.y, SIGN, frame.h);
            draw_sign(p, sign, provider);
            let x = sign.right() + 9.;
            let end = frame.right() - INSET + GUTTER;
            let text = Rect::new(x, frame.y, end - 22. - x, frame.h);
            let lit = provider == current || hot;
            let color = if lit { t.text() } else { t.dim(false) };
            p.body(text, provider.label(), color);
            if provider == current {
                let check = Rect::new(end - 14., frame.y, 14., frame.h);
                p.icon(Icon::Check, check, 14., t.text());
            }
        }
    }

    fn draw_create(&mut self, r: Rect, spot: Spot, p: &mut Paint) {
        let t = p.theme;
        let setup = self.agents.setup;
        let line = Rect::new(r.x + INSET, r.y, r.w - INSET - 6., r.h);
        let end = if let Some(missing) = self.agents.missing() {
            let label = format!("Install {} to continue", missing.command());
            line.x + p.note_end(line, &label, t.dim(false))
        } else {
            let hit = Target::Agent(Hit::Create);
            let end = self.button(p, line, "Open team", hit, Tone::Main);
            if spot == Spot::Create {
                let button = Rect::new(end + 4., line.cy() - BUTTON * 0.5, 0., BUTTON);
                let width = line.right() - button.x;
                p.hovered(Rect { w: width, ..button }.rounded());
            }
            end
        };
        let mut x = r.x + INSET - 8.;
        let mut choice =
            |view: &mut Self, p: &mut Paint, key, here, items: [(&str, Hit); 2], at| {
                let items = items.map(|(label, hit)| (label, Target::Agent(hit)));
                let width = p.values_width(&items);
                let slot = Rect::new(x, r.cy() - 12., width, 24.).rounded();
                if slot.right() > end - 8. {
                    return;
                }
                if here {
                    p.hovered(slot.inset(-2.));
                }
                view.values(p, slot, &items, at, key, slot);
                x = slot.right() + 12.;
            };
        if setup.can_automate() {
            let items = [
                ("Native CLI", Hit::Automated(false)),
                ("CLI + batch", Hit::Automated(true)),
            ];
            let at = usize::from(setup.automated);
            choice(self, p, Key::Segment(101), spot == Spot::Mode, items, at);
        }
        if setup.automated {
            let items = [
                ("Read only", Hit::Edits(false)),
                ("Worker edits", Hit::Edits(true)),
            ];
            let at = usize::from(setup.edits);
            choice(self, p, Key::Segment(102), spot == Spot::Access, items, at);
        }
    }
}
