//! Logical panes have stable identities. Layout, zooming and previews only change
//! how we display them, so moving a terminal never restarts its process.

use serde::{Deserialize, Serialize};

pub type Id = u64;
pub const GAP: f32 = 5.;
pub const HEADER: f32 = 34.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x,
            y,
            w: w.max(0.),
            h: h.max(0.),
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(self) -> f32 {
        self.y + self.h
    }
    pub fn cx(self) -> f32 {
        self.x + self.w * 0.5
    }
    pub fn cy(self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    pub fn inset(self, amount: f32) -> Self {
        Self::new(
            self.x + amount,
            self.y + amount,
            self.w - amount * 2.,
            self.h - amount * 2.,
        )
    }

    pub fn offset(self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    pub fn scaled(self, scale: f32) -> Self {
        self.center(self.w * scale, self.h * scale)
    }

    pub fn center(self, w: f32, h: f32) -> Self {
        Self::new(self.cx() - w / 2., self.cy() - h / 2., w, h)
    }

    /// The nearest whole device pixels, so that content is sharp and moves
    /// in the smallest steps the display has.
    pub fn snapped(self, scale: f32) -> Self {
        let at = |v: f32| (v * scale).round() / scale;
        Self::new(
            at(self.x),
            at(self.y),
            at(self.right()) - at(self.x),
            at(self.bottom()) - at(self.y),
        )
    }

    pub fn rounded(self) -> Self {
        Self::new(
            self.x.round(),
            self.y.round(),
            self.right().round() - self.x.round(),
            self.bottom().round() - self.y.round(),
        )
    }

    pub fn intersect(self, b: Self) -> Self {
        let x = self.x.max(b.x);
        let y = self.y.max(b.y);
        Self::new(
            x,
            y,
            self.right().min(b.right()) - x,
            self.bottom().min(b.bottom()) - y,
        )
    }

    /// Draw and drag from the same position, even if the compositor has
    /// made the window narrower or shorter since the pane was placed.
    pub fn placed_lift(self, window: Self) -> Self {
        self.clamp_inside(window.inset(8.))
    }

    pub fn drag_lift(self, window: Self, dx: f32, dy: f32, resize: bool) -> Self {
        let shown = self.placed_lift(window);
        if !resize {
            return shown.offset(dx, dy).placed_lift(window).rounded();
        }
        let area = window.inset(8.);
        Self::new(
            shown.x,
            shown.y,
            (shown.w + dx).max(300.).min(area.right() - shown.x),
            (shown.h + dy).max(180.).min(area.bottom() - shown.y),
        )
        .rounded()
    }

    pub fn clamp_inside(self, area: Self) -> Self {
        let w = self.w.min(area.w);
        let h = self.h.min(area.h);
        Self::new(
            self.x.clamp(area.x, (area.right() - w).max(area.x)),
            self.y.clamp(area.y, (area.bottom() - h).max(area.y)),
            w,
            h,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    Columns,
    Rows,
}

/// A side of a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }

    fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Columns,
            Self::Top | Self::Bottom => Axis::Rows,
        }
    }

    /// Whether this side faces the first child of a split.
    fn leading(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

/// Keyboard resizing keeps this much of a split on either side of its divider.
const RESIZE_MARGIN: f32 = 0.05;

fn gap(size: f32) -> f32 {
    GAP.min(size * 0.15)
}

#[derive(Clone, Copy, Debug)]
pub struct Divider {
    pub id: Id,
    pub axis: Axis,
    pub parent: Rect,
    pub bounds: Rect,
    pub min: f32,
    pub max: f32,
}

impl Divider {
    pub fn ratio(self, x: f32, y: f32) -> f32 {
        let (pos, total) = match self.axis {
            Axis::Columns => (x - self.parent.x, self.parent.w),
            Axis::Rows => (y - self.parent.y, self.parent.h),
        };
        let gap = gap(total);
        ((pos - gap / 2.) / (total - gap).max(1.)).clamp(self.min, self.max)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Tree {
    Leaf(Id),
    Split {
        id: Id,
        axis: Axis,
        ratio: f32,
        first: Box<Tree>,
        second: Box<Tree>,
    },
}

impl Tree {
    pub fn ids(&self) -> Vec<Id> {
        let mut ids = Vec::new();
        self.visit(&mut |id| ids.push(id));
        ids
    }

    /// The index of a leaf in the same reading order as `ids`.
    pub fn pane_index(&self, id: Id) -> Option<usize> {
        let mut next = 0;
        let mut found = None;
        self.visit(&mut |pane| {
            if pane == id {
                found = Some(next);
            }
            next += 1;
        });
        found
    }

    fn visit(&self, f: &mut impl FnMut(Id)) {
        match self {
            Self::Leaf(id) => f(*id),
            Self::Split { first, second, .. } => {
                first.visit(f);
                second.visit(f);
            }
        }
    }

    pub fn contains(&self, id: Id) -> bool {
        match self {
            Self::Leaf(i) => id == *i,
            Self::Split { first, second, .. } => first.contains(id) || second.contains(id),
        }
    }

    fn minimum(&self) -> (f32, f32) {
        match self {
            Self::Leaf(_) => (172., 106.),
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                let (w1, h1) = first.minimum();
                let (w2, h2) = second.minimum();
                match axis {
                    Axis::Columns => (w1 + w2 + GAP, h1.max(h2)),
                    Axis::Rows => (w1.max(w2), h1 + h2 + GAP),
                }
            }
        }
    }

    pub fn split(&mut self, target: Id, id: Id, axis: Axis) -> bool {
        let edge = match axis {
            Axis::Columns => Edge::Right,
            Axis::Rows => Edge::Bottom,
        };
        self.insert(target, id, edge, id)
    }

    /// Like `split`, on any side. `share` belongs to the new pane.
    pub fn insert_share(&mut self, target: Id, id: Id, edge: Edge, share: f32) -> bool {
        let inserted = self.insert(target, id, edge, id);
        if inserted {
            let share = share.clamp(RESIZE_MARGIN, 1. - RESIZE_MARGIN);
            self.set_ratio(id, if edge.leading() { share } else { 1. - share });
        }
        inserted
    }

    /// Halve `target`, placing `pane` on its `edge` side.
    fn insert(&mut self, target: Id, pane: Id, edge: Edge, divider: Id) -> bool {
        match self {
            Self::Leaf(i) if *i == target => {
                let (first, second) = if edge.leading() {
                    (pane, target)
                } else {
                    (target, pane)
                };
                *self = Self::Split {
                    id: divider,
                    axis: edge.axis(),
                    ratio: 0.5,
                    first: Box::new(Self::Leaf(first)),
                    second: Box::new(Self::Leaf(second)),
                };
                true
            }
            Self::Split { first, second, .. } => {
                first.insert(target, pane, edge, divider)
                    || second.insert(target, pane, edge, divider)
            }
            _ => false,
        }
    }

    /// Whether `pane` and `target` already share a split with `pane` on `edge`.
    fn beside(&self, target: Id, pane: Id, edge: Edge) -> bool {
        let Self::Split {
            axis,
            first,
            second,
            ..
        } = self
        else {
            return false;
        };
        if let (Self::Leaf(a), Self::Leaf(b)) = (&**first, &**second) {
            let wanted = if edge.leading() {
                (pane, target)
            } else {
                (target, pane)
            };
            return *axis == edge.axis() && (*a, *b) == wanted;
        }
        first.beside(target, pane, edge) || second.beside(target, pane, edge)
    }

    fn swap(&mut self, a: Id, b: Id) {
        match self {
            Self::Leaf(id) if *id == a => *id = b,
            Self::Leaf(id) if *id == b => *id = a,
            Self::Leaf(_) => {}
            Self::Split { first, second, .. } => {
                first.swap(a, b);
                second.swap(a, b);
            }
        }
    }

    /// How many panes sit side by side along `axis`. A subtree divided the other
    /// way occupies one slot, whatever it contains.
    fn slots(&self, along: Axis) -> usize {
        match self {
            Self::Split {
                axis,
                first,
                second,
                ..
            } if *axis == along => first.slots(along) + second.slots(along),
            _ => 1,
        }
    }

    fn equalize(&mut self) {
        if let Self::Split {
            axis,
            ratio,
            first,
            second,
            ..
        } = self
        {
            let (a, b) = (first.slots(*axis), second.slots(*axis));
            *ratio = a as f32 / (a + b) as f32;
            first.equalize();
            second.equalize();
        }
    }

    /// Move the nearest divider on the `edge` side of `pane` outward by `step`.
    /// `None` means no divider has been found there yet.
    fn resize(&mut self, pane: Id, edge: Edge, step: f32) -> Option<bool> {
        let Self::Split {
            axis,
            ratio,
            first,
            second,
            ..
        } = self
        else {
            return None;
        };
        let in_first = first.contains(pane);
        let child = if in_first { first } else { second };
        if let Some(changed) = child.resize(pane, edge, step) {
            return Some(changed);
        }
        // A pane's trailing edge meets the divider only from the first child,
        // its leading edge only from the second.
        if *axis != edge.axis() || in_first == edge.leading() {
            return None;
        }
        let delta = if in_first { step } else { -step };
        let old = *ratio;
        // A pointer drag can go beyond the margin. Never snap back against `step`.
        *ratio = (old + delta).clamp(old.min(RESIZE_MARGIN), old.max(1. - RESIZE_MARGIN));
        Some(*ratio != old)
    }

    pub fn set_ratio(&mut self, divider: Id, value: f32) {
        if let Self::Split {
            id,
            first,
            second,
            ratio,
            ..
        } = self
        {
            if *id == divider {
                *ratio = value;
            } else {
                first.set_ratio(divider, value);
                second.set_ratio(divider, value);
            }
        }
    }

    // The caller removes the tab itself when it contains just one leaf.
    fn remove(&mut self, id: Id) {
        if let Self::Split { first, second, .. } = self {
            if matches!(**first, Self::Leaf(i) if i == id) {
                *self = std::mem::replace(&mut **second, Self::Leaf(id));
            } else if matches!(**second, Self::Leaf(i) if i == id) {
                *self = std::mem::replace(&mut **first, Self::Leaf(id));
            } else {
                first.remove(id);
                second.remove(id);
            }
        }
    }

    pub fn layout(&self, bounds: Rect, leaves: &mut Vec<(Id, Rect)>, dividers: &mut Vec<Divider>) {
        match self {
            Self::Leaf(id) => leaves.push((*id, bounds)),
            Self::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => {
                let (a, b) = (first.minimum(), second.minimum());
                let (size, a, b) = match axis {
                    Axis::Columns => (bounds.w, a.0, b.0),
                    Axis::Rows => (bounds.h, a.1, b.1),
                };
                let gap = gap(size);
                let avail = (size - gap).max(0.);
                let denom = avail.max(a + b);
                let min = a / denom;
                let max = (1. - b / denom).max(min);
                let cut = (avail * ratio.clamp(min, max)).round().min(avail);
                let (x, y, w, h) = (bounds.x, bounds.y, bounds.w, bounds.h);
                let (before, handle, after) = match axis {
                    Axis::Columns => (
                        Rect::new(x, y, cut, h),
                        Rect::new(x + cut, y, gap, h),
                        Rect::new(x + cut + gap, y, avail - cut, h),
                    ),
                    Axis::Rows => (
                        Rect::new(x, y, w, cut),
                        Rect::new(x, y + cut, w, gap),
                        Rect::new(x, y + cut + gap, w, avail - cut),
                    ),
                };
                dividers.push(Divider {
                    id: *id,
                    axis: *axis,
                    parent: bounds,
                    bounds: handle,
                    min,
                    max,
                });
                first.layout(before, leaves, dividers);
                second.layout(after, leaves, dividers);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    /// Identifies the tab itself. It starts out as the first pane's ID, but that
    /// pane can close or move away, so never use it to look up a pane.
    pub id: Id,
    pub tree: Tree,
    pub active: Id,
    pub name: String,
}

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub tabs: Vec<Tab>,
    pub index: usize,
    minted: Id,
}

impl Layout {
    pub fn current(&self) -> &Tab {
        &self.tabs[self.index]
    }
    pub fn focused(&self) -> Id {
        self.current().active
    }
    pub fn all(&self) -> Vec<Id> {
        self.tabs.iter().flat_map(|tab| tab.tree.ids()).collect()
    }
    /// Reserve one stable column for every result, including dotted pane
    /// addresses. Keep the column aligned while scrolling a filtered list.
    pub fn address_digits(&self) -> usize {
        let digits = |n: usize| n.ilog10() as usize + 1;
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let base = digits(i + 1).max(2);
                if matches!(tab.tree, Tree::Leaf(_)) {
                    return base;
                }
                let mut leaves = 0;
                tab.tree.visit(&mut |_| leaves += 1);
                base + 1 + digits(leaves)
            })
            .max()
            .unwrap_or(2)
    }

    pub fn tab_for(&self, id: Id) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.tree.contains(id))
    }

    /// An ID for a tab or divider that isn't named after a new pane. These count
    /// down from the top, clear of pane IDs, which count up and are never reused.
    fn mint(&mut self) -> Id {
        let id = Id::MAX - self.minted;
        self.minted += 1;
        id
    }

    pub fn new_tab(&mut self, id: Id) {
        self.index = self.tabs.len();
        self.tabs.push(Tab {
            id,
            active: id,
            tree: Tree::Leaf(id),
            name: String::new(),
        });
    }

    pub fn split(&mut self, id: Id, axis: Axis) {
        let tab = &mut self.tabs[self.index];
        assert!(tab.tree.split(tab.active, id, axis));
        tab.active = id;
    }

    pub fn focus(&mut self, id: Id) {
        if let Some(index) = self.tab_for(id) {
            self.index = index;
            self.tabs[index].active = id;
        }
    }

    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let selected = self.current().id;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.index = self.tabs.iter().position(|tab| tab.id == selected).unwrap();
    }

    pub fn remove(&mut self, id: Id) {
        let Some(index) = self.tab_for(id) else {
            return;
        };
        let tab = &mut self.tabs[index];
        if matches!(tab.tree, Tree::Leaf(_)) {
            self.tabs.remove(index);
            if index < self.index || self.index == self.tabs.len() {
                self.index = self.index.saturating_sub(1);
            }
        } else {
            let ids = tab.tree.ids();
            let pos = ids.iter().position(|i| *i == id).unwrap();
            if tab.active == id {
                tab.active = ids[if pos == 0 { 1 } else { pos - 1 }];
            }
            tab.tree.remove(id);
        }
    }

    /// Move `source` to the `edge` side of `target`, in the same tab or another.
    /// The two share `target`'s old space equally, and `source`'s old neighbor
    /// takes over the space it left. A tab whose only pane moves away disappears.
    ///
    /// The focused pane stays focused: moving it to another tab selects that tab,
    /// while moving any other pane doesn't change the selection. Call [`Self::focus`]
    /// afterwards to follow `source` instead.
    ///
    /// Returns whether anything changed. Unknown panes, `source == target`, and a
    /// pair already split that way leave the layout (and its ratios) untouched.
    pub fn move_pane(&mut self, source: Id, target: Id, edge: Edge) -> bool {
        let (Some(from), Some(to)) = (self.tab_for(source), self.tab_for(target)) else {
            return false;
        };
        if source == target || self.tabs[from].tree.beside(target, source, edge) {
            return false;
        }
        let focused = self.focused();
        let keep_active = from == to && self.tabs[from].active == source;
        let divider = self.mint();
        self.remove(source);
        // Removing a whole tab may have shifted the target's index.
        let to = self.tab_for(target).unwrap();
        let tab = &mut self.tabs[to];
        tab.tree.insert(target, source, edge, divider);
        if keep_active {
            tab.active = source;
        }
        self.focus(focused);
        true
    }

    /// Move a pane out of its split into a new, unnamed tab right after its old one.
    /// The focused pane stays focused, so the new tab is selected only if `id` was.
    /// Returns false for an unknown pane or one that already has its own tab.
    pub fn break_out(&mut self, id: Id) -> bool {
        let Some(from) = self.tab_for(id) else {
            return false;
        };
        if matches!(self.tabs[from].tree, Tree::Leaf(_)) {
            return false;
        }
        let focused = self.focused();
        let tab = self.mint();
        self.remove(id);
        self.tabs.insert(
            from + 1,
            Tab {
                id: tab,
                tree: Tree::Leaf(id),
                active: id,
                name: String::new(),
            },
        );
        self.focus(focused);
        true
    }

    /// Exchange two panes, in the same tab or across tabs. Tabs, names, dividers
    /// and ratios stay where they are. The focused pane stays focused, selecting
    /// its new tab if necessary. Elsewhere, a tab that loses its active pane
    /// activates the one that took its place.
    /// Returns false when the panes are the same or either is unknown.
    pub fn swap_panes(&mut self, a: Id, b: Id) -> bool {
        let (Some(i), Some(j)) = (self.tab_for(a), self.tab_for(b)) else {
            return false;
        };
        if a == b {
            return false;
        }
        let focused = self.focused();
        if i == j {
            self.tabs[i].tree.swap(a, b);
        } else {
            for index in [i, j] {
                let tab = &mut self.tabs[index];
                tab.tree.swap(a, b);
                if tab.active == a {
                    tab.active = b;
                } else if tab.active == b {
                    tab.active = a;
                }
            }
        }
        self.focus(focused);
        true
    }

    /// Give panes in each row or column of the current tab equal shares. A nested
    /// split in the other direction counts as one share of the run containing it.
    pub fn equalize(&mut self) {
        self.equalize_tab(self.index);
    }

    pub fn equalize_tab(&mut self, index: usize) {
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.tree.equalize();
        }
    }

    /// Give a new pane a share of `target`'s place without focusing it.
    pub fn insert(&mut self, target: Id, id: Id, edge: Edge, share: f32) -> bool {
        self.tab_for(target)
            .is_some_and(|index| self.tabs[index].tree.insert_share(target, id, edge, share))
    }

    /// Grow a pane by pushing its `edge` outward, or shrink it with a negative `step`.
    ///
    /// This moves the nearest divider on that side of the pane, in whichever tab
    /// holds it. `step` is a fraction of the split that divider belongs to (without
    /// its gap), so 0.05 moves it by 5% of that split's width or height. When the
    /// divider belongs to an outer split, everything on the pane's side of it scales
    /// proportionally and the pane gets only its share of the change.
    ///
    /// Stepping stops 5% from either end of the split. [`Tree::layout`] still
    /// enforces minimum pane sizes, which can stop the visible divider sooner.
    ///
    /// Returns whether the ratio changed: false for an unknown pane, an edge on the
    /// outside of the tab, a divider at its limit, or a zero or non-finite step.
    pub fn resize_pane(&mut self, id: Id, edge: Edge, step: f32) -> bool {
        let Some(index) = self.tab_for(id) else {
            return false;
        };
        step.is_finite() && self.tabs[index].tree.resize(id, edge, step) == Some(true)
    }
}

/// A lifted terminal should be larger than its card, even on an ultrawide
/// monitor, while leaving a way to click the overview behind it.
pub fn lift_bounds(window: Rect, tile: Option<Rect>) -> Rect {
    let tile = tile.unwrap_or_default();
    let width = (window.w * 0.76)
        .clamp(580., 1240.)
        .max(tile.w * 1.18)
        .min(window.w - 28.);
    let height = (window.h * 0.76)
        .clamp(360., 860.)
        .max(tile.h * 1.18)
        .min(window.h - 36.);
    window.center(width, height).rounded()
}

/// One result has room to breathe, and space left to grow when lifted.
pub fn overview_grid(window: Rect, area: Rect, count: usize) -> Vec<Rect> {
    let area = if count == 1 {
        let limit = lift_bounds(window, None).scaled(0.82);
        area.center(area.w.min(limit.w), area.h.min(limit.h))
    } else {
        area
    };
    grid(area, count)
}

/// Keep columns aligned so a short final row follows the same cursor path.
pub fn grid(area: Rect, count: usize) -> Vec<Rect> {
    if count == 0 {
        return vec![];
    }
    let gap = (area.w.min(area.h) / (count as f32).sqrt() * 0.072).clamp(4., 25.);
    let aspect = 1.55;
    let mut best = (0., 1, 1, 0., 0.);
    for cols in 1..=count {
        let rows = count.div_ceil(cols);
        let w = ((area.w + gap) / cols as f32 - gap).max(0.);
        let h = ((area.h + gap) / rows as f32 - gap).max(0.);
        let w = w.min(h * 1.98);
        let h = h.min(w * 0.61 + (w * 0.12).min(32.));
        let score = w * h / (1. + ((w / h.max(1.)) / aspect).ln().abs() * 0.48);
        if score > best.0 {
            best = (score, cols, rows, w, h);
        }
    }
    let (_, cols, rows, w, h) = best;
    let y = area.cy() - (rows as f32 * (h + gap) - gap) * 0.5;
    let x = area.cx() - (cols as f32 * (w + gap) - gap) * 0.5;
    (0..count)
        .map(|i| {
            let (row, col) = (i / cols, i % cols);
            Rect::new(x + col as f32 * (w + gap), y + row as f32 * (h + gap), w, h).rounded()
        })
        .collect()
}

/// The tile to select when `gone` closes: the next one, or else the one before it.
pub fn successor(rects: &[(Id, Rect)], gone: Id, open: impl Fn(Id) -> bool) -> Option<Id> {
    let at = rects.iter().position(|(id, _)| *id == gone)?;
    let (before, after) = rects.split_at(at);
    after[1..]
        .iter()
        .chain(before.iter().rev())
        .map(|(id, _)| *id)
        .find(|&id| open(id))
}

/// Find the pane to focus in a direction. Prefer the closest one directly across
/// that edge, then any that reaches farther, such as the end of a longer grid row.
pub fn neighbor(rects: &[(Id, Rect)], from: Id, dx: f32, dy: f32) -> Option<Id> {
    let origin = rects.iter().find(|(id, _)| *id == from)?.1;
    // How far a pane's near and far edges lie in this direction.
    let span = |r: Rect| {
        let center = r.cx() * dx + r.cy() * dy;
        let half = (r.w * dx.abs() + r.h * dy.abs()) * 0.5;
        (center - half, center + half)
    };
    let edge = span(origin).1;
    rects
        .iter()
        .filter_map(|(id, r)| {
            let x = r.cx() - origin.cx();
            let y = r.cy() - origin.cy();
            let along = x * dx + y * dy;
            let across = (x * dy - y * dx).abs();
            let (near, far) = span(*r);
            if along <= 1. || far <= edge + 0.5 {
                return None;
            }
            let reach = ((origin.w + r.w) * dy.abs() + (origin.h + r.h) * dx.abs()) * 0.5;
            let facing = near >= edge - 0.5 && across < reach;
            let score = if facing {
                (0, near - edge, across)
            } else {
                (1, along + across * 2., 0.)
            };
            Some((*id, score))
        })
        .min_by(|(_, a), (_, b)| {
            a.0.cmp(&b.0)
                .then(a.1.total_cmp(&b.1))
                .then(a.2.total_cmp(&b.2))
        })
        .map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_identity_survives_moves_and_background_exits() {
        let mut l = Layout::default();
        for id in 1..=5 {
            l.new_tab(id);
        }
        l.move_tab(4, 2);
        l.remove(1);
        assert_eq!(l.focused(), 5);
        l.split(6, Axis::Columns);
        l.split(7, Axis::Rows);
        l.remove(6);
        assert_eq!(l.current().tree.ids(), [5, 7]);
        l.remove(5);
        assert_eq!(l.focused(), 7);
        l.remove(7);
        assert_eq!(l.focused(), 3);
        for id in 1..=7 {
            l.remove(id);
        }
        assert_eq!(l.index, 0);
        assert!(l.tabs.is_empty());
    }

    #[test]
    fn a_lift_expands_the_card_and_exposes_a_backdrop() {
        for (w, h) in [
            (480., 300.),
            (640., 920.),
            (1440., 900.),
            (3456., 1800.),
            (5120., 1440.),
        ] {
            let window = Rect::new(0., 0., w, h);
            let available = Rect::new(16., 76., w - 32., h - 130.);
            for n in [1, 2, 3, 5, 12, 64] {
                let tile = overview_grid(window, available, n)[0];
                let pane = lift_bounds(window, Some(tile));
                assert!(pane.w > tile.w && pane.h > tile.h, "{tile:?} -> {pane:?}");
                assert!(pane.x >= 14. && pane.y >= 18.);
                assert!(pane.right() <= w - 14. && pane.bottom() <= h - 18.);
            }
        }
    }

    #[test]
    fn lift_drag_tracks_the_visible_corner_after_retiling() {
        let old = Rect::new(785., 520., 550., 340.);
        let window = Rect::new(0., 0., 700., 450.);
        let shown = Rect::new(142., 102., 550., 340.);
        assert_eq!(old.placed_lift(window), shown);
        assert_eq!(
            old.drag_lift(window, -4., -3., false),
            shown.offset(-4., -3.)
        );
        assert_eq!(
            old.drag_lift(window, -4., -3., true),
            Rect::new(142., 102., 546., 337.)
        );
        assert_eq!(old.drag_lift(window, 100., 150., true), shown);

        let tiny = Rect::new(0., 0., 245., 173.);
        for resize in [false, true] {
            assert_eq!(old.drag_lift(tiny, -5., -8., resize), tiny.inset(8.));
        }
    }

    #[test]
    fn overview_successor_preserves_filtered_order_when_multiple_tiles_end() {
        let tiles = [8, 6, 12, 4, 2].map(|id| (id, Rect::default()));
        assert_eq!(successor(&tiles, 6, |_| true), Some(12));
        assert_eq!(successor(&tiles, 6, |i| matches!(i, 8 | 4)), Some(4));
        assert_eq!(successor(&tiles, 2, |i| i != 4), Some(12));
        assert_eq!(successor(&tiles, 3, |_| true), None);
        assert_eq!(successor(&tiles, 4, |_| false), None);
    }

    #[test]
    fn grids_fit_and_do_not_overlap() {
        for (w, h) in [(320., 240.), (1200., 720.), (480., 920.), (3300., 900.)] {
            for count in 1..=100 {
                let tiles = grid(Rect::new(0., 0., w, h), count);
                assert_eq!(tiles.len(), count);
                for (i, tile) in tiles.iter().enumerate() {
                    assert!(tile.w > 0. && tile.h > 0.);
                    if i > 0 && tiles[i - 1].y < tile.y {
                        assert_eq!(tile.x, tiles[0].x, "first column of every row");
                    }
                    assert!(
                        tile.x >= 0. && tile.y >= 0. && tile.right() <= w && tile.bottom() <= h
                    );
                    for other in &tiles[..i] {
                        let r = tile.intersect(*other);
                        assert!(r.w == 0. || r.h == 0.);
                    }
                }
            }
        }
    }

    #[test]
    fn address_columns_fit_the_longest_pane_number() {
        let mut layout = Layout::default();
        for id in 1..=100 {
            layout.new_tab(id);
        }
        assert_eq!(layout.address_digits(), 3);
        for id in 101..=109 {
            layout.split(id, Axis::Columns);
        }
        assert_eq!(layout.address_digits(), "100.10".len());
        let tree = &layout.current().tree;
        assert_eq!(tree.pane_index(100), Some(0));
        assert_eq!(tree.pane_index(109), Some(9));
        assert_eq!(tree.pane_index(99), None);
        layout.remove(100);
        assert_eq!(layout.address_digits(), "100.9".len());
        assert_eq!(layout.current().tree.pane_index(101), Some(0));
    }

    #[test]
    fn dividers_restrict_their_children_and_navigation_is_spatial() {
        let mut t = Tree::Leaf(1);
        t.split(1, 2, Axis::Columns);
        t.split(2, 3, Axis::Rows);
        t.set_ratio(2, 0.01);
        let (mut leaves, mut splits) = (vec![], vec![]);
        t.layout(Rect::new(0., 0., 900., 500.), &mut leaves, &mut splits);
        assert_eq!(leaves[0].1.w, 172.);
        assert_eq!(neighbor(&leaves, 1, 1., 0.), Some(2));
        assert_eq!(neighbor(&leaves, 2, 0., 1.), Some(3));
        assert_eq!(neighbor(&leaves, 3, -1., 0.), Some(1));
        assert!(splits[0].ratio(3000., 0.) < 1.);
    }

    fn bounds(w: f32, h: f32) -> Rect {
        Rect::new(0., 0., w, h)
    }

    fn place(tree: &Tree, area: Rect) -> (Vec<(Id, Rect)>, Vec<Divider>) {
        let (mut leaves, mut dividers) = (vec![], vec![]);
        tree.layout(area, &mut leaves, &mut dividers);
        (leaves, dividers)
    }

    fn rect(leaves: &[(Id, Rect)], id: Id) -> Rect {
        leaves.iter().find(|(i, _)| *i == id).unwrap().1
    }

    fn ratios(tree: &Tree) -> Vec<(Id, f32)> {
        match tree {
            Tree::Leaf(_) => vec![],
            Tree::Split {
                id,
                ratio,
                first,
                second,
                ..
            } => {
                let mut all = vec![(*id, *ratio)];
                all.extend(ratios(first));
                all.extend(ratios(second));
                all
            }
        }
    }

    /// Tab 1 holds `1 | (2 / (3 | 4))`, tab 5 holds `5 | 6`, tab 7 holds 7.
    /// Pane 4 is focused.
    fn sample() -> Layout {
        let mut l = Layout::default();
        l.new_tab(1);
        l.split(2, Axis::Columns);
        l.split(3, Axis::Rows);
        l.split(4, Axis::Columns);
        l.new_tab(5);
        l.split(6, Axis::Columns);
        l.new_tab(7);
        l.focus(4);
        l
    }

    fn check(l: &Layout, expected: &[Id]) {
        let mut panes = l.all();
        panes.sort();
        assert_eq!(panes, expected, "panes were lost or duplicated");
        if l.tabs.is_empty() {
            assert_eq!(l.index, 0);
            return;
        }
        assert!(l.index < l.tabs.len());
        let mut tabs: Vec<_> = l.tabs.iter().map(|t| t.id).collect();
        tabs.sort();
        tabs.dedup();
        assert_eq!(tabs.len(), l.tabs.len(), "duplicate tab");
        let mut dividers = vec![];
        for tab in &l.tabs {
            assert!(tab.tree.contains(tab.active));
            dividers.extend(ratios(&tab.tree).into_iter().map(|(id, ratio)| {
                assert!((0. ..=1.).contains(&ratio));
                id
            }));
        }
        let count = dividers.len();
        assert_eq!(count, expected.len() - l.tabs.len());
        dividers.sort();
        dividers.dedup();
        assert_eq!(dividers.len(), count, "duplicate divider");
    }

    fn check_geometry(tree: &Tree, area: Rect) {
        let (leaves, dividers) = place(tree, area);
        let mut parts: Vec<_> = leaves.iter().map(|(_, r)| *r).collect();
        parts.extend(dividers.iter().map(|d| d.bounds));
        let mut covered = 0.;
        for (i, r) in parts.iter().enumerate() {
            assert!(r.w.is_finite() && r.h.is_finite() && r.w >= 0. && r.h >= 0.);
            assert!(r.x >= area.x - 0.01 && r.y >= area.y - 0.01);
            assert!(r.right() <= area.right() + 0.01 && r.bottom() <= area.bottom() + 0.01);
            covered += r.w * r.h;
            for other in &parts[..i] {
                let both = r.intersect(*other);
                assert!(both.w < 0.01 || both.h < 0.01, "{r:?} overlaps {other:?}");
            }
        }
        let total = area.w * area.h;
        assert!((covered - total).abs() <= total * 0.001 + 0.01);
        let (w, h) = tree.minimum();
        if area.w >= w && area.h >= h {
            for (_, r) in leaves {
                assert!(r.w >= 171. && r.h >= 105., "{r:?} is too small");
            }
        }
        for d in dividers {
            assert!(d.min <= d.max);
            // Grabbing a divider must not make it jump.
            let (size, cut) = match d.axis {
                Axis::Columns => (d.parent.w, d.bounds.x - d.parent.x),
                Axis::Rows => (d.parent.h, d.bounds.y - d.parent.y),
            };
            if size > 2. {
                let ratio = d.ratio(d.bounds.cx(), d.bounds.cy());
                assert!((ratio * (size - gap(size)) - cut).abs() <= 0.51);
            }
        }
    }

    #[test]
    fn panes_move_to_the_requested_side() {
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            // Same tab, from another split tab, and from a tab of its own.
            for source in [1, 3, 6, 7] {
                let mut l = sample();
                assert!(l.move_pane(source, 2, edge));
                check(&l, &[1, 2, 3, 4, 5, 6, 7]);
                assert_eq!(l.focused(), 4);
                assert_eq!(l.current().id, 1);
                let (leaves, _) = place(&l.current().tree, bounds(2000., 1600.));
                let (s, t) = (rect(&leaves, source), rect(&leaves, 2));
                match edge {
                    Edge::Left => assert_eq!((s.right() + GAP, s.y, s.h), (t.x, t.y, t.h)),
                    Edge::Right => assert_eq!((t.right() + GAP, s.y, s.h), (s.x, t.y, t.h)),
                    Edge::Top => assert_eq!((s.bottom() + GAP, s.x, s.w), (t.y, t.x, t.w)),
                    Edge::Bottom => assert_eq!((t.bottom() + GAP, s.x, s.w), (s.y, t.x, t.w)),
                }
            }
        }
    }

    #[test]
    fn moving_follows_focus_and_drops_empty_tabs() {
        let mut l = sample();
        assert!(l.move_pane(4, 5, Edge::Left));
        assert_eq!((l.index, l.focused()), (1, 4));
        assert_eq!(l.current().tree.ids(), [4, 5, 6]);
        assert_eq!(l.tabs[0].active, 3);

        // A selected, single-pane tab moves into one before it.
        l.focus(7);
        assert!(l.move_pane(7, 1, Edge::Bottom));
        assert_eq!((l.tabs.len(), l.index, l.focused()), (2, 0, 7));

        // An unselected one before the current tab shifts its index.
        let mut l = sample();
        l.move_tab(2, 0);
        assert!(l.move_pane(7, 6, Edge::Right));
        assert_eq!((l.tabs.len(), l.index, l.focused()), (2, 0, 4));

        // A background tab remembers its active pane when that pane moves within it.
        let mut l = sample();
        l.focus(7);
        assert!(l.move_pane(4, 1, Edge::Left));
        assert_eq!((l.focused(), l.tabs[0].active), (7, 4));
    }

    #[test]
    fn redundant_and_invalid_edits_change_nothing() {
        let mut l = sample();
        l.resize_pane(3, Edge::Right, 0.2);
        let before = format!("{l:?}");
        assert!(!l.move_pane(4, 3, Edge::Right));
        assert!(!l.move_pane(3, 4, Edge::Left));
        assert!(!l.move_pane(3, 3, Edge::Left));
        assert!(!l.move_pane(3, 99, Edge::Left));
        assert!(!l.move_pane(99, 3, Edge::Left));
        assert!(!l.break_out(7));
        assert!(!l.break_out(99));
        assert!(!l.swap_panes(3, 3));
        assert!(!l.swap_panes(3, 99));
        assert!(!l.resize_pane(99, Edge::Left, 0.1));
        assert!(!l.resize_pane(1, Edge::Left, 0.1));
        assert!(!l.resize_pane(4, Edge::Right, 0.1));
        assert!(!l.resize_pane(4, Edge::Left, 0.));
        assert!(!l.resize_pane(4, Edge::Left, f32::NAN));
        assert!(!l.resize_pane(4, Edge::Left, f32::INFINITY));
        assert_eq!(format!("{l:?}"), before);

        let mut empty = Layout::default();
        empty.equalize();
        assert!(!empty.move_pane(1, 2, Edge::Left));
        assert!(!empty.break_out(1));
        assert!(!empty.swap_panes(1, 2));
        assert!(!empty.resize_pane(1, Edge::Left, 0.1));
    }

    #[test]
    fn breaking_out_and_rejoining_keeps_identities_distinct() {
        let mut l = sample();
        l.tabs[0].name = "work".into();
        // Pane 1 leaves tab 1 behind, which must keep both its ID and its name.
        assert!(l.break_out(1));
        assert_eq!((l.tabs[0].id, l.tabs[0].name.as_str()), (1, "work"));
        assert_eq!((l.tabs[1].tree.ids(), l.tabs[1].active), (vec![1], 1));
        assert_ne!(l.tabs[1].id, 1);
        assert_eq!((l.index, l.focused()), (0, 4));
        assert!(l.break_out(4));
        assert_eq!((l.index, l.focused(), l.tabs.len()), (1, 4, 5));
        check(&l, &[1, 2, 3, 4, 5, 6, 7]);

        let mut seen = vec![];
        for _ in 0..50 {
            assert!(l.move_pane(1, 2, Edge::Left));
            assert!(l.break_out(1));
            check(&l, &[1, 2, 3, 4, 5, 6, 7]);
            assert_eq!((l.tabs[0].id, l.focused()), (1, 4));
            seen.push(l.tabs[1].id);
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 50);
    }

    #[test]
    fn swapping_keeps_the_structure_and_focus() {
        let mut l = sample();
        l.tabs[1].tree.set_ratio(6, 0.3);
        let before: Vec<_> = l.tabs.iter().map(|t| ratios(&t.tree)).collect();
        assert!(l.swap_panes(4, 1));
        assert_eq!(l.current().tree.ids(), [4, 2, 3, 1]);
        assert_eq!((l.index, l.focused()), (0, 4));
        // Tab 5's active pane isn't involved, but focus still follows pane 4.
        assert!(l.swap_panes(5, 4));
        assert_eq!((l.index, l.focused(), l.tabs[0].active), (1, 4, 5));
        // Two panes in background tabs, one of them active there.
        assert!(l.swap_panes(7, 5));
        assert_eq!((l.focused(), l.tabs[0].active, l.tabs[2].active), (4, 7, 5));
        let after: Vec<_> = l.tabs.iter().map(|t| ratios(&t.tree)).collect();
        assert_eq!(before, after);
        check(&l, &[1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn equalize_balances_runs_and_ignores_cross_splits() {
        let mut l = Layout::default();
        l.new_tab(1);
        for id in 2..=5 {
            l.split(id, Axis::Columns);
        }
        l.split(6, Axis::Rows);
        l.split(7, Axis::Rows);
        l.split(8, Axis::Columns);
        for (id, _) in ratios(&l.current().tree) {
            l.tabs[0].tree.set_ratio(id, 0.8);
        }
        l.equalize();
        let (leaves, _) = place(&l.current().tree, bounds(2520., 1510.));
        for id in 1..=6 {
            assert!((rect(&leaves, id).w - 500.).abs() <= GAP, "{leaves:?}");
        }
        for id in 5..=8 {
            assert!((rect(&leaves, id).h - 500.).abs() <= GAP, "{leaves:?}");
        }
        assert!((rect(&leaves, 7).w - rect(&leaves, 8).w).abs() <= 1.);
    }

    #[test]
    fn resizing_uses_the_nearest_divider_on_that_edge() {
        let area = bounds(2000., 1600.);
        // Each pane and edge, with the divider that should move in `sample`.
        for (pane, edge, divider) in [
            (1, Edge::Right, 2),
            (2, Edge::Left, 2),
            (2, Edge::Bottom, 3),
            (3, Edge::Top, 3),
            (3, Edge::Left, 2),
            (3, Edge::Right, 4),
            (4, Edge::Left, 4),
        ] {
            for step in [0.1, -0.1] {
                let mut l = sample();
                let old = rect(&place(&l.current().tree, area).0, pane);
                assert!(l.resize_pane(pane, edge, step));
                for (id, ratio) in ratios(&l.current().tree) {
                    assert_eq!(ratio != 0.5, id == divider);
                }
                let new = rect(&place(&l.current().tree, area).0, pane);
                let growth = new.w * new.h - old.w * old.h;
                assert_eq!(growth > 0., step > 0., "{pane} {edge:?}");
            }
        }

        let mut l = sample();
        while l.resize_pane(1, Edge::Right, 0.1) {}
        assert_eq!(ratios(&l.current().tree)[0].1, 0.95);
        // Dragging can pass the keyboard limit. Growing further must not shrink it.
        l.tabs[0].tree.set_ratio(2, 0.98);
        assert!(!l.resize_pane(1, Edge::Right, 0.1));
        assert!(l.resize_pane(1, Edge::Right, -0.1));
        // It works on background tabs too.
        assert!(l.resize_pane(5, Edge::Right, 9.));
        assert_eq!((ratios(&l.tabs[1].tree)[0].1, l.focused()), (0.95, 4));
    }

    #[test]
    fn navigation_picks_adjacent_panes() {
        // 1 spans the top, above a wide 2 and a narrower 3.
        let mut t = Tree::Leaf(1);
        t.split(1, 2, Axis::Rows);
        t.split(2, 3, Axis::Columns);
        t.set_ratio(3, 0.85);
        let (leaves, _) = place(&t, bounds(1800., 600.));
        assert_eq!(neighbor(&leaves, 2, 1., 0.), Some(3));
        assert_eq!(neighbor(&leaves, 3, -1., 0.), Some(2));
        assert_eq!(neighbor(&leaves, 3, 0., -1.), Some(1));
        // 1 already touches both sides of the window.
        assert_eq!(neighbor(&leaves, 1, 1., 0.), None);
        assert_eq!(neighbor(&leaves, 1, -1., 0.), None);

        // The end of a short grid row can still reach the longer row above.
        let tiles: Vec<_> = (1..).zip(grid(bounds(1200., 720.), 5)).collect();
        assert_eq!(neighbor(&tiles, 5, 1., 0.), Some(3));
        assert_eq!(neighbor(&tiles, 1, 1., 0.), Some(2));
        assert_eq!(neighbor(&tiles, 3, 1., 0.), None);
    }

    #[test]
    fn random_edits_preserve_every_pane_and_valid_geometry() {
        const EDGES: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];
        const SIZES: [(f32, f32); 7] = [
            (0., 0.),
            (1., 1.),
            (18., 9.),
            (240., 130.),
            (901., 517.),
            (3440., 1440.),
            (12000., 9000.),
        ];
        for seed in 1..=60_u64 {
            let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let mut random = |n: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 33) as usize % n
            };
            let mut l = Layout::default();
            let mut live: Vec<Id> = vec![];
            let mut next = 1;
            for step in 0..600 {
                if live.is_empty() || (live.len() < 24 && random(6) == 0) {
                    match random(4) {
                        0 => l.new_tab(next),
                        _ if live.is_empty() => l.new_tab(next),
                        1 => l.split(next, Axis::Rows),
                        _ => l.split(next, Axis::Columns),
                    }
                    live.push(next);
                    next += 1;
                    assert_eq!(l.focused(), next - 1);
                }
                let a = live[random(live.len())];
                let b = live[random(live.len())];
                let edge = EDGES[random(4)];
                let focused = l.focused();
                let mut keeps_focus = true;
                match random(12) {
                    0..=4 => {
                        let moved = l.move_pane(a, b, edge);
                        assert!(moved || a == b || l.tab_for(a) == l.tab_for(b));
                        assert!(a == b || l.tabs[l.tab_for(b).unwrap()].tree.beside(b, a, edge));
                    }
                    5 => {
                        l.break_out(a);
                    }
                    6 => assert_eq!(l.swap_panes(a, b), a != b),
                    7 => l.equalize(),
                    8 => {
                        l.resize_pane(a, edge, random(100) as f32 / 100. - 0.5);
                    }
                    9 => {
                        let n = l.tabs.len();
                        l.move_tab(random(n), random(n));
                    }
                    10 => {
                        l.focus(a);
                        keeps_focus = false;
                    }
                    _ => {
                        l.remove(a);
                        live.retain(|id| *id != a);
                        keeps_focus = a != focused;
                    }
                }
                check(&l, &live);
                if keeps_focus {
                    assert_eq!(l.focused(), focused);
                }
                if step % 5 == 0 {
                    for tab in &l.tabs {
                        for (w, h) in SIZES {
                            check_geometry(&tab.tree, Rect::new(3., 41., w, h));
                        }
                    }
                }
            }
        }
    }
}
