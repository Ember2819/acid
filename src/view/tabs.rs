//! A single rail shared by tab navigation and the live preview strip.
use super::{
    glide::{Glide, Rail, Step},
    parts::BUTTON,
    *,
};
use crate::{activity::Mark, icons::Icon, layout::Tab};
use gpui::FontWeight as W;

const ARROW: f32 = 24.;
/// Of the vertical tabs.
const SIDE_ROW: f32 = 32.;
/// The fill behind the tabs of agents that work together.
const TOGETHER: f32 = 0.05;

/// Tabs next to each other whose agents work together.
fn teammates(desk: &Workspace) -> Vec<std::ops::Range<usize>> {
    if desk.teams.is_empty() && desk.agent_parents.is_empty() {
        return vec![];
    }
    let lead = |tab: &Tab| tab.tree.ids().into_iter().find_map(|id| desk.lead(id));
    let leads: Vec<_> = desk.layout.tabs.iter().map(lead).collect();
    let runs = leads.chunk_by(|a, b| a.is_some() && a == b);
    let mut start = 0;
    let runs = runs.map(|run| {
        start += run.len();
        start - run.len()..start
    });
    runs.filter(|run| run.len() > 1).collect()
}

/// Leave breathing room around the active tab, including next to the
/// session menu and action buttons. The entire slot remains clickable.
fn tab_face(r: Rect) -> Rect {
    Rect::new(r.x + 3., r.y + 4., r.w - 6., r.h - 8.)
}

fn tab_color(t: crate::theme::Theme) -> u32 {
    if crate::theme::dark(t.background) {
        t.ink(0.105)
    } else {
        0xffffff
    }
}

fn selected_tab(p: &mut Paint, slot: Rect) {
    let face = tab_face(slot);
    p.shadow(face, 9., 4., 0.25);
    p.panel(face, 9., tab_color(p.theme), Some(p.theme.ink(0.17)));
}

/// Keep layout and hit testing on the same moving rail. Previews paint after
/// the terminal so opening them never moves the text underneath the pointer.
pub(super) struct PreviewStrip {
    track: Rect,
    left: f32,
    slot: f32,
}

#[derive(Clone, Copy)]
pub(super) struct TabDrag {
    pub id: Id,
    pub original: usize,
    pub start: (f32, f32),
    pub current: (f32, f32),
    pub frame: Rect,
    pub vertical: bool,
    pub moved: bool,
}

pub(super) fn moved(start: (f32, f32), x: f32, y: f32) -> bool {
    (x - start.0).hypot(y - start.1) > 5.
}

impl TabDrag {
    pub(super) fn past_threshold(&self, x: f32, y: f32) -> bool {
        moved(self.start, x, y)
    }

    pub(super) fn detached(&self, x: f32, y: f32) -> bool {
        if self.vertical {
            x - self.start.0 > 170.
        } else {
            y - self.start.1 > 80.
        }
    }

    /// The place under the pointer. Until the tab tears off, it follows the pointer only
    /// along the rail, so drifting sideways must not lose the drop. Beyond the ends, a
    /// rail that scrolls does so instead, and otherwise the nearest end is meant.
    pub(super) fn place(
        &self,
        slots: &[(usize, Rect)],
        scrolls: bool,
        x: f32,
        y: f32,
    ) -> Option<usize> {
        if self.detached(x, y) {
            return None;
        }
        let at = if self.vertical { y } else { x };
        let span = |r: &Rect| {
            if self.vertical {
                (r.y, r.bottom())
            } else {
                (r.x, r.right())
            }
        };
        let shown = || slots.iter().filter(|(_, r)| r.w >= 1. && r.h >= 1.);
        let (first, last) = (shown().next()?, shown().next_back()?);
        if scrolls && !(span(&first.1).0..span(&last.1).1).contains(&at) {
            return None;
        }
        let distance = |r: &Rect| {
            let (start, end) = span(r);
            (start - at).max(at - end).max(0.)
        };
        shown()
            .min_by(|a, b| distance(&a.1).total_cmp(&distance(&b.1)))
            .map(|&(i, _)| i)
    }
}

impl View {
    pub(super) fn draw_tab_drag(&mut self, drag: TabDrag, desk: &Workspace, p: &mut Paint) {
        if !drag.moved {
            return;
        }
        let Some(tab) = desk.layout.tabs.iter().find(|t| t.id == drag.id) else {
            return;
        };
        let (x, y) = drag.current;
        let (sx, sy) = drag.start;
        let mut frame = drag.frame.offset(x - sx, y - sy).rounded();
        let tear = drag.detached(x, y);
        if !tear {
            if drag.vertical {
                frame.x = drag.frame.x;
            } else {
                frame.y = drag.frame.y;
            }
        }
        frame = frame.clamp_inside(self.size);
        let t = p.theme;
        p.surface(frame);
        if tear {
            p.icon(
                Icon::External,
                Rect::new(frame.x + 10., frame.y, 18., frame.h),
                15.,
                t.text(),
            );
            p.title(
                Rect::new(frame.x + 36., frame.y, frame.w - 42., frame.h),
                "Pop out",
                t.text(),
            );
        } else {
            self.draw_tab(tab, frame, Rect::default(), true, desk, p);
        }
    }
}

#[derive(Clone, Copy)]
struct Track {
    session: f32,
    tools: f32,
    width: f32,
    visible: usize,
    arrows: bool,
}

impl Track {
    const TOOLS_AT: f32 = 560.;
    const NAME_AT: f32 = 700.;

    fn fit(width: f32, title: f32, count: usize) -> Self {
        const NEW: f32 = 46.;
        const SHORT: f32 = 48.;
        const FULL: f32 = 123.;
        let long = (title + 80.).clamp(108., 165.);
        let session = if width < Self::NAME_AT { SHORT } else { long };
        let tools = if width < Self::TOOLS_AT { 44. } else { FULL };
        let space = width - session - tools - NEW;
        // As more controls become visible, spend spare space on wider tabs
        // until the next breakpoint. No tab can disappear as the window grows.
        let budget = if width < Self::TOOLS_AT {
            space.min(Self::TOOLS_AT - SHORT - FULL - NEW)
        } else if width < Self::NAME_AT {
            space.min(Self::NAME_AT - long - FULL - NEW)
        } else {
            space
        };
        let min = 98. + 30. * ((budget - 360.) / 280.).clamp(0., 1.);
        let arrows = count as f32 * min > budget;
        let reserved = if arrows { ARROW * 2. } else { 0. };
        let visible = (((budget - reserved) / min) as usize).clamp(1, count);
        Self {
            session,
            tools,
            width: ((space - reserved) / visible as f32).clamp(40., 194.),
            visible,
            arrows,
        }
    }

    fn start(self, previous: f32, count: usize, reveal: Option<usize>) -> f32 {
        let mut first = (previous / self.width).round() as usize;
        if let Some(index) = reveal {
            first = first
                .min(index)
                .max((index + 1).saturating_sub(self.visible));
        }
        first.min(count - self.visible) as f32 * self.width
    }
}

impl View {
    /// Another tab closing can push the selected one off the rail, or select a different
    /// one. Keep it in view, unless the user had scrolled away from it.
    fn follow_selected(&mut self, desk: &Workspace) {
        let (id, index) = (desk.layout.current().id, desk.layout.index);
        if let Some((old, place, shown)) = self.tab_place
            && self.drag.is_none()
            && (old != id || (place != index && shown))
        {
            self.reveal_tab = true;
        }
    }

    /// Scroll the rail in use while a dragged tab is held at one of its ends, moving
    /// that tab along. Returns a tab to bring into view, if any.
    fn auto_scroll(
        &mut self,
        key: Key,
        area: Rect,
        slot: f32,
        max: f32,
        desk: &mut Workspace,
    ) -> Option<usize> {
        let vertical = key == Key::SideScroll;
        let position = |desk: &Workspace, id| desk.layout.tabs.iter().position(|t| t.id == id);
        let drag = match self.drag {
            Some(Drag::Tab(d)) if d.moved && d.vertical == vertical => Some(d),
            _ => None,
        };
        let Some((d, from)) = drag.and_then(|d| Some((d, position(desk, d.id)?))) else {
            // After a drop or a cancelled drag, come to rest with that tab in view.
            let last = self.glide.take().filter(|g| g.active);
            return if self.reveal_tab {
                Some(desk.layout.index)
            } else {
                last.and_then(|g| position(desk, g.tab))
            };
        };
        let (x, y) = d.current;
        let (at, start, across, edge) = if vertical {
            (y, d.start.1, x, area.right())
        } else {
            (x, d.start.0, y, area.bottom())
        };
        let (begin, length) = if vertical {
            (area.y, area.h)
        } else {
            (area.x, area.w)
        };
        let rail = Rail {
            start: begin,
            length,
            slot,
            count: desk.layout.tabs.len(),
            max,
        };
        // Forgive a little drift, but don't scroll on the way to a new window.
        let at = (across < edge + 16. && !d.detached(x, y)).then_some(at);
        let now = self.motion.now;
        let mut glide = self
            .glide
            .filter(|g| g.tab == d.id)
            .unwrap_or_else(|| Glide::new(d.id, now));
        // The rail changed under the drag, for example with the window's size.
        glide.active &= !self.reveal_tab;
        let step = glide.step(rail, start, at, desk.reduced_motion, now);
        self.glide = Some(glide);
        match (step, at) {
            (Step::By(by), Some(at)) => {
                self.tab_offset = self.motion.glide(key, by, max);
                let to = rail.index(at, self.tab_offset);
                desk.layout.move_tab(from, to);
                let forward = at > begin + length * 0.5;
                self.motion.running |= if forward {
                    self.tab_offset < max
                } else {
                    self.tab_offset > 0.
                };
                None
            }
            (step, _) => {
                self.motion.running |= matches!(step, Step::Wait);
                self.reveal_tab.then_some(from)
            }
        }
    }

    pub(super) fn draw_toolbar(
        &mut self,
        desk: &mut Workspace,
        p: &mut Paint,
        bar: Rect,
    ) -> PreviewStrip {
        let compact = bar.w < Track::NAME_AT;
        let tiny = bar.w < Track::TOOLS_AT;
        let count = desk.layout.tabs.len();
        let name_width = if tiny {
            0.
        } else {
            p.measure(&desk.name, 13., W::MEDIUM)
        };
        let team = desk.team(desk.layout.focused());
        let panel = team.is_some()
            && bar.w >= agents::MIN_WIDTH
            && self.size.h >= agents::MIN_HEIGHT + draw::BAR
            && matches!(desk.layout.current().tree, crate::layout::Tree::Leaf(_));
        let reserved = if panel { 36. } else { 0. };
        let mut layout = Track::fit(bar.w - reserved, name_width, count);
        if !desk.teams.is_empty() {
            layout.width = layout.width.min(148.);
        }
        let start = layout.session;
        let right = bar.right() - layout.tools;
        p.round(bar, 0., p.theme.base());

        let y = bar.cy() - BUTTON * 0.5;
        let slot = |x: f32| Rect::new(x + 2., y, BUTTON, BUTTON);
        self.session(desk, p, Rect::new(6., y, start - 12., BUTTON), !compact);

        let tools = [
            (Action::Overview, Icon::Grid),
            (Action::Commands, Icon::More),
        ];
        if !tiny {
            let split = Target::Action(Action::Split(Axis::Columns));
            self.icon_button(p, slot(right + 3.), Icon::Columns, split);
        }
        for (index, (action, icon)) in tools.into_iter().enumerate() {
            if tiny && index > 0 {
                break;
            }
            let offset = if tiny { 0. } else { 37. + index as f32 * 36. };
            self.icon_button(p, slot(right + offset), icon, Target::Action(action));
        }
        if panel {
            let b = slot(right - reserved);
            if !self.agents.hide_workspace {
                p.selected(b);
            }
            self.icon_button(
                p,
                b,
                Icon::Panel,
                Target::Agent(agents::Hit::ToggleWorkspace),
            );
        }
        let w = layout.width;
        let shift = if layout.arrows { ARROW } else { 0. };
        let track = Rect::new(start + shift, bar.y, w * layout.visible as f32, bar.h);
        let max = (count - layout.visible) as f32 * w;
        let in_use = !self.sidebar(desk);
        if in_use {
            self.follow_selected(desk);
        }
        let reveal = if in_use {
            self.auto_scroll(Key::Scroll, track, w, max, desk)
        } else {
            self.reveal_tab.then_some(desk.layout.index)
        };
        let index = desk.layout.index;
        let offset = if in_use && self.glide.is_some_and(|g| g.active) {
            self.tab_offset.clamp(0., max)
        } else {
            layout.start(self.tab_offset, count, reveal)
        };
        if in_use {
            self.max_offset = max;
            self.tab_offset = offset;
            self.tab_step = w;
            let at = index as f32 * w - offset;
            let shown = at > -1. && at + w < track.w + 1.;
            self.tab_place = Some((desk.layout.current().id, index, shown));
        }
        let scroll = self.motion.follow(Key::Scroll, offset, 170.);
        let left = track.x - scroll;
        self.hit(Target::Strip, track);
        if layout.arrows {
            for (forward, x, icon, enabled) in [
                (false, start, Icon::Left, offset > 0.5),
                (true, track.right(), Icon::Right, offset + 0.5 < max),
            ] {
                let a = Rect::new(x, bar.y, ARROW, bar.h);
                let target = Target::ScrollTabs(forward);
                let hot = enabled && self.hover == Some(target);
                // At its end an arrow does nothing. It must not turn into the title bar,
                // where a second click would maximize the window.
                self.hit(if enabled { target } else { Target::Strip }, a);
                let ink = match (hot, enabled) {
                    (true, _) => 1.,
                    (_, true) => 0.76,
                    _ => 0.28,
                };
                p.icon(icon, a, 14., p.theme.ink(ink));
            }
        }
        let end = track.right() + shift;
        self.icon_button(p, slot(end + 5.), Icon::Plus, Target::Action(Action::New));
        if right - reserved - end >= 78. {
            let agents = Target::Action(Action::Agents);
            self.icon_button(p, slot(end + 37.), Icon::Agents, agents);
        }
        if !tiny && right - reserved - end >= 120. {
            self.icon_button(
                p,
                slot(right - reserved - 33.),
                Icon::Inbox,
                Target::Action(Action::Inbox),
            );
        }
        // Both highlight and tabs are animated in track coordinates. Translating
        // them by the same scroll offset keeps the highlight behind its label.
        // The rail itself fades in after the overview. Only a new tab slides.
        let enter = if self.motion.has(Key::Highlight) {
            8.
        } else {
            0.
        };
        let hi = Rect::new(index as f32 * w, 0., w, track.h);
        let hi = self
            .motion
            .rect(Key::Highlight, hi, hi, 198.)
            .offset(left, track.y)
            .rounded();
        p.clip(track, |p| {
            let teams = teammates(desk);
            selected_tab(p, hi);
            for (i, tab) in desk.layout.tabs.iter().enumerate() {
                let dest = Rect::new(i as f32 * w, 0., w, track.h);
                // Reorder by logical slots, not by last frame's moving labels.
                // A mouse can send several events between two frames.
                if in_use {
                    self.tab_slots
                        .push((i, track.intersect(dest.offset(left, track.y))));
                }
                let pos =
                    self.motion
                        .rect(Key::Tab(tab.id, false), dest.offset(enter, 0.), dest, 198.);
                let slot = pos.offset(left, track.y).rounded();
                let visible = track.intersect(slot);
                if visible.w < 0.5
                    || matches!(self.drag,Some(Drag::Tab(d)) if d.moved && d.id==tab.id)
                {
                    continue;
                }
                let active = index == i;
                let joined = teams.iter().any(|run| run.start < i && i < run.end);
                let beside = active || i == index + 1 || (slot.x - hi.cx()).abs() <= hi.w * 0.5;
                if i > 0 && !beside && !joined {
                    p.tint(Rect::new(slot.x, slot.cy() - 7., 1., 14.), 0., parts::EDGE);
                }
                self.draw_tab(tab, slot, visible, active, desk, p);
            }
        });
        PreviewStrip {
            track,
            left,
            slot: w,
        }
    }

    pub(super) fn draw_previews(
        &mut self,
        rail: PreviewStrip,
        progress: f32,
        desk: &mut Workspace,
        p: &mut Paint,
    ) {
        let PreviewStrip {
            track,
            left,
            slot: w,
        } = rail;
        let height = ((w - 6.) / 1.7 + 15.)
            .min(self.size.h * 0.26)
            .clamp(50., 134.)
            .round();
        let expanded = (height * progress).round();
        if expanded < 1. {
            return;
        }
        // Anchor the tray to the visible tabs. Slide a full-size panel out
        // from the rail so the thumbnails keep their size as it opens.
        let strip = Rect::new(track.x, track.bottom(), track.w, expanded);
        let tray = Rect::new(track.x - 4., strip.bottom() - height, track.w + 8., height);
        let below = Rect::new(0., track.bottom(), self.size.w, height + 32.);
        self.hit(Target::Strip, tray.intersect(below));
        if let Some((anchor, _)) = self.tab_hint.as_mut() {
            anchor.h = anchor.h.max(strip.bottom() - anchor.y);
        }
        p.clip(below, |p| {
            p.shadow(tray, radius::SURFACE, 13., 0.24 * progress);
            p.panel(
                tray,
                radius::SURFACE,
                p.theme.base(),
                Some(p.theme.ink(0.15)),
            );
        });
        p.clip(strip, |p| {
            p.alpha *= progress;
            let mut parts = Vec::new();
            let mut dividers = Vec::new();
            for i in 0..desk.layout.tabs.len() {
                let r = Rect::new(
                    left + i as f32 * w + 3.,
                    strip.bottom() - height + 7.,
                    w - 6.,
                    height - 15.,
                )
                .rounded();
                let visible = strip.intersect(r);
                if visible.w < 1. || visible.h < 1. {
                    continue;
                }
                let tab = &desk.layout.tabs[i];
                let hot = matches!(
                    self.hover,
                    Some(Target::Tab(id) | Target::TabClose(id) | Target::Preview(id))
                        if tab.id == id
                );
                let line = p.theme.ink(if hot { 0.4 } else { 0.12 });
                p.panel(r, radius::ITEM, p.theme.background, Some(line));
                self.hit(Target::Preview(tab.id), visible);
                parts.clear();
                dividers.clear();
                tab.tree.layout(r.inset(5.), &mut parts, &mut dividers);
                for &(id, viewport) in &parts {
                    let screen = desk.terms.get_mut(&id).unwrap().screen();
                    let opacity = if hot { 1. } else { 0.82 };
                    let metrics = desk.metrics(p.window.scale_factor());
                    if let Some(image) = desk.miniature(id, &screen, p.theme) {
                        let bg = p.theme.background;
                        p.preview(viewport, image, metrics.width, 0., opacity, bg);
                    } else {
                        let m = metrics.preview(viewport, screen.size);
                        p.terminal(viewport, &screen, m, false, opacity);
                    }
                }
            }
        });
    }

    pub(super) fn draw_sidebar(&mut self, desk: &mut Workspace, p: &mut Paint, r: Rect) {
        p.round(r, 0., p.theme.base());

        let find = self.mode == Mode::Tabs && matches!(self.menu, Some(Menu::Find(_)));
        let line = |y: f32| Rect::new(r.x + 6., y + (draw::BAR - BUTTON) * 0.5, r.w - 12., BUTTON);
        if !find {
            let top = line(r.y);
            let new = Rect::new(top.right() - BUTTON, top.y, BUTTON, BUTTON);
            let panel = self.agents.hide_workspace
                && desk.team(desk.layout.focused()).is_some()
                && self.size.w - r.w >= agents::MIN_WIDTH
                && r.h >= agents::MIN_HEIGHT
                && matches!(desk.layout.current().tree, crate::layout::Tree::Leaf(_));
            let end = if panel {
                let slot = new.offset(-BUTTON, 0.);
                self.icon_button(
                    p,
                    slot,
                    Icon::Panel,
                    Target::Agent(agents::Hit::ToggleWorkspace),
                );
                slot.x
            } else {
                new.x
            };
            self.session(
                desk,
                p,
                Rect::new(top.x, top.y, end - top.x - 4., top.h),
                true,
            );
            self.icon_button(p, new, Icon::Plus, Target::Action(Action::New));
        }
        let bottom = line(r.bottom() - draw::BAR);
        for (i, (action, icon)) in [
            (Action::Sidebar, Icon::Sidebar),
            (Action::Split(Axis::Columns), Icon::Columns),
            (Action::Overview, Icon::Grid),
            (Action::Commands, Icon::More),
            (Action::Agents, Icon::Agents),
            (Action::Inbox, Icon::Inbox),
        ]
        .into_iter()
        .enumerate()
        {
            let slot = Rect::new(bottom.x + 34. * i as f32, bottom.y, BUTTON, BUTTON);
            self.icon_button(p, slot, icon, Target::Action(action));
        }
        let top = if find { 74. } else { draw::BAR + 4. };
        let top = self.motion.follow(Key::SideSearch, top, 140.);
        let items = Rect::new(r.x, r.y + top, r.w, r.h - draw::BAR - 4. - top);
        let max = (desk.layout.tabs.len() as f32 * SIDE_ROW - items.h).max(0.);
        let in_use = self.sidebar(desk);
        if in_use {
            self.follow_selected(desk);
        }
        let reveal = if in_use && !find {
            self.auto_scroll(Key::SideScroll, items, SIDE_ROW, max, desk)
        } else if find {
            Some(desk.layout.index)
        } else {
            self.reveal_tab.then_some(desk.layout.index)
        };
        let hi_y = desk.layout.index as f32 * SIDE_ROW;
        let mut offset = self.tab_offset;
        if let Some(index) = reveal {
            let y = index as f32 * SIDE_ROW;
            offset = offset.min(y).max(y + SIDE_ROW - items.h);
        }
        offset = offset.clamp(0., max);
        if in_use {
            self.tab_offset = offset;
            self.max_offset = max;
            self.tab_step = 0.;
            let at = desk.layout.index as f32 * SIDE_ROW - offset;
            let shown = at > -1. && at + SIDE_ROW < items.h + 1.;
            self.tab_place = Some((desk.layout.current().id, desk.layout.index, shown));
        }
        let off = self.motion.follow(Key::SideScroll, offset, 140.);
        let enter = if self.motion.has(Key::SideHighlight) {
            -8.
        } else {
            0.
        };
        self.hit(Target::Strip, items);
        p.clip(items, |p| {
            for run in teammates(desk) {
                let h = run.len() as f32 * SIDE_ROW;
                let slot = Rect::new(4., run.start as f32 * SIDE_ROW, items.w - 9., h);
                let slot = slot.offset(items.x, items.y - off).rounded();
                p.tint(slot, radius::ITEM, TOGETHER);
            }
            let hi = Rect::new(0., hi_y, items.w, SIDE_ROW);
            let hi = self
                .motion
                .rect(Key::SideHighlight, hi, hi, 192.)
                .offset(items.x, items.y - off);
            selected_tab(p, hi.rounded());
            let (mut above, mut below) = (0_f32, 0_f32);
            for (i, tab) in desk.layout.tabs.iter().enumerate() {
                let slot = Rect::new(0., SIDE_ROW * i as f32, items.w, SIDE_ROW);
                if in_use {
                    self.tab_slots
                        .push((i, items.intersect(slot.offset(items.x, items.y - off))));
                }
                let r = self
                    .motion
                    .rect(Key::Tab(tab.id, true), slot.offset(enter, 0.), slot, 192.)
                    .offset(items.x, items.y - off);
                let visible = items.intersect(r);
                if visible.h < 1.
                    || matches!(self.drag,Some(Drag::Tab(d)) if d.moved && d.id==tab.id)
                {
                    continue;
                }
                above = above.max(items.y - r.y);
                below = below.max(r.bottom() - items.bottom());
                self.draw_tab(tab, r, visible, i == desk.layout.index, desk, p);
            }
            p.scroll_edges(items, p.theme.base(), above, below);
        });
    }

    fn session(&mut self, desk: &Workspace, p: &mut Paint, r: Rect, full: bool) {
        let target = Target::Action(if full {
            Action::Sessions
        } else {
            Action::Switch
        });
        if !full {
            let slot = r.center(BUTTON, BUTTON).rounded();
            return self.icon_button(p, slot, Icon::Search, target);
        }
        if self.hover == Some(target) {
            p.hovered(r);
        }
        self.hit(target, r);
        let t = p.theme;
        let hot = self.hover == Some(target);
        let line = Rect::new(r.x + 7., r.y, r.w - 14., r.h);
        let mut title = p.leading_icon(
            line,
            Icon::Computer,
            if hot { t.accent } else { t.dim(true) },
        );
        title.w -= 18.;
        let width = p.measure(&desk.name, 13., W::MEDIUM).ceil().min(title.w);
        let face = crate::theme::mix(t.base(), t.foreground, if hot { 0.055 } else { 0. });
        let elapsed = self.title_elapsed(hot, desk);
        let overflow = p.travelling_label(title, &desk.name, W::MEDIUM, t.text(), face, elapsed);
        if overflow && hot && self.hover_ready && desk.reduced_motion {
            self.tab_hint = Some((r, desk.name.clone()));
        }
        let arrow = Rect::new(title.x + width + 4., r.y, 14., r.h);
        p.icon(Icon::Down, arrow, 14., t.dim(true));
    }

    fn title_elapsed(&self, hot: bool, desk: &Workspace) -> Option<f32> {
        (hot && !desk.reduced_motion
            && self.menu.is_none()
            && self.drag.is_none()
            && self.last_press.is_none())
        .then(|| {
            self.motion
                .now
                .saturating_duration_since(self.hover_since)
                .as_secs_f32()
        })
    }

    fn draw_tab(
        &mut self,
        tab: &Tab,
        r: Rect,
        visible: Rect,
        active: bool,
        desk: &Workspace,
        p: &mut Paint,
    ) {
        let over = self.hover.and_then(Target::tab) == Some(tab.id);
        self.hit(Target::Tab(tab.id), visible);
        let hover = self
            .motion
            .value(Key::Hover(tab.id), over as u8 as f32, 114.);
        if !active && hover > 0.01 {
            p.tint(tab_face(r), 9., 0.055 * hover);
        }
        let info = desk.tab_caption(tab.active);
        let ids = tab.tree.ids();
        let mark = if desk.settings.activity {
            ids.iter()
                .map(|id| desk.terms[id].activity.mark())
                .max()
                .unwrap_or_default()
        } else {
            Mark::Quiet
        };
        let inset = if r.w < 125. { 8. } else { 12. };
        let number = parts::address(&info.number);
        let team_tab = desk.member(tab.active);
        let trailing = r.w >= 122.;
        let width = p.number_width(number.len());
        let x = if trailing {
            r.right() - width - 9.
        } else {
            r.x + inset
        };
        let index = Rect::new(x, r.y, width, r.h);
        let mut end = r.right() - inset;
        let numbers = desk.settings.tab_numbers && (team_tab.is_none() || trailing);
        if !trailing || (!over && !desk.detached.contains_key(&tab.active)) {
            if numbers {
                p.number(
                    index,
                    &number,
                    if active {
                        p.theme.accent
                    } else {
                        p.theme.dim(false)
                    },
                );
                if trailing {
                    end = index.x - 5.;
                }
            }
            p.activity(index, mark);
        }
        if over && r.w >= 68. && self.drag.is_none() {
            let b = Rect::new(r.right() - 29., r.cy() - 11., 22., 22.).rounded();
            let close = Target::TabClose(tab.id);
            let alpha = p.alpha;
            p.alpha *= hover;
            self.icon_face(p, b, Icon::Close, close);
            p.alpha = alpha;
            self.hit(close, visible.intersect(b));
            end = b.x - 3.;
        } else if desk.detached.contains_key(&tab.active) {
            p.icon(
                Icon::External,
                Rect::new(end - 16., r.y, 16., r.h),
                13.,
                p.theme.dim(active),
            );
            end -= 20.;
        }
        if ids.len() > 1 && r.w > 130. {
            let fan = self.motion.value(Key::Fan(tab.id), over as u8 as f32, 170.);
            for &id in ids.iter().take(5) {
                let here = id == tab.active;
                end -= 2.;
                let ink = if here && active { 0.9 } else { 0.4 };
                p.round(
                    Rect::new(end, r.cy() - 5., 2., 10.),
                    0.,
                    p.theme.secondary(ink),
                );
                end -= 2. + fan * 2.;
            }
            end -= 5.;
        }
        let left = if numbers && !trailing {
            index.right() + 6.
        } else {
            r.x + inset + 2.
        };
        let mut title = Rect::new(left, r.y, end - left, r.h);
        if let Some(provider) = desk.terms[&tab.active]
            .cli
            .or_else(|| team_tab.map(|m| m.provider))
            .filter(|_| title.w > 60.)
        {
            let color = agents::tint(provider, p.theme);
            let alpha = p.alpha;
            p.alpha *= if active || over { 1. } else { 0.75 };
            title = p.leading_icon(title, agents::sign(provider), color);
            p.alpha = alpha;
        } else if trailing && title.w > 80. {
            title = p.leading_icon(title, Icon::Terminal, p.theme.dim(active));
        }
        let c = if active || over {
            p.theme.text()
        } else {
            p.theme.secondary(0.74)
        };
        let weight = if active { W::MEDIUM } else { W::NORMAL };
        let t = p.theme;
        let face = if active {
            tab_color(t)
        } else {
            crate::theme::mix(t.base(), t.foreground, 0.055 * hover)
        };
        let elapsed =
            self.title_elapsed(over && self.hover != Some(Target::TabClose(tab.id)), desk);
        let shortened = p.travelling_label(title, &info.title, weight, c, face, elapsed);
        if shortened && over && self.hover_ready && desk.reduced_motion {
            self.tab_hint = Some((visible, info.title));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drag(vertical: bool, start: (f32, f32)) -> TabDrag {
        TabDrag {
            id: 1,
            original: 0,
            start,
            current: start,
            frame: Rect::default(),
            vertical,
            moved: true,
        }
    }

    #[test]
    fn a_dragged_tab_keeps_its_place_while_the_pointer_drifts_off_the_rail() {
        let bar: Vec<_> = (0..4)
            .map(|i| (i, Rect::new(165. + 194. * i as f32, 0., 194., 44.)))
            .collect();
        let d = drag(false, (240., 22.));
        for y in [-30., 0., 22., 44., 60., 102.] {
            assert_eq!(d.place(&bar, false, 830., y), Some(3), "at y {y}");
        }
        assert_eq!(d.place(&bar, false, 830., 103.), None, "torn off");

        // The sidebar, including the gaps between its rows.
        let side: Vec<_> = (0..4)
            .map(|i| (i, Rect::new(8., 53. + 37. * i as f32, 202., 34.)))
            .collect();
        let d = drag(true, (80., 70.));
        for x in [0., 80., 215., 250.] {
            assert_eq!(d.place(&side, false, x, 170.), Some(3), "at x {x}");
            assert_eq!(d.place(&side, false, x, 88.), Some(0), "gap at x {x}");
        }
        assert_eq!(d.place(&side, false, 251., 170.), None, "torn off");
    }

    #[test]
    fn past_the_ends_a_full_rail_scrolls_and_a_short_one_takes_the_nearest_place() {
        // As in a full bar: places scrolled out of view are empty.
        let slots: Vec<_> = (0..6)
            .map(|i| {
                let w = if (1..5).contains(&i) { 130. } else { 0. };
                (
                    i,
                    Rect::new(189. + 130. * (i as f32 - 1.).clamp(0., 4.), 0., w, 44.),
                )
            })
            .collect();
        let d = drag(false, (240., 22.));
        assert_eq!(d.place(&slots, false, 1200., 22.), Some(4));
        assert_eq!(d.place(&slots, false, 20., 22.), Some(1));
        assert_eq!(d.place(&slots, true, 1200., 22.), None);
        assert_eq!(d.place(&slots, true, 20., 22.), None);
        assert_eq!(d.place(&slots, true, 460., 60.), Some(3));
        assert_eq!(d.place(&[], false, 460., 22.), None);
    }

    #[test]
    fn widening_keeps_visible_tabs_even_as_tools_and_session_name_appear() {
        for title in [0., 23., 62., 160.] {
            for count in 1..=16 {
                let mut before = 0;
                for width in 240..=2200 {
                    let track = Track::fit(width as f32, title, count);
                    assert!(
                        track.visible >= before,
                        "{count} tabs at {width}px, name {title}px"
                    );
                    before = track.visible;
                }
            }
        }
    }

    #[test]
    fn overflow_never_cuts_through_a_tab() {
        for width in [240., 497., 498., 559., 560., 699., 700., 906., 1400.] {
            for count in 1..=90 {
                let track = Track::fit(width, 85., count);
                let space = width - track.session - track.tools - 46.;
                let used =
                    track.width * track.visible as f32 + if track.arrows { 2. * ARROW } else { 0. };
                assert!(used <= space + 0.01);
                for i in 0..count {
                    let first = (track.start(487., count, Some(i)) / track.width).round() as usize;
                    assert!(first <= i && i < first + track.visible);
                    assert!(first + track.visible <= count);
                }
            }
        }
    }
}
