use super::{
    parts::{BUTTON, INSET},
    *,
};
use crate::{
    activity::Mark,
    icons::Icon,
    layout::{HEADER, overview_grid, successor},
    motion::Pose,
    terminal::Hold as Held,
    theme::{dark, mix, rgb24},
    viewport::{Viewport, content, split_padding},
};
use alacritty_terminal::vte::ansi::NamedColor;
use gpui::FontWeight as W;

pub(super) const BAR: f32 = 36.;
const SIDEBAR: f32 = 218.;

pub(super) fn sidebar_width(area: Rect) -> f32 {
    SIDEBAR.min(area.w * 0.35)
}

#[derive(Clone, Copy)]
struct Frame<'a> {
    id: Id,
    rect: Rect,
    target: Rect,
    detail: f32,
    full: bool,
    elevation: f32,
    ms: f32,
    shared_folder: Option<&'a str>,
}

fn tab_bounds(area: Rect, side: bool) -> Rect {
    let left = if side { sidebar_width(area) } else { 0. };
    let top = if side { 0. } else { BAR };
    Rect::new(left, top, area.w - left, area.h - top)
}

pub(super) fn viewport(desk: &Workspace, window: &Window) -> Viewport {
    // A pending platform resize can precede the viewport's next paint.
    let size = window.bounds().size;
    let scale = window.scale_factor();
    let area = Rect::new(0., 0., size.width.into(), size.height.into());
    Viewport {
        body: tab_bounds(area, desk.sidebar && area.w >= SIDEBAR_AT),
        padding: desk.settings.padding as f32,
        metrics: desk.metrics(scale),
        scale,
    }
}

/// For a session without a window, the size its next one asks for.
pub(super) fn default_viewport(desk: &Workspace) -> Viewport {
    let area = Rect::new(0., 0., 1180., 760.);
    Viewport {
        body: tab_bounds(area, desk.sidebar),
        padding: desk.settings.padding as f32,
        metrics: desk.metrics(1.),
        scale: 1.,
    }
}

/// One terminal in the workspace, from the back to the front.
struct Layer {
    id: Id,
    pose: Pose,
    target: Rect,
    full: bool,
    selected: bool,
}

impl Layer {
    /// What is opening covers what is leaving. Otherwise a tile that is still
    /// returning to its place stays above the others, whichever is selected.
    fn order(&self, other: &Self) -> std::cmp::Ordering {
        let front = |l: &Self| (l.full, l.full && l.selected);
        front(self)
            .cmp(&front(other))
            .then(self.pose.detail.total_cmp(&other.pose.detail))
            .then(self.selected.cmp(&other.selected))
    }
}

impl View {
    pub(super) fn draw(&mut self, area: Rect, desk: &mut Workspace, p: &mut Paint) {
        if area.w < 1. || area.h < 1. {
            return;
        }
        let changed_size = self.size != area;
        let resizing = matches!(self.drag, Some(Drag::Divider(_) | Drag::Lift(..)));
        self.motion.duration_scale = if desk.reduced_motion {
            0.
        } else {
            desk.settings.motion.factor().max(0.55)
        };
        self.motion
            .begin(changed_size || desk.reduced_motion || resizing);
        if matches!(
            self.drag,
            Some(Drag::Divider(_) | Drag::Lift(_, _, _, _, true))
        ) {
            self.reflows.get_or_insert_default().begin_frame();
        } else {
            self.reflows = None;
        }
        self.reveal_tab |= changed_size;
        self.size = area;
        self.hits.clear();
        self.tab_hint = None;
        self.tab_slots.clear();
        self.dividers.clear();
        self.surfaces.clear();
        // Leave a menu open when its pane ends. It owns the rest of the
        // user's typing until explicitly dismissed, even between frames.
        if let Mode::Grid(gone) | Mode::Lift(gone, _) = self.mode
            && !desk.terms.contains_key(&gone)
        {
            // Stay at this place in the overview, as drawn in the last frame.
            let next = successor(&self.positions, gone, |id| desk.terms.contains_key(&id))
                .unwrap_or_else(|| desk.layout.focused());
            // Nothing is left to stand out from the dimmed tiles.
            self.motion.remove(Key::Shade);
            self.drag = None;
            self.return_to_grid(next, desk);
        }
        self.positions.clear();
        // A title or status change can add or remove matches even when no
        // key is pressed. Select the first visible result if the old one left.
        let filtered = self.filtering().then(|| self.matching_terminals(desk));
        if let Some(ids) = &filtered
            && !ids.contains(&self.selected(desk))
        {
            self.select_match(ids, desk);
        }
        let selected = self.selected(desk);
        let held = p.window.is_window_active() && self.holding(desk);
        let focused = p.window.is_window_active()
            && !held
            && self.menu.is_none()
            && !matches!(self.mode, Mode::Grid(_))
            && (self.single.is_some() || !desk.detached.contains_key(&selected));
        let focus_id = focused.then_some(selected);
        if self.pty_focus != focus_id {
            self.pressed.clear();
            self.modifiers = Default::default();
            self.mouse_cell = None;
            let mut changed = false;
            if let Some(id) = self.pty_focus
                && let Some(t) = desk.terms.get_mut(&id)
            {
                changed |= t.focus(false);
            }
            if let Some(id) = focus_id {
                changed |= desk.terms.get_mut(&id).unwrap().focus(true);
            }
            if changed && !desk.detached.is_empty() {
                p.cx.notify(self.workspace.entity_id());
            }
            self.pty_focus = focus_id;
        }
        let title = format!(
            "{}  —  {}  ·  Acid",
            desk.member(selected)
                .map_or_else(|| desk.terms[&selected].label(), |m| &m.title),
            desk.name
        );
        if self.last_title != title {
            p.window.set_window_title(&title);
            self.last_title = title;
        }
        if self.single.is_none() {
            desk.previews.prepare(p.window, self.mode != Mode::Tabs);
        }
        // A theme picker preview is paint-only. Other windows and terminal
        // color queries keep the chosen palette until the user accepts it.
        if let Some(theme) = self.welcome_palette().or_else(|| self.preview_palette()) {
            p.theme = desk.settings.styled(theme);
        }
        if let Some(id) = self.single {
            self.draw_pane(
                Frame {
                    id,
                    rect: area,
                    target: area,
                    detail: 1.,
                    full: true,
                    elevation: 0.,
                    ms: 0.,
                    shared_folder: None,
                },
                desk,
                p,
            );
        } else {
            p.round(area, 0., p.theme.base());
            desk.visible.clear();
            desk.begin_previews(p.window.scale_factor());
            self.draw_workspace(area, desk, p, filtered);
            self.draw_drag(desk, p);
        }
        p.theme = desk.theme;
        self.draw_file_hint(p);
        self.draw_link(p);
        if self.menu.is_some() {
            self.draw_menu(desk, p);
        } else if self.incoming.is_none() {
            self.draw_tooltip(desk, p);
        }
        self.draw_ime(desk, p);
        if held && let Some(hold) = self.hold {
            self.toast = None;
            self.draw_hold(area, p, hold, desk.alert.as_deref());
        } else if !matches!(self.menu, Some(Menu::Preferences | Menu::Welcome))
            && let Some(message) = desk.message()
        {
            let r = area.center((area.w - 28.).min(540.), 40.);
            let r = Rect::new(r.x, area.bottom() - 60., r.w, r.h);
            p.surface(r);
            let color = mix(p.theme.text(), p.theme.ansi[1], 0.6);
            p.centered(r.inset(6.), message, 13., W::NORMAL, color);
            self.hit(Target::Alert, r);
        }
        if let Some((message, since)) = self.toast.as_ref() {
            let elapsed = since.elapsed().as_secs_f32();
            if elapsed < 1.4 {
                let w = p.bubble_width(message).min(area.w - 24.);
                let r = Rect::new(area.cx() - w / 2., area.bottom() - 52., w, BUTTON).rounded();
                let t = self.motion.value(Key::Alerts, 1., 180.);
                let r = r.offset(0., (1. - t) * 8.);
                p.alpha = t;
                p.bubble(r, message);
                p.alpha = 1.;
            } else {
                self.toast = None;
            }
        }
        // The keys and clicks that led to this frame may have changed the layout.
        desk.sync();
        if let Some(trace) = &mut self.trace {
            trace.finish(p.window, self.motion.now, self.mode, self.motion.running);
        }
        if self.motion.running {
            p.window.request_animation_frame();
        }
    }

    /// Keep the way back to the keyboard visible, even in a narrow split.
    fn draw_hold(&mut self, area: Rect, p: &mut Paint, hold: Hold, error: Option<&str>) {
        let (title, hint) = hold.message(error);
        let width = p.measure(title, 13., W::MEDIUM);
        let keys = p.measure(hint, 13., W::NORMAL);
        let max = (area.w - 28.).clamp(1., 620.);
        let stack = width + keys + 52. > max;
        let (w, h) = if stack {
            ((width.max(keys) + 32.).min(max), 58.)
        } else {
            (width + keys + 52., 38.)
        };
        let r = Rect::new(area.cx() - w * 0.5, area.bottom() - h - 20., w, h);
        p.surface(r);
        let (title_box, hint_box) = if stack {
            (
                Rect::new(r.x + 12., r.y + 9., r.w - 24., 20.),
                Rect::new(r.x + 12., r.y + 29., r.w - 24., 20.),
            )
        } else {
            (
                Rect::new(r.x + 16., r.y, width + 2., h),
                Rect::new(r.right() - keys - 17., r.y, keys + 2., h),
            )
        };
        p.centered(title_box, title, 13., W::MEDIUM, p.theme.text());
        p.centered(hint_box, hint, 13., W::NORMAL, p.theme.dim(false));
        self.hit(Target::Alert, r);
    }

    fn draw_workspace(
        &mut self,
        area: Rect,
        desk: &mut Workspace,
        p: &mut Paint,
        filtered: Option<Vec<Id>>,
    ) {
        let selected = self.selected(desk);
        let overview = self.mode != Mode::Tabs;
        let grid_progress = self.motion.value(Key::Grid, overview as u8 as f32, 250.);
        let side = self.sidebar(desk);
        let side_progress = self.motion.value(Key::Sidebar, side as u8 as f32, 235.);
        let want_strip = self.strip
            && desk.settings.previews
            && !overview
            && !side
            && desk.layout.tabs.len() > 1;
        let strip_progress = self.motion.value(Key::Strip, want_strip as u8 as f32, 230.);
        let mut strip = None;
        let toolbar = Rect::new(0., 0., area.w, BAR);
        let side_w = sidebar_width(area);
        let toolbar_rect = if side {
            Rect::new(0., 0., side_w, area.h)
        } else {
            toolbar
        };
        self.hit(Target::Move, toolbar_rect);
        if grid_progress < 0.999 {
            let hit_count = self.hits.len();
            p.alpha = 1. - grid_progress;
            if side_progress < 0.999 {
                p.alpha *= 1. - side_progress;
                strip = Some(self.draw_toolbar(
                    desk,
                    p,
                    toolbar.offset(0., -BAR * (grid_progress + side_progress)),
                ));
            }
            if side_progress > 0.001 {
                p.alpha = side_progress * (1. - grid_progress);
                self.draw_sidebar(
                    desk,
                    p,
                    Rect::new((side_progress - 1.) * side_w, 0., side_w, area.h),
                );
            }
            if overview {
                self.hits.truncate(hit_count);
            }
            p.alpha = 1.;
        }
        if !overview
            && grid_progress < 0.999
            && (if side {
                side_progress > 0.001
            } else {
                side_progress < 0.999
            })
        {
            self.reveal_tab = false;
        }
        let body = tab_bounds(area, side);
        let mut panes = Vec::new();
        if self.zoomed {
            panes.push((desk.layout.focused(), body));
        } else {
            desk.layout
                .current()
                .tree
                .layout(body, &mut panes, &mut self.dividers);
        }
        if !overview {
            self.positions.clone_from(&panes);
        }
        let mut overview_cells = Vec::new();
        let mut frames = Vec::new();
        // The outer tiles have as much space around them as the text above.
        let gutter = if area.w < 740. { INSET } else { 2. * INSET };
        let draw_grid = overview || grid_progress > 0.;
        if draw_grid {
            let ids = if let Some(filter) = &mut self.paused_filter {
                filter.visible.retain(|id| desk.terms.contains_key(id));
                filter.visible.clone()
            } else {
                filtered.unwrap_or_else(|| desk.layout.all())
            };
            // More air below than above. Without it two terminals in a wide
            // window would be stacked, with nothing at their sides.
            let top = BAR + (area.h * 0.03).round();
            let bottom = (area.h * 0.94).round();
            let available = Rect::new(gutter, top, area.w - gutter * 2., bottom - top);
            let cells = if let Some(placed) = Self::team_tiles(available, &ids, desk) {
                frames = placed.frames;
                placed.tiles
            } else {
                overview_grid(area, available, ids.len())
            };
            overview_cells = ids.into_iter().zip(cells).collect();
            if overview {
                self.positions.clone_from(&overview_cells);
            } else if self.paused_filter.is_some() {
                // Open all halves of a split, even if the query matched only one.
                for &(id, rect) in &panes {
                    if !overview_cells.iter().any(|&(i, _)| i == id) {
                        overview_cells.push((id, rect));
                    }
                }
            }
        } else {
            self.paused_filter = None;
        }
        let lifted = matches!(self.mode, Mode::Lift(..));
        let shade = self.motion.value(Key::Shade, lifted as u8 as f32, 250.);
        let mut shared_folder = None;
        if grid_progress > 0.001 {
            let hit_count = self.hits.len();
            p.alpha = grid_progress;
            shared_folder =
                self.grid_toolbar(toolbar.offset(0., (grid_progress - 1.) * BAR), desk, p);
            if !overview {
                self.hits.truncate(hit_count);
            }
            p.alpha = 1.;
        }
        if overview
            && (self.filtering() || self.paused_filter.is_some())
            && self.positions.len() != desk.terms.len()
        {
            // Outgoing previews are decorative and cannot catch clicks.
            let hit_count = self.hits.len();
            for id in desk.layout.all() {
                if !self.positions.iter().any(|(visible, _)| *visible == id)
                    && let Some(pose) = self.motion.retire(Key::Pane(id), 140.)
                {
                    p.alpha = pose.alpha;
                    self.draw_pane(
                        Frame {
                            id,
                            rect: pose.rect.snapped(p.window.scale_factor()),
                            target: pose.rect,
                            detail: pose.detail,
                            full: false,
                            elevation: 0.,
                            ms: 0.,
                            shared_folder: None,
                        },
                        desk,
                        p,
                    );
                }
            }
            self.hits.truncate(hit_count);
            p.alpha = 1.;
        }
        // In a split, show the working folders only if they distinguish
        // panes. Compute this once, independent of the overview's toolbar.
        let split_folder = if !overview && panes.len() > 1 {
            let first = &desk.terms[&panes[0].0];
            panes
                .iter()
                .all(|(id, _)| desk.terms[id].cwd == first.cwd)
                .then(|| first.path())
        } else {
            None
        };
        let ms = if draw_grid { 295. } else { 210. };
        let iter = if draw_grid { &overview_cells } else { &panes };
        let mut layers = Vec::with_capacity(iter.len());
        for &(id, tile) in iter {
            let pane = panes.iter().find(|(i, _)| *i == id).map(|(_, r)| *r);
            let is_lift = matches!(self.mode, Mode::Lift(i,_) if id == i);
            let target = match self.mode {
                Mode::Lift(i, r) if id == i => r.placed_lift(area),
                Mode::Grid(_) | Mode::Lift(..) => tile,
                Mode::Tabs => pane.unwrap_or(tile.scaled(0.8).offset(0., -36.)),
            };
            // Other tiles fade as they are. Only what opens turns into a pane.
            let full = is_lift || (!overview && pane.is_some());
            let detail = full as u8 as f32;
            let alpha = (overview || pane.is_some()) as u8 as f32;
            let mut initial = target;
            if overview {
                initial = Rect::new(
                    tile.x + tile.w * 0.18,
                    BAR - 18.,
                    tile.w * 0.64,
                    tile.h * 0.45,
                );
            }
            let pose = self.motion.animate(
                Key::Pane(id),
                // A result that was filtered out must not flash as another opens.
                Pose::new(initial, if draw_grid { 0. } else { 0.82 }, detail),
                Pose::new(target, alpha, detail),
                ms,
            );
            if pose.alpha > 0.002 {
                // Fading tiles are only previews. Never reflow hidden shell buffers.
                layers.push(Layer {
                    id,
                    pose,
                    target,
                    full,
                    selected: id == selected,
                });
            }
        }
        let hit_count = self.hits.len();
        for (lead, frame) in frames {
            p.alpha = grid_progress;
            self.draw_frame(lead, frame, desk, p);
        }
        if !overview {
            self.hits.truncate(hit_count);
        }
        for layer in layers.iter().filter(|l| !l.full) {
            p.alpha = grid_progress * layer.pose.alpha * (1. - layer.pose.detail);
            self.draw_plate(layer.id, layer.pose.rect, layer.selected, desk, p);
        }
        p.alpha = 1.;
        layers.sort_by(Layer::order);
        let front = layers.last().map(|l| l.id);
        let dim = shade * if dark(p.theme.background) { 0.45 } else { 0.16 };
        let mut applied = 0.;
        for Layer {
            id,
            pose,
            target,
            full,
            ..
        } in layers
        {
            // A second lift can begin while the first is still settling. Split
            // the dimming between them so neither changes brightness in a frame.
            let top = front == Some(id);
            let elevation = if top {
                1.
            } else if !full {
                pose.detail.clamp(0., 1.)
            } else {
                0.
            };
            let amount = dim * elevation;
            if amount > applied {
                p.alpha = (amount - applied) / (1. - applied);
                p.round(area, 0., 0x020409);
                applied = amount;
            }
            if lifted && top {
                self.hit(Target::Backdrop, area);
            }
            p.alpha = pose.alpha;
            let r = pose.rect.snapped(p.window.scale_factor());
            let hit_count = self.hits.len();
            self.draw_pane(
                Frame {
                    id,
                    rect: r,
                    target,
                    detail: pose.detail,
                    full,
                    elevation: shade * elevation,
                    ms,
                    shared_folder: if full {
                        split_folder.as_deref()
                    } else {
                        shared_folder.as_deref()
                    },
                },
                desk,
                p,
            );
            p.alpha = 1.;
            if !overview && !full {
                // The fading overview cannot catch input meant for the tab.
                self.hits.truncate(hit_count);
            }
        }
        if !overview {
            for d in &self.dividers {
                self.hits.push(Hit {
                    target: Target::Divider(d.id),
                    bounds: d.bounds,
                });
                if self.hover == Some(Target::Divider(d.id)) {
                    let r = match d.axis {
                        Axis::Columns => d.bounds.center(1., d.bounds.h),
                        Axis::Rows => d.bounds.center(d.bounds.w, 1.),
                    };
                    p.round(r.rounded(), 0., p.theme.ink(0.5));
                }
            }
        }
        if let Some(strip) = strip
            && strip_progress > 0.001
        {
            let hit_count = self.hits.len();
            let progress = strip_progress * (1. - side_progress) * (1. - grid_progress);
            self.draw_previews(strip, progress, desk, p);
            if overview {
                self.hits.truncate(hit_count);
            }
        }
    }

    /// Behind a tile and its caption, in the space between the tiles.
    fn draw_plate(&mut self, id: Id, tile: Rect, selected: bool, desk: &Workspace, p: &mut Paint) {
        let hot = matches!(
            self.hover,
            Some(Target::Thumbnail(i) | Target::PaneAction(i, _)) if i == id
        );
        let amount = if selected { 1. } else { hot as u8 as f32 * 0.5 };
        let amount = self.motion.value(Key::Card(id), amount, 110.);
        let edge = (tile.w.min(tile.h) * 0.024).clamp(3., 7.).round();
        let plate = tile.rounded().inset(-edge);
        if amount > 0.01 {
            let alpha = p.alpha;
            p.alpha *= amount;
            p.selected(plate);
            p.alpha = alpha;
        }
        self.draw_arrival(id, plate, radius::ITEM, desk, p);
    }

    /// Return the shared folder only if the full path fits in the toolbar.
    /// A filter, narrow window or different working directories restore it
    /// on individual tiles without affecting the layout of the terminals.
    fn grid_toolbar(&mut self, bar: Rect, desk: &Workspace, p: &mut Paint) -> Option<String> {
        let mut shared_folder = None;
        let t = p.theme;
        let y = bar.cy() - BUTTON * 0.5;
        let slot = |x: f32| Rect::new(x, y, BUTTON, BUTTON);
        let back = slot(bar.x + 6.);
        self.icon_button(p, back, Icon::Back, Target::Action(Action::Overview));
        let mut end = bar.right() - 6.;
        let mut tool = |view: &mut Self, p: &mut Paint, icon, action| {
            end -= BUTTON;
            view.icon_button(p, slot(end), icon, Target::Action(action));
            end -= 4.;
        };
        let filtered = self.filtering() || self.paused_filter.is_some();
        tool(self, p, Icon::Plus, Action::New);
        if !filtered {
            if bar.w > 380. {
                tool(self, p, Icon::Agents, Action::Agents);
                tool(self, p, Icon::Inbox, Action::Inbox);
                tool(self, p, Icon::Stats, Action::Stats);
            }
            tool(self, p, Icon::Search, Action::Switch);
        }
        let x = back.right() + 8.;
        let line = Rect::new(x, bar.y, end - x - 8., bar.h);
        if filtered {
            self.draw_filter(line, desk, p);
            return None;
        }
        let advance = |line: Rect, used: f32| {
            let used = used + 14.;
            Rect::new(line.x + used, line.y, line.w - used, line.h)
        };
        let line = advance(line, p.title(line, &desk.name, t.text()));
        let count = desk.terms.len();
        let label = if count == 1 {
            "1 terminal".to_owned()
        } else {
            format!("{count} terminals")
        };
        let used = p.measure(&label, 13., W::NORMAL).ceil();
        if line.w < used {
            return None;
        }
        let line = advance(line, p.body(line, &label, t.dim(false)));
        let here = &desk.terms[&desk.layout.focused()];
        if count > 1 && desk.terms.values().all(|t| t.cwd == here.cwd) {
            let folder = here.path();
            if !folder.is_empty() && p.measure(&folder, 13., W::NORMAL) <= line.w {
                p.body(line, &folder, t.dim(false));
                shared_folder = Some(folder);
            }
        }
        shared_folder
    }

    fn draw_pane(&mut self, frame: Frame<'_>, desk: &mut Workspace, p: &mut Paint) {
        let Frame {
            id,
            rect: r,
            target,
            detail,
            full,
            elevation,
            ms,
            shared_folder,
        } = frame;
        if r.w < 5. || r.h < 5. {
            return;
        }
        let native = self.single.is_some();
        if !native && full {
            desk.visible.insert(id);
        }
        let selected = self.selected(desk) == id;
        let detached = !native && desk.detached.contains_key(&id);
        let lift = matches!(self.mode, Mode::Lift(i,_) if i==id);
        let split = !native && !matches!(desk.layout.current().tree, crate::layout::Tree::Leaf(_));
        let active = selected && full && !detached;
        let hot = matches!(self.hover,Some(Target::Thumbnail(i)|Target::Header(i)|Target::PaneAction(i,_)) if i==id);
        let label = desk.caption(id);
        let theme = p.theme;
        let regular = !native && !lift && !split && !detached;
        let header = if regular {
            0.
        } else if native || lift {
            38.
        } else {
            HEADER
        };
        let outer = if native {
            p.window_radius
        } else if lift {
            radius::SURFACE
        } else if split || desk.settings.padding >= 8 {
            8.
        } else {
            0.
        };
        let inset = if native || lift {
            (desk.settings.padding as f32).clamp(7., 24.)
        } else if split {
            split_padding(desk.settings.padding as f32)
        } else {
            desk.settings.padding as f32
        };
        let exited = desk.terms[&id].exited;
        // A held command has no live PTY to reflow. Give its status a final
        // line of its own so even the last line of output can be selected.
        let (r, target) = if regular
            && desk.member(id).is_some()
            && full
            && detail > 0.999
            && (r.w - target.w).abs() < 1.
            && (r.h - target.h).abs() < 1.
        {
            let center = self.project_workspace(id, r, desk, p);
            (
                center,
                Rect {
                    x: target.x + center.x - r.x,
                    w: center.w,
                    ..target
                },
            )
        } else {
            (r, target)
        };
        let footer = if full && !detached && exited.is_some() && target.h - header >= 96. {
            32.
        } else {
            0.
        };
        // The PTY takes its final size at once. The frame around it follows the
        // pane, and one going back to its tile keeps the frame it had.
        let ending = Pose::new(
            Rect::new(inset, if regular { 12. } else { 4. }, header, footer),
            1.,
            outer,
        );
        let chrome = if native {
            ending
        } else if full {
            if detail < 0.001 {
                self.motion.remove(Key::Chrome(id));
            }
            self.motion.animate(Key::Chrome(id), ending, ending, ms)
        } else {
            self.motion.resume(Key::Chrome(id)).unwrap_or(ending)
        };
        let blend = |tile: f32, pane: f32| tile * (1. - detail) + pane * detail;
        let cap = (28.0f32).min(r.h * 0.3);
        let head_h = blend(cap, chrome.rect.w);
        let head = Rect::new(r.x, r.y, r.w, head_h);
        let preview_pad = (r.w * 0.027).clamp(5., 10.);
        let pad = blend(preview_pad, chrome.rect.x).min(r.w * 0.1).round();
        let top_pad = blend(preview_pad, chrome.rect.y).round();
        let bottom_pad = blend(preview_pad, 6.).round();
        let mut body = Rect::new(
            r.x + pad,
            head.bottom() + top_pad,
            r.w - 2. * pad,
            r.h - head_h - top_pad - bottom_pad - chrome.rect.h * detail,
        )
        .snapped(p.window.scale_factor());
        let dest = content(target, inset, header, footer);
        let scale = p.window.scale_factor();
        let metrics = desk.metrics(scale);
        let t = desk.terms.get_mut(&id).unwrap();
        let live = full && !detached;
        if live && self.settled && dest.w >= 1. && dest.h >= 1. {
            let mut size = metrics.fit(dest, scale);
            let mut measure = None;
            if let Some(reflows) = &mut self.reflows
                && size.columns != t.size.columns
            {
                let now = Instant::now();
                if reflows.ready(id, now) {
                    measure = Some(now);
                } else {
                    // Draw the current cells clipped to the new body. Retry
                    // even if the pointer has stopped moving over the divider.
                    if size.columns < t.size.columns {
                        // Clip the waiting grid at a cell boundary so the moving
                        // divider never cuts the last letter in half.
                        body.w = body.w.min(size.columns as f32 * metrics.width);
                    }
                    size.columns = t.size.columns;
                    p.window.request_animation_frame();
                }
            }
            if t.size != size && self.menu == Some(Menu::Find(id)) {
                self.history.reflow();
                p.window.request_animation_frame();
            }
            t.resize(size);
            if let (Some(start), Some(reflows)) = (measure, &mut self.reflows) {
                reflows.record(id, start, Instant::now());
            }
        }
        let screen = t.screen();
        let copy = t.copy_status();
        let bg = screen.colors[NamedColor::Background]
            .map(rgb24)
            .unwrap_or(theme.background);
        // In overview the caption sits outside the terminal. As it expands, the
        // surface travels behind that caption and becomes the window's header.
        let cap_space = (cap * (1. - detail)).round();
        let mut surface = Rect::new(r.x, r.y + cap_space, r.w, r.h - cap_space);
        // Keep the original terminal grid and divider targets. Only the
        // unused outer padding becomes a gutter around the workspace.
        if full && !native && !lift && outer > 0. {
            let gap = (inset - 1.).clamp(0., 5.) * detail;
            let left = if r.x < 1. { gap } else { 0. };
            let right = if r.right() >= self.size.w - 1. || regular {
                gap
            } else {
                0.
            };
            let top = if r.y < 1. { gap } else { 0. };
            let bottom = if r.bottom() >= self.size.h - 1. {
                gap
            } else {
                0.
            };
            surface = Rect::new(
                surface.x + left,
                surface.y + top,
                surface.w - left - right,
                surface.h - top - bottom,
            );
        }
        // A large workspace can have tiny previews. Leave some straight edge
        // even on those, and follow the surface as the title moves inside it.
        let tile = radius::ITEM.min(surface.w.min(surface.h) * 0.2);
        let radius = blend(tile, chrome.detail);
        let line = if lift || native {
            Some(theme.ink(0.2))
        } else if full && outer > 0. {
            Some(if split && active {
                mix(theme.ink(0.16), theme.accent, 0.32)
            } else {
                theme.ink(0.095)
            })
        } else if !full {
            let waits = desk.terms[&id].activity.mark() == Mark::Waiting;
            Some(if waits {
                mix(theme.ink(0.12), theme.ansi[3], 0.6)
            } else {
                theme.ink(0.12)
            })
        } else {
            None
        };
        if elevation > 0.001 {
            p.shadow(surface, radius, 30., 0.5 * elevation);
        }
        p.panel(surface, radius, bg, line);
        let dim = if !full {
            if selected || hot { 1. } else { 0.88 }
        } else if active {
            1.
        } else {
            0.92
        };
        let sized =
            if detail > 0.999 && live && (r.w - target.w).abs() < 1. && (r.h - target.h).abs() < 1.
            {
                metrics
            } else {
                metrics.preview(body, screen.size)
            };
        let close_to_target = (r.w - target.w).abs() < 1. && (r.h - target.h).abs() < 1.;
        let animate = !native && (!live || !close_to_target || detail < 0.999);
        // A cached image can be scaled cheaply. Switch to real glyphs while
        // the last part of an expansion is still in motion, and reverse the
        // blend on the way out. Keep the camera on cropped prompt previews.
        let settled_card = !full && detail < 0.001 && close_to_target;
        let in_small_grid =
            self.positions.len() <= 4 && self.positions.iter().any(|(pane, _)| *pane == id);
        // A large, uncropped card paints real text. Requesting a duplicate
        // texture for it also wakes the window again after each line of output.
        let direct = settled_card
            && in_small_grid
            && sized.font >= 8.
            && desk.previews.fits(screen.size, body, desk.terms.len());
        let image = if animate && !direct {
            desk.miniature(id, &screen, p.theme)
        } else {
            None
        };
        let large_card = in_small_grid
            && !image
                .as_ref()
                .is_some_and(|i| i.cropped(body, metrics.width));
        let (text, mut fraction) = if !animate {
            (sized, 1.)
        } else if settled_card {
            (sized, (large_card && sized.font >= 8.) as u8 as f32)
        } else if live || !full && (detail > 0.001 || large_card) {
            sized.transition(metrics, scale, &screen.cells, large_card)
        } else {
            (sized, 0.)
        };
        if fraction > 0. {
            desk.visible.insert(id);
        }
        if fraction < 1. {
            if let Some(image) = image {
                if let Some(trace) = &mut self.trace {
                    trace.previews += 1;
                }
                p.preview(
                    body,
                    image,
                    metrics.width,
                    detail,
                    dim * (1. - fraction),
                    bg,
                );
            } else {
                if let Some(trace) = &mut self.trace {
                    trace.misses += 1;
                }
                fraction = 1.;
            }
        }
        if fraction > 0. {
            let alpha = p.alpha;
            p.alpha *= fraction;
            p.terminal(body, &screen, text, self.pty_focus == Some(id), dim);
            p.alpha = alpha;
        }
        if live {
            if !animate && self.menu == Some(Menu::Find(id)) {
                self.history.highlights(p, body, sized, &screen);
            }
            if let Some(status) = exited
                && footer > 0.
                && !animate
            {
                let strip = Rect::new(body.x, r.bottom() - footer, body.w, footer);
                draw_completion(p, strip, status, &desk.bindings.label(Action::Close));
            }
            self.hit(Target::Pane(id), Rect::new(r.x, r.y, r.w, r.h - footer));
            self.hit(Target::Header(id), head);
            if !animate && self.menu.is_none() {
                let term = &desk.terms[&id];
                let cursor = (screen.cursor.1 + 1) as f32 * sized.height;
                if let Some(message) = term.paste_error {
                    let r = draw_status(
                        p,
                        body,
                        cursor,
                        message,
                        "Esc   Resume typing",
                        "",
                        "Esc   Dismiss",
                    );
                    self.hit(Target::DismissPaste(id), r);
                } else if let Some(ticket) = term.slow_paste() {
                    let r = draw_status(
                        p,
                        body,
                        cursor,
                        ticket.message(),
                        "Ctrl C   Cancel",
                        "",
                        "Ctrl C   Cancel",
                    );
                    self.hit(Target::CancelPaste(id, ticket), r);
                } else if let Some((count, hold)) =
                    desk.held_messages(id).filter(|_| copy.is_none())
                {
                    let label = match count {
                        1 => "1 message waiting".into(),
                        n => format!("{n} messages waiting"),
                    };
                    let hint = match hold {
                        Held::Draft => "Send or clear your text first",
                        Held::Program => "Answer the agent first",
                    };
                    draw_status(p, body, cursor, &label, hint, "", &label);
                } else if let Some(status) = copy {
                    let offset = if status.history > 0 {
                        format!("{} / {}", status.offset, status.history)
                    } else {
                        String::new()
                    };
                    draw_status(
                        p,
                        body,
                        cursor,
                        status.label(),
                        status.hint(),
                        &offset,
                        status.label(),
                    );
                }
            }
            self.surfaces.push(Surface {
                id,
                body,
                metrics: sized,
            });
            if screen.offset > 0 {
                let thumb = (body.h * screen.size.rows as f32
                    / (screen.history + screen.size.rows) as f32)
                    .clamp(16., body.h.max(16.));
                let y = body.y
                    + (body.h - thumb) * (1. - screen.offset as f32 / screen.history.max(1) as f32);
                p.round(
                    Rect::new(surface.right() - 7., y, 4., thumb),
                    2.,
                    theme.ink(0.3),
                );
                self.hit(
                    Target::Scrollbar(id),
                    Rect::new(surface.right() - 11., y, 10., thumb),
                );
            }
        } else {
            self.hit(Target::Thumbnail(id), r);
        }

        if r.w >= 47. && head_h >= 15. {
            // Dissolve before the caption is too low for its text.
            let opacity = p.alpha;
            p.alpha *= ((head_h - 15.) / (cap - 15.).max(0.01)).clamp(0., 1.);
            let mut right = r.right() - 9. * detail;
            let mut buttons = vec![];
            let mut reveal = 1.;
            if (native || lift) && self.menu == Some(Menu::Find(id)) {
                right = history::inline(head).x - 8.;
            } else if native || detached {
                buttons.push((Action::Dock, Icon::Dock));
            } else if !full {
                if hot || selected {
                    buttons.push((Action::PopOut, Icon::External));
                    if r.w > 226. {
                        buttons.push((Action::Zoom, Icon::Zoom));
                    }
                }
            } else if lift {
                buttons.extend([
                    (Action::Float, Icon::Dock),
                    (Action::PopOut, Icon::External),
                    (Action::Zoom, Icon::Zoom),
                ]);
            } else if split {
                reveal = self
                    .motion
                    .value(Key::PaneTools(id), hot as u8 as f32, 112.);
                // Keep restore visible while the other panes are out of sight.
                if self.zoomed {
                    buttons.push((Action::Zoom, Icon::Restore));
                } else if hot || reveal > 0.005 {
                    buttons.push((Action::Zoom, Icon::Zoom));
                }
                if hot || reveal > 0.005 {
                    buttons.push((Action::PopOut, Icon::External));
                    if r.w > 248. {
                        buttons.push((Action::Split(Axis::Rows), Icon::Rows));
                    }
                }
            }
            if r.w > 133. {
                for (action, icon) in buttons {
                    let slot = Rect::new(right - 24., head.cy() - 12., 24., 24.).rounded();
                    let alpha = p.alpha;
                    if icon != Icon::Restore {
                        p.alpha *= reveal;
                    }
                    self.icon_button(p, slot, icon, Target::PaneAction(id, action));
                    p.alpha = alpha;
                    right -= 26.;
                }
            }
            let mut x = head.x + (pad - 2.) * detail;
            let number = parts::address(&label.number);
            let mut mark_slot = Rect::new(x, head.y, 18., head.h);
            let split_title = split && full && !lift;
            if split_title {
                x = head.x + pad * detail;
                mark_slot.x = x - 2.;
            } else if desk.settings.tab_numbers && right - x > p.number_width(number.len()) + 16. {
                mark_slot.w = p.number_width(number.len());
                p.number(mark_slot, &number, theme.dim(selected));
                x = mark_slot.right() + 6.;
            }
            if desk.settings.activity && right - mark_slot.x >= mark_slot.w {
                p.activity(mark_slot, desk.terms[&id].activity.mark());
            }
            if right - x > 60. {
                let provider = desk.terms[&id]
                    .cli
                    .or_else(|| desk.member(id).map(|m| m.provider));
                let slot = Rect::new(x, head.y, right - x, head.h);
                if let Some(provider) = provider {
                    x = p
                        .leading_icon(slot, agents::sign(provider), agents::tint(provider, theme))
                        .x;
                } else if split_title || native || lift {
                    x = p
                        .leading_icon(
                            slot,
                            Icon::Terminal,
                            if active {
                                theme.accent
                            } else {
                                theme.dim(false)
                            },
                        )
                        .x;
                }
            }
            let title = Rect::new(x, head.y, right - x - 5., head.h);
            x += if active || (selected && !split_title) {
                p.title(title, &label.title, theme.text())
            } else {
                let lit = hot || !split_title;
                p.body(
                    title,
                    &label.title,
                    theme.secondary(if lit { 0.86 } else { 0.7 }),
                )
            } + 10.;
            if right - x > 44. && (r.w > 254. || full || detached) {
                p.text(
                    Rect::new(x, head.y, right - x - 5., head.h),
                    if native && desk.docking == Some(id) {
                        "Select main window to dock"
                    } else if full && detached {
                        "Click to bring here"
                    } else if detached {
                        "In own window"
                    } else if !label.group.is_empty() && (!full || native || lift) {
                        &label.group
                    } else if shared_folder == Some(&label.detail) {
                        ""
                    } else {
                        &label.detail
                    },
                    12.,
                    W::NORMAL,
                    theme.dim(selected && !full),
                );
            }
            p.alpha = opacity;
        }
        if lift {
            let h = Rect::new(r.right() - 23., r.bottom() - 23., 21., 21.);
            if self.hover == Some(Target::Resize) {
                for i in 0..3 {
                    p.round(
                        Rect::new(h.x + 6. + i as f32 * 4., h.y + 14. - i as f32 * 4., 2., 2.),
                        1.,
                        theme.ink(0.6),
                    );
                }
            }
            self.hit(Target::Resize, h.inset(-4.));
        }
    }
    fn draw_tooltip(&mut self, desk: &Workspace, p: &mut Paint) {
        let Some(target) = self.hover else { return };
        if self.drag.is_some() || !self.hover_ready {
            return;
        }
        if matches!(target, Target::Agent(agents::Hit::ChooseWorker(_))) {
            if let Some(hit) = self.hits.iter().rev().find(|h| h.target == target) {
                self.tooltip(p, hit.bounds, "Add a worker", false);
            }
            return;
        }
        if target == Target::Agent(agents::Hit::ToggleWorkspace) {
            if let Some(hit) = self.hits.iter().rev().find(|h| h.target == target) {
                let label = if self.agents.hide_workspace {
                    "Show team panel"
                } else {
                    "Hide team panel"
                };
                self.tooltip(p, hit.bounds, label, false);
            }
            return;
        }
        if matches!(target, Target::TabClose(_)) {
            if let Some(hit) = self.hits.iter().rev().find(|h| h.target == target) {
                self.tooltip(p, hit.bounds, "Close tab", self.sidebar(desk));
            }
            return;
        }
        if target.tab().is_some()
            || (target == Target::Action(Action::Sessions) && self.tab_hint.is_some())
        {
            if let Some((anchor, label)) = self.tab_hint.take() {
                self.tooltip(p, anchor, &label, self.sidebar(desk));
            }
            return;
        }
        let Some(hit) = self.hits.iter().rev().find(|h| h.target == target) else {
            return;
        };
        let (Target::Action(action) | Target::PaneAction(_, action)) = target else {
            return;
        };
        let (label, fixed) = match action {
            Action::New => ("New tab · Right-click for agents", None),
            Action::Agents => ("Agents and teams", None),
            Action::Inbox => ("Activity inbox", None),
            Action::Stats => ("Token usage", None),
            Action::Inventory => ("Skills and MCP servers", None),
            Action::Commands => ("Commands", None),
            Action::Overview if self.mode != Mode::Tabs => ("Return to tabs", Some("Esc")),
            Action::Overview => ("All terminals", None),
            Action::Switch => ("Go to terminal", None),
            Action::Sessions => ("Switch or create session", None),
            Action::Sidebar => ("Horizontal tabs", None),
            Action::Split(Axis::Columns) => ("Split right", None),
            Action::Split(Axis::Rows) => ("Split down", None),
            Action::Zoom if matches!(self.mode, Mode::Lift(..)) => ("Open in tab", None),
            Action::Zoom if self.mode != Mode::Tabs => ("Open in tab", Some("Enter")),
            Action::Zoom if self.zoomed => ("Restore panes", None),
            Action::Zoom => ("Zoom pane", None),
            Action::PopOut => ("Open in floating window", None),
            Action::Dock if self.single.is_some() && self.single == desk.docking => {
                ("Cancel docking", None)
            }
            Action::Dock => ("Return to main window", None),
            Action::Float => ("Return to overview", None),
            _ => return,
        };
        let key = fixed
            .map(str::to_owned)
            .unwrap_or_else(|| desk.bindings.label(action).replace("Shift", "⇧"));
        let label = if key.is_empty() {
            label.to_owned()
        } else {
            format!("{label}   {key}")
        };
        self.tooltip(p, hit.bounds, &label, false);
    }

    fn tooltip(&mut self, p: &mut Paint, anchor: Rect, label: &str, beside: bool) {
        let a = self.motion.value(Key::Tooltip, 1., 115.);
        let inset = self.size.inset(5.);
        let budget = if beside {
            inset.right() - anchor.right() - 14.
        } else {
            inset.w
        };
        let width = p.bubble_width(label);
        let (x, y) = if beside && width <= budget {
            (anchor.right() + 14., anchor.cy() - 13.5)
        } else if anchor.bottom() + 36. > self.size.bottom() {
            (anchor.cx() - width / 2., anchor.y - 33.)
        } else {
            (anchor.cx() - width / 2., anchor.bottom() + 6.)
        };
        let rect = Rect::new(x, y + (1. - a) * 3., width, 26.).clamp_inside(inset);
        p.alpha = a;
        p.bubble(rect.rounded(), label);
        p.alpha = 1.;
    }
}

fn draw_completion(p: &mut Paint, strip: Rect, status: std::process::ExitStatus, shortcut: &str) {
    use std::os::unix::process::ExitStatusExt;
    let (message, color) = match status.code() {
        Some(0) => ("Command finished".to_owned(), p.theme.dim(false)),
        Some(code) => (format!("Exited with code {code}"), p.theme.ansi[1]),
        None => (
            format!("Stopped by signal {}", status.signal().unwrap_or_default()),
            p.theme.ansi[1],
        ),
    };
    p.rule(strip.x, strip.y, strip.w);
    let used = p.note(strip, &message, color);
    if !shortcut.is_empty() {
        let hint = format!("{shortcut}   Close terminal");
        if used + 24. + p.measure(&hint, 12., W::NORMAL) <= strip.w {
            p.note_end(strip, &hint, p.theme.dim(false));
        }
    }
}

/// Keep the status on the opposite edge from the cursor. Never resize the PTY
/// just to show a temporary editing mode.
fn draw_status(
    p: &mut Paint,
    body: Rect,
    cursor: f32,
    label: &str,
    hint: &str,
    offset: &str,
    compact: &str,
) -> Rect {
    if body.w < 48. || body.h < 36. {
        return Rect::default();
    }
    let theme = p.theme;
    let width = body.w - 8.;
    let mut label_w = p.measure(label, 12., W::MEDIUM);
    let hint_w = p.measure(hint, 12., W::NORMAL);
    let offset_w = p.measure(offset, 12., W::NORMAL);
    let show_hint = label_w + 40. + hint_w <= width;
    let label = if !show_hint && label != compact {
        label_w = p.measure(compact, 12., W::MEDIUM);
        compact
    } else {
        label
    };
    let mut w = label_w + 24.;
    if show_hint {
        w += 16. + hint_w;
    }
    let show_offset = !offset.is_empty() && w + 16. + offset_w <= width;
    if show_offset {
        w += 16. + offset_w;
    }
    let w = w.min(width).ceil();
    let y = if cursor > body.h - 44. {
        body.y + 4.
    } else {
        body.bottom() - 32.
    };
    let r = Rect::new(body.right() - 4. - w, y, w, 28.).rounded();
    p.surface(r);
    p.text(
        Rect::new(r.x + 12., y, r.w - 24., r.h),
        label,
        12.,
        W::MEDIUM,
        theme.text(),
    );
    if show_hint {
        p.text(
            Rect::new(r.x + 28. + label_w, y, hint_w + 1., r.h),
            hint,
            12.,
            W::NORMAL,
            theme.dim(false),
        );
    }
    if show_offset {
        p.text(
            Rect::new(r.right() - 12. - offset_w, y, offset_w + 1., r.h),
            offset,
            12.,
            W::NORMAL,
            theme.dim(false),
        );
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(id: Id, selected: bool, full: bool, detail: f32) -> Layer {
        Layer {
            id,
            selected,
            full,
            target: Rect::default(),
            pose: Pose::new(Rect::default(), 1., detail),
        }
    }

    #[test]
    fn opening_split_is_above_every_departing_tile() {
        let mut layers = [
            layer(2, true, true, 0.),
            layer(1, false, true, 0.),
            layer(3, false, false, 0.8),
            layer(4, false, false, 0.),
        ];
        layers.sort_by(Layer::order);
        assert_eq!(layers.map(|l| l.id), [4, 3, 1, 2]);
    }

    #[test]
    fn a_returning_preview_stays_above_the_new_selection_until_it_lands() {
        let mut layers = [layer(1, false, false, 0.4), layer(2, true, false, 0.)];
        layers.sort_by(Layer::order);
        assert_eq!(layers[1].id, 1);
        layers[1].pose.detail = 0.;
        layers.sort_by(Layer::order);
        assert_eq!(layers[1].id, 2);
    }
}
