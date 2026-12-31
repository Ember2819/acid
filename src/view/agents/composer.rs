use super::*;
use gpui::{TextAlign, TextRun, WrappedLine, point};

const LINE: f32 = 20.;

/// A cached layout of a thread's draft. Positioning, vertical cursor motion
/// and IME candidate placement share the same shaped lines as the renderer.
pub(in crate::view) struct Text {
    source: String,
    width: f32,
    color: u32,
    lines: Vec<WrappedLine>,
    height: f32,
    origin: (f32, f32),
}

impl Text {
    fn new(source: &str, width: f32, p: &Paint) -> Self {
        let color = p.theme.text();
        let style = TextRun {
            len: source.len(),
            font: p.fonts.ui.clone(),
            color: crate::paint::ink(color, 1.),
            ..Default::default()
        };
        let lines = p
            .window
            .text_system()
            .shape_text(
                source.to_owned().into(),
                px(14.),
                &[style],
                Some(px(width.max(1.))),
                None,
            )
            .unwrap_or_default()
            .into_vec();
        let height = lines
            .iter()
            .map(|line| f32::from(line.size(px(LINE)).height))
            .sum();
        Self {
            source: source.to_owned(),
            width,
            color,
            lines,
            height,
            origin: (0., 0.),
        }
    }

    fn position(&self, index: usize) -> (f32, f32) {
        let mut start = 0;
        let mut y = 0.;
        for line in &self.lines {
            if index <= start + line.len() {
                let v = line
                    .position_for_index(index - start, px(LINE))
                    .unwrap_or_default();
                return (v.x.into(), y + f32::from(v.y));
            }
            start += line.len() + 1;
            y += f32::from(line.size(px(LINE)).height);
        }
        (0., y)
    }

    fn index(&self, x: f32, mut y: f32) -> usize {
        if y < 0. {
            return 0;
        }
        let mut start = 0;
        for line in &self.lines {
            let h = f32::from(line.size(px(LINE)).height);
            if y < h {
                let position = point(px(x.max(0.)), px(y));
                return start
                    + line
                        .closest_index_for_position(position, px(LINE))
                        .unwrap_or_else(|i| i);
            }
            start += line.len() + 1;
            y -= h;
        }
        self.source.len()
    }

    fn draw(&mut self, p: &mut Paint, area: Rect, edit: &menu::Editor, active: bool) -> ime::Field {
        let (x, y) = self.position(edit.caret());
        let offset = (y + LINE - area.h).max(0.);
        self.origin = (area.x, area.y - offset);
        let caret = Rect::new(area.x + x, area.y + y - offset + 1., 1.5, 18.);
        p.clip(area, |p| {
            let mut top = area.y - offset;
            for line in &self.lines {
                let h = f32::from(line.size(px(LINE)).height);
                if top >= area.bottom() {
                    break;
                }
                if top + h > area.y {
                    if active && edit.selected_all() {
                        p.round(
                            Rect::new(area.x, top, area.w.min(line.width().into()), h),
                            3.,
                            p.theme.ink(0.22),
                        );
                    }
                    let _ = line.paint(
                        point(px(area.x), px(top)),
                        px(LINE),
                        TextAlign::Left,
                        None,
                        p.window,
                        p.cx,
                    );
                }
                top += h;
            }
            if active && !edit.selected_all() {
                p.round(caret, 0.75, p.theme.accent);
            }
        });
        if self.height > area.h {
            p.scroll_thumb(area, offset, (self.height - area.h - offset).max(0.));
        }
        ime::Field { caret, area }
    }
}

fn padding(width: f32) -> f32 {
    (width * 0.024).clamp(7., 18.)
}

impl View {
    pub(in crate::view) fn place_agent_caret(&mut self, id: Id, x: f32, y: f32) {
        if self.menu == Some(Menu::Message(id))
            && let Some(text) = self.agents.layouts.get(&id)
            && self.edit.value() == text.source
        {
            self.edit
                .place(text.index(x - text.origin.0, y - text.origin.1));
        }
    }

    pub(in crate::view) fn composer_key(
        &mut self,
        id: Id,
        k: &Keystroke,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        if self.selected(desk) != id || desk.managed_member(id).is_none() {
            self.hide_menu(desk);
            return;
        }
        match k.key.as_str() {
            "escape" => self.hide_menu(desk),
            "c" if k.modifiers == gpui::Modifiers::control() && !self.edit.selected_all() => {
                desk.stop_team(id, cx);
            }
            "enter" if !k.modifiers.shift => self.send_draft(id, desk, cx),
            "up" | "down" => {
                if let Some(layout) = self.agents.layouts.get(&id)
                    && self.edit.value() == layout.source
                {
                    let (x, y) = layout.position(self.edit.caret());
                    let dy = if k.key == "up" { -LINE } else { LINE };
                    self.edit.place(layout.index(x, y + dy + LINE * 0.5));
                }
            }
            _ => self.edit.edit(k, cx),
        }
    }

    pub(super) fn send_draft(&mut self, id: Id, desk: &mut Workspace, cx: &mut Context<Workspace>) {
        if self.menu != Some(Menu::Message(id))
            || self.selected(desk) != id
            || !self.edit.ready()
            || self.edit.value().trim().is_empty()
        {
            return;
        }
        match desk.send_message(id, self.edit.value(), cx) {
            Ok(()) => {
                self.hide_menu(desk);
                self.agents.drafts.remove(&id);
                self.agents.layouts.remove(&id);
            }
            Err(err) => self.flash(err.to_string(), cx),
        }
    }

    pub(in crate::view) fn agent_footer_height(
        &mut self,
        id: Id,
        width: f32,
        height: f32,
        p: &Paint,
    ) -> f32 {
        if width < 86. || height < 76. {
            return 0.;
        }
        let full = height >= 180.;
        let source = if self.menu == Some(Menu::Message(id)) {
            self.edit.value()
        } else {
            self.agents.drafts.get(&id).map_or("", menu::Editor::value)
        };
        let available = width - 2. * padding(width) - 64.;
        if source.is_empty() {
            self.agents.layouts.remove(&id);
        } else if self.agents.layouts.get(&id).is_none_or(|layout| {
            layout.source != source || layout.width != available || layout.color != p.theme.text()
        }) {
            self.agents
                .layouts
                .insert(id, Text::new(source, available, p));
        }
        if full {
            let rows = ((height - 140.) / LINE).floor().clamp(1., 5.);
            let text_h = self
                .agents
                .layouts
                .get(&id)
                .map_or(LINE, |l| l.height)
                .clamp(LINE, rows * LINE);
            76. + text_h
        } else {
            56.
        }
    }

    pub(in crate::view) fn draw_agent_footer(
        &mut self,
        id: Id,
        r: Rect,
        active: bool,
        desk: &Workspace,
        p: &mut Paint,
    ) {
        let Some(team) = desk.team(id) else {
            return;
        };
        let Some(member) = team.member(id) else {
            return;
        };
        let t = p.theme;
        let pad = padding(r.w);
        let busy = team.running.is_some();
        let full = r.h >= 95.;
        let inset = if full { 40. } else { 0. };
        let box_ = Rect::new(r.x + pad, r.y + inset, r.w - pad * 2., r.h - inset - 12.);
        if full {
            let bar = Rect::new(box_.x, r.y, box_.w, 36.);
            self.draw_thread_bar(bar, member, team, desk.reduced_motion, p);
        }

        let focus = active && self.menu == Some(Menu::Message(id));
        let write = Target::Agent(Hit::Compose(id));
        let edge = if focus {
            mix(t.ink(0.2), t.accent, 0.67)
        } else if self.hover == Some(write) {
            t.ink(0.34)
        } else {
            t.ink(0.17)
        };
        p.panel(box_, radius::TILE, t.raised(), Some(edge));
        self.hit(write, box_);
        let button = Rect::new(box_.right() - 37., box_.bottom() - 37., 30., 30.);
        let input = Rect::new(box_.x + 14., box_.y + 12., box_.w - 62., box_.h - 24.);
        let edit = if focus {
            Some(&self.edit)
        } else {
            self.agents.drafts.get(&id)
        };
        let editing = focus && p.window.is_window_active();
        let filled = edit.is_some_and(|e| e.ready() && !e.value().trim().is_empty());
        let input = edit.map_or(input, |edit| edit.draw_paste_status(p, input));
        let field = if let (Some(edit), Some(layout)) = (edit, self.agents.layouts.get_mut(&id)) {
            layout.draw(p, input, edit, editing)
        } else {
            let hint = if busy {
                "Draft a follow-up…"
            } else if member.number == 0 {
                "Message the manager…"
            } else {
                "Message this worker…"
            };
            p.text(
                input.offset(3., 0.),
                hint,
                14.,
                W::NORMAL,
                t.secondary(0.59),
            );
            let caret = Rect::new(input.x, input.cy() - 9., 1.5, 18.);
            if editing {
                p.round(caret, 0.75, t.accent);
            }
            ime::Field { caret, area: input }
        };
        if active && (focus || self.menu.is_none()) {
            self.ime.field = Some(field);
        }
        let hit = if busy { Hit::Stop(id) } else { Hit::Submit(id) };
        let hot = self.hover == Some(Target::Agent(hit));
        let lit = busy || filled;
        let face = if lit {
            if hot { t.text() } else { t.ink(0.91) }
        } else {
            t.ink(if hot { 0.22 } else { 0.13 })
        };
        p.round(button, radius::CONTROL, face);
        if busy {
            p.round(button.center(10., 10.), 2.5, t.background);
        } else {
            p.icon(
                Icon::Send,
                button,
                17.,
                if lit { t.background } else { t.secondary(0.62) },
            );
        }
        if busy || filled {
            self.hit(Target::Agent(hit), button);
        }
    }

    fn draw_thread_bar(
        &mut self,
        bar: Rect,
        member: &Member,
        team: &Team,
        reduced: bool,
        p: &mut Paint,
    ) {
        let t = p.theme;
        let here = member.pane;
        let can_focus = self.single.is_none();
        let compact = bar.w < 400.;
        let map = Rect::new(bar.x, bar.y, if compact { 66. } else { 139. }, bar.h);
        if can_focus {
            let hit = Target::Agent(Hit::Map(here));
            if self.hover == Some(hit) {
                p.round(map, radius::CONTROL, t.raised());
            }
            self.hit(hit, map);
        }
        graph::miniature(
            p,
            Rect::new(map.x + 5., map.y + 3., 57., 30.),
            team,
            reduced,
        );
        if !compact {
            p.text(
                Rect::new(map.x + 66., map.y, 72., map.h),
                if can_focus { "Team map" } else { "Team" },
                12.,
                W::MEDIUM,
                t.secondary(0.82),
            );
        }
        let mut end = bar.right();
        if member.number != 0 && can_focus && bar.w >= 295. {
            let manager = Rect::new(end - 102., bar.y, 102., bar.h);
            let hit = Target::Agent(Hit::Focus(team.manager()));
            if self.hover == Some(hit) {
                p.round(manager, radius::CONTROL, t.raised());
            }
            p.icon(
                Icon::Back,
                Rect::new(manager.x, bar.y, 30., bar.h),
                15.,
                t.secondary(0.82),
            );
            p.text(
                Rect::new(manager.x + 31., bar.y, 68., bar.h),
                "Manager",
                12.,
                W::MEDIUM,
                t.secondary(0.82),
            );
            self.hit(hit, manager);
            end = manager.x - 6.;
        } else if bar.w > 510. {
            let workers = team.members.len() - 1;
            let access = if team.setup.edits {
                "Edit files"
            } else {
                "Read only"
            };
            let label = format!(
                "{} {}   ·   {access}",
                workers,
                if workers == 1 { "worker" } else { "workers" }
            );
            let width = p.measure(&label, 12., W::NORMAL) + 3.;
            p.text(
                Rect::new(end - width, bar.y, width, bar.h),
                &label,
                12.,
                W::NORMAL,
                t.secondary(0.66),
            );
            end -= width + 12.;
        }
        let from = map.right() + 10.;
        let text = if member.detail.is_empty() || member.phase == Phase::Failed {
            member.phase.label()
        } else {
            &member.detail
        };
        if end - from > 32. {
            p.round(Rect::new(from, bar.cy() - 7., 1., 14.), 0., t.ink(0.22));
            p.text(
                Rect::new(from + 13., bar.y, end - from - 13., bar.h),
                text,
                12.,
                W::MEDIUM,
                status(member, t),
            );
        }
    }
}
