//! The destination is revealed only while Ctrl is held. A program can make
//! the visible text of an OSC 8 link say anything, so always show the URL.
use super::*;
use crate::text_index::{Link, row_spans};
use gpui::{FontWeight as W, Modifiers};

/// Hovering, clicking and redrawing must agree on this, or a click could follow
/// a link that was never shown.
pub(super) fn reveals_links(keys: Modifiers) -> bool {
    keys.control && !keys.alt && !keys.shift && !keys.platform
}

impl View {
    pub(super) fn refresh_link(&mut self, window: &Window, cx: &mut Context<Self>) {
        let pos = window.mouse_position();
        let next = self.pointer_link(pos.x.into(), pos.y.into(), window, cx);
        // If output replaces the destination during a press, stay cancelled even
        // if the previous destination happens to come back before release.
        if next != self.link {
            self.link_press = None;
        }
        self.link = next;
    }

    fn pointer_link(&self, x: f32, y: f32, window: &Window, cx: &App) -> Option<(Id, Link)> {
        if !reveals_links(window.modifiers())
            || self.menu.is_some()
            || self.drag.is_some()
            || !window.is_window_active()
            || !window.is_window_hovered()
        {
            return None;
        }
        let Target::Pane(id) = self.at(x, y)? else {
            return None;
        };
        let surface = self
            .surfaces
            .iter()
            .find(|s| s.id == id && s.body.contains(x, y))?;
        let (col, row, _) = surface.cell(x, y);
        let terminal = self.workspace.read(cx).terms.get(&id)?;
        Some((id, terminal.link(col, row)?))
    }

    pub(super) fn track_link_press(&mut self, x: f32, y: f32) {
        if let Some((px, py)) = self.link_press
            && ((px - x).abs() > 4. || (py - y).abs() > 4.)
        {
            self.link_press = None;
        }
    }

    pub(super) fn release_link(
        &mut self,
        e: &gpui::MouseUpEvent,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let (x, y) = (e.position.x.into(), e.position.y.into());
        self.track_link_press(x, y);
        if self.link_press.take().is_some()
            && e.button == MouseButton::Left
            && reveals_links(e.modifiers)
            && let Some(current) = self.pointer_link(x, y, w, cx)
            && self.link.as_ref() == Some(&current)
        {
            cx.open_url(&current.1.url);
        }
    }

    pub(super) fn draw_link(&self, p: &mut Paint) {
        let Some((id, link)) = &self.link else { return };
        let Some(surface) = self.surfaces.iter().find(|s| s.id == *id) else {
            return;
        };
        let body = surface.body;
        let m = surface.metrics;
        let columns = (body.w / m.width + 0.001) as usize;
        let rows = (body.h / m.height + 0.001) as usize;
        p.clip(body, |p| {
            for (line, span) in row_spans(link.start, link.end, columns)
                .skip((-link.start.line.0).max(0) as usize)
                .take(rows)
            {
                let x = body.x + span.start as f32 * m.width;
                let y = body.y + (line.0 + 1) as f32 * m.height - 1.;
                p.round(
                    Rect::new(x, y, span.len() as f32 * m.width, 1.),
                    0.,
                    p.theme.accent,
                );
            }
        });
        // Give the host priority over the path. In a narrow window the end
        // of a long domain is more informative than its first subdomain.
        let room = (self.size.w - 48.).clamp(1., 720.);
        let host = p.fit_suffix(&link.origin, room, 12., W::SEMIBOLD);
        let tail = link.tail();
        let tail: std::borrow::Cow<'_, str> = if host != link.origin {
            "".into()
        } else if tail.len() > 512 {
            format!("{}…", &tail[..tail.floor_char_boundary(512)]).into()
        } else {
            tail.into()
        };
        let host_w = p.measure(&host, 12., W::SEMIBOLD).ceil();
        let width = (host_w + p.measure(&tail, 12., W::MEDIUM)).ceil().min(room) + 24.;
        let at_bottom = f32::from(p.window.mouse_position().y) > self.size.bottom() - 54.;
        let y = if at_bottom {
            self.size.y + 10.
        } else {
            self.size.bottom() - 40.
        };
        let box_ = Rect::new(self.size.x + 12., y, width, 30.);
        p.shadow(box_, 6., 10., 0.25);
        p.panel(box_, 6., p.theme.panel(), Some(p.theme.ink(0.18)));
        let mut label = box_.inset(10.);
        p.text(label, &host, 12., W::SEMIBOLD, p.theme.text());
        label.x += host_w;
        label.w -= host_w;
        p.text(label, &tail, 12., W::MEDIUM, p.theme.secondary(0.78));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_control_reveals_links() {
        let control = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert!(reveals_links(control));
        assert!(!reveals_links(Modifiers::default()));
        for other in [
            Modifiers {
                alt: true,
                ..control
            },
            Modifiers {
                shift: true,
                ..control
            },
            Modifiers {
                platform: true,
                ..control
            },
        ] {
            assert!(!reveals_links(other));
        }
    }
}
