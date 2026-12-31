//! The destination is revealed only while Ctrl is held. A program can make
//! the visible text of an OSC 8 link say anything, so always show the URL.
use super::*;
use crate::text_index::{link_at, row_spans};
use gpui::FontWeight as W;

impl View {
    pub(super) fn refresh_link(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.link = None;
        let keys = window.modifiers();
        if !keys.control
            || keys.alt
            || keys.shift
            || keys.platform
            || self.menu.is_some()
            || self.drag.is_some()
            || !window.is_window_active()
        {
            return;
        }
        let pos = window.mouse_position();
        let (x, y) = (pos.x.into(), pos.y.into());
        let Some(Target::Pane(id)) = self.at(x, y) else {
            return;
        };
        let Some(surface) = self
            .surfaces
            .iter()
            .find(|s| s.id == id && s.body.contains(x, y))
        else {
            return;
        };
        let (col, row, _) = surface.cell(x, y);
        self.link = self.workspace.update(cx, |desk, _| {
            let term = desk.terms.get_mut(&id)?;
            let screen = term.screen();
            let link = link_at(&screen.cells, screen.size.columns, row, col).or_else(|| {
                if row != 0 && row + 1 < screen.size.rows {
                    return None;
                }
                let mut link = term.link(col, row)?;
                link.start.line.0 += screen.offset as i32;
                link.end.line.0 += screen.offset as i32;
                Some(link)
            })?;
            Some((id, link))
        });
    }

    pub(super) fn draw_link(&self, p: &mut Paint) {
        let Some((id, link)) = &self.link else { return };
        let Some(surface) = self.surfaces.iter().find(|s| s.id == *id) else {
            return;
        };
        let body = surface.body;
        let m = surface.metrics;
        let columns = (body.w / m.width) as usize;
        p.clip(body, |p| {
            for (line, span) in row_spans(link.start, link.end, columns) {
                let x = body.x + span.start as f32 * m.width;
                let y = body.y + (line.0 + 1) as f32 * m.height - 1.;
                p.round(
                    Rect::new(x, y, span.len() as f32 * m.width, 1.),
                    0.,
                    p.theme.accent,
                );
            }
        });
        let text = &link.url[..link.url.floor_char_boundary(link.url.len().min(512))];
        let width = (p.measure(text, 12., W::MEDIUM) + 24.)
            .ceil()
            .min(self.size.w - 24.);
        let at_bottom = f32::from(p.window.mouse_position().y) > self.size.bottom() - 54.;
        let y = if at_bottom {
            self.size.y + 10.
        } else {
            self.size.bottom() - 40.
        };
        let box_ = Rect::new(self.size.x + 12., y, width, 30.);
        p.shadow(box_, 6., 10., 0.25);
        p.panel(box_, 6., p.theme.panel(), Some(p.theme.ink(0.18)));
        p.text(box_.inset(9.), text, 12., W::MEDIUM, p.theme.text());
    }
}
