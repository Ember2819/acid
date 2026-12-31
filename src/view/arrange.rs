//! Reorganizing a terminal moves the PTY's identity in the layout tree. A drag
//! only mutates the tree on release, so cancelling never reparents a process.
use super::*;
use crate::{layout::Edge, theme::mix};
use gpui::FontWeight;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Drop {
    Edge(Id, Edge),
    Swap(Id),
    Tab(Id),
    NewTab,
}

impl Drop {
    fn label(self) -> &'static str {
        match self {
            Drop::Edge(_, Edge::Left) => "Split left",
            Drop::Edge(_, Edge::Right) => "Split right",
            Drop::Edge(_, Edge::Top) => "Split above",
            Drop::Edge(_, Edge::Bottom) => "Split below",
            Drop::Swap(_) => "Swap panes",
            Drop::Tab(_) => "Join tab",
            Drop::NewTab => "Move to new tab",
        }
    }
}

fn region(r: Rect, x: f32, y: f32) -> (Option<Edge>, Rect) {
    let u = (x - r.x) / r.w;
    let v = (y - r.y) / r.h;
    let spans = [
        (Edge::Left, u),
        (Edge::Right, 1. - u),
        (Edge::Top, v),
        (Edge::Bottom, 1. - v),
    ];
    let (edge, d) = spans
        .into_iter()
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
    if d > 0.26 {
        return (None, r);
    }
    let half = match edge {
        Edge::Left => Rect::new(r.x, r.y, r.w * 0.5, r.h),
        Edge::Right => Rect::new(r.cx(), r.y, r.w * 0.5, r.h),
        Edge::Top => Rect::new(r.x, r.y, r.w, r.h * 0.5),
        Edge::Bottom => Rect::new(r.x, r.cy(), r.w, r.h * 0.5),
    };
    (Some(edge), half)
}

impl View {
    fn drop_zone(&self, source: Id, x: f32, y: f32, desk: &Workspace) -> Option<(Drop, Rect)> {
        let from = desk.layout.tab_for(source)?;
        if let Some(hit) = self.hits.iter().rev().find(|h| h.bounds.contains(x, y)) {
            match hit.target {
                Target::Tab(t) | Target::TabMenu(t) | Target::Preview(t) => {
                    let dest = desk.layout.tabs.iter().find(|tab| tab.id == t)?;
                    if dest.id != desk.layout.tabs[from].id {
                        let bounds = self
                            .hits
                            .iter()
                            .find(|h| h.target == Target::Tab(t))
                            .map_or(hit.bounds, |h| h.bounds);
                        return Some((Drop::Tab(dest.active), bounds));
                    }
                }
                Target::Action(Action::New) if desk.layout.tabs[from].tree.ids().len() > 1 => {
                    return Some((Drop::NewTab, hit.bounds));
                }
                _ => {}
            }
        }
        for &(id, r) in &self.positions {
            if id == source || !r.contains(x, y) {
                continue;
            }
            let (edge, rect) = region(r, x, y);
            let drop = edge
                .map(|side| Drop::Edge(id, side))
                .unwrap_or(Drop::Swap(id));
            return Some((drop, rect));
        }
        None
    }

    pub(super) fn draw_drag(&mut self, desk: &Workspace, p: &mut Paint) {
        if let Some(Drag::Tab(drag)) = self.drag {
            return self.draw_tab_drag(drag, desk, p);
        }
        let Some(Drag::Arrange {
            source,
            x,
            y,
            moved: true,
            ..
        }) = self.drag
        else {
            return;
        };
        let hint = if let Some((drop, r)) = self.drop_zone(source, x, y, desk) {
            let outline = self.motion.rect(Key::Drop, r, r, 98.).inset(3.);
            p.alpha = 0.18;
            p.round(outline, 5., p.theme.accent);
            p.alpha = 0.9;
            let frame = gpui::fill(crate::paint::bounds(outline), crate::paint::ink(0, 0.))
                .border_widths(px(1.))
                .border_color(crate::paint::ink(p.theme.accent, 0.9))
                .corner_radii(px(5.));
            p.window.paint_quad(frame);
            drop.label()
        } else {
            "Move pane"
        };
        let w = p.measure(hint, 12., FontWeight::MEDIUM) + 22.;
        let r = Rect::new(x + 13., y + 14., w, 29.).clamp_inside(self.size.inset(5.));
        p.alpha = 1.;
        p.shadow(r, 6., 10., 0.23);
        p.panel(
            r,
            6.,
            p.theme.panel(),
            Some(mix(p.theme.background, p.theme.foreground, 0.24)),
        );
        p.centered(r, hint, 12., FontWeight::MEDIUM, p.theme.text());
    }

    pub(super) fn drop_pane(&mut self, id: Id, x: f32, y: f32, desk: &mut Workspace) {
        let Some((drop, _)) = self.drop_zone(id, x, y, desk) else {
            return;
        };
        let modified = match drop {
            Drop::Edge(other, side) => desk.layout.move_pane(id, other, side),
            Drop::Swap(other) => desk.layout.swap_panes(id, other),
            Drop::Tab(other) => desk.layout.move_pane(id, other, Edge::Right),
            Drop::NewTab => desk.layout.break_out(id),
        };
        if modified {
            self.zoomed = false;
            self.reveal_tab = true;
            desk.focus(id);
            if matches!(self.mode, Mode::Grid(_)) {
                self.mode = Mode::Grid(id);
            }
        }
    }

    pub(super) fn move_divider(&mut self, desk: &mut Workspace, id: Id, direction: Edge) {
        let (opposite, axis) = match direction {
            Edge::Left => (Edge::Right, Axis::Columns),
            Edge::Right => (Edge::Left, Axis::Columns),
            Edge::Top => (Edge::Bottom, Axis::Rows),
            Edge::Bottom => (Edge::Top, Axis::Rows),
        };
        if self.dividers.iter().any(|d| d.axis == axis) {
            let layout = &mut desk.layout;
            if !layout.resize_pane(id, direction, 0.05) {
                layout.resize_pane(id, opposite, -0.05);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn intent_is_spatial_and_center_swaps() {
        let pane = Rect::new(20., 80., 1200., 200.);
        assert_eq!(
            region(pane, 620., 83.),
            (Some(Edge::Top), Rect::new(20., 80., 1200., 100.))
        );
        assert_eq!(region(pane, 1215., 160.).0, Some(Edge::Right));
        assert_eq!(region(pane, 560., 166.), (None, pane));
    }
}
