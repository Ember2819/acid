use super::*;
use gpui::{TextAlign, TextRun, WrappedLine, point};

const LINE: f32 = 20.;
/// The line about the team above the field.
const BAR: f32 = 34.;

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
    pub(super) fn new(source: &str, width: f32, p: &Paint) -> Self {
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
                px(TEXT),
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

    pub(super) fn height(&self) -> f32 {
        self.height
    }

    /// Whether this is still the layout of a draft.
    pub(super) fn fits(&self, source: &str, width: f32, p: &Paint) -> bool {
        self.source == source && self.width == width && self.color == p.theme.text()
    }

    /// The place in the draft under the pointer.
    pub(super) fn hit(&self, source: &str, x: f32, y: f32) -> Option<usize> {
        (self.source == source).then(|| self.index(x - self.origin.0, y - self.origin.1))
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

    pub(super) fn draw(
        &mut self,
        p: &mut Paint,
        area: Rect,
        edit: &menu::Editor,
        active: bool,
    ) -> ime::Field {
        let (x, y) = self.position(edit.caret());
        let offset = (y + LINE - area.h).max(0.);
        self.origin = (area.x, area.y - offset);
        let caret = Rect::new(area.x + x, area.y + y - offset + 2., 1.5, 16.);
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
                            2.,
                            p.theme.ink(0.24),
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
                p.round(caret, 0., p.theme.accent);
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
            && let Some(at) = text.hit(self.edit.value(), x, y)
        {
            self.edit.place(at);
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
        } else if self
            .agents
            .layouts
            .get(&id)
            .is_none_or(|layout| !layout.fits(source, available, p))
        {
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
            BAR + 20. + 12. + text_h
        } else {
            52.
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
        let full = r.h >= 82.;
        let inset = if full { BAR } else { 0. };
        let box_ = Rect::new(r.x + pad, r.y + inset, r.w - pad * 2., r.h - inset - 12.);
        p.rule(r.x, r.y, r.w);
        if full {
            let bar = Rect::new(box_.x, r.y + 1., box_.w, BAR - 1.);
            self.draw_thread_bar(bar, member, team, desk, p);
        }

        let focus = active && self.menu == Some(Menu::Message(id));
        let write = Target::Agent(Hit::Compose(id));
        p.field(box_);
        self.hit(write, box_);
        let button = Rect::new(box_.right() - 32., box_.bottom() - 34., 28., 28.);
        let input = Rect::new(box_.x + 12., box_.y + 10., box_.w - 64., box_.h - 20.);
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
            p.body(input.offset(3., 0.), hint, t.dim(true));
            let caret = Rect::new(input.x, input.cy() - 8., 1.5, 16.);
            if editing {
                p.round(caret, 0., t.accent);
            }
            ime::Field { caret, area: input }
        };
        if active && (focus || self.menu.is_none()) {
            self.ime.field = Some(field);
        }
        // Without a message there is nothing to press.
        if busy || filled {
            let hit = Target::Agent(if busy { Hit::Stop(id) } else { Hit::Submit(id) });
            p.selected(button);
            self.icon_button(p, button, if busy { Icon::Stop } else { Icon::Send }, hit);
        }
    }

    fn draw_thread_bar(
        &mut self,
        bar: Rect,
        member: &Member,
        team: &Team,
        desk: &Workspace,
        p: &mut Paint,
    ) {
        let t = p.theme;
        let can_focus = self.single.is_none();
        let link = |view: &mut Self, p: &mut Paint, x: f32, icon, label, hit| {
            let width = p.measure(label, NOTE, W::NORMAL).ceil();
            let slot = Rect::new(x, bar.cy() - 12., width + 38., 24.).rounded();
            let hit = Target::Agent(hit);
            if can_focus {
                if view.hover == Some(hit) {
                    p.hovered(slot);
                }
                view.hit(hit, slot);
            }
            let sign = Rect::new(slot.x + 8., bar.y, 14., bar.h);
            p.icon(icon, sign, 14., t.dim(false));
            let text = Rect::new(sign.right() + 8., bar.y, width + 2., bar.h);
            p.note(text, label, t.secondary(0.86));
            slot
        };
        let label = if can_focus { "Team map" } else { "Team" };
        let map = link(
            self,
            p,
            bar.x - 8.,
            Icon::Agents,
            label,
            Hit::Map(member.pane),
        );
        let mut end = bar.right();
        if member.number != 0 && can_focus && bar.w >= 295. {
            let width = p.measure("Manager", NOTE, W::NORMAL).ceil() + 30.;
            let hit = Hit::Focus(team.manager());
            link(self, p, end - width, Icon::Up, "Manager", hit);
            end -= width + 14.;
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
            end = bar.x + p.note_end(bar, &label, t.dim(false));
        }
        let from = map.right() + 8.;
        let (doing, text) = activity(desk, member);
        if end - from > 32. {
            let slot = Rect::new(from, bar.y, end - from, bar.h);
            p.note(slot, &text, status_color(doing, t, false));
        }
    }
}
