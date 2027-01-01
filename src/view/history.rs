//! Search one pane or an entire workspace. Capture one PTY at a time on the
//! background executor. Keep a bounded set of snapshots only while searching.
use super::*;
use crate::{
    icons::Icon,
    motion::Pose,
    terminal::{Screen, SearchSource},
    text_index::{Hit as Match, Hits, Query, Syntax, TextIndex},
    theme::mix,
};
use alacritty_terminal::{grid::Scroll, index::Line};
use gpui::{ClipboardItem, FontWeight as W, Keystroke, TextAlign, point};
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const OUTPUT_CHANGED: &str = "Output changed · Enter to refresh";
const SINGLE_LIMIT: usize = 20_000;
const ALL_LIMIT: usize = 3_000;
const PER_PANE: usize = 300;
const INDEX_BUDGET: usize = 24 * 1024 * 1024;

struct Job {
    stop: Arc<AtomicBool>,
    _task: gpui::Task<()>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Reuse idle panes across edits of the same query. Each worker gets a cheap
/// snapshot of this map, so cancelling it never leaves a lock or a partial
/// cache on the UI thread. Entries own no PTYs or terminal handles.
#[derive(Clone, Default)]
struct IndexCache {
    panes: HashMap<Id, (u64, Arc<TextIndex>)>,
    bytes: usize,
}

impl IndexCache {
    /// Wait briefly for a burst of keystrokes to settle. Long histories that
    /// we would have to read again benefit from a longer pause between scans.
    fn delay(&self, sources: &[(Id, SearchSource)]) -> Duration {
        let cold = sources
            .iter()
            .filter(|(id, source)| {
                self.panes
                    .get(id)
                    .is_none_or(|(revision, _)| *revision != source.revision())
            })
            .count();
        Duration::from_millis(match cold {
            0 => 14,
            1..=3 => 28,
            _ => 54,
        })
    }

    fn index(&mut self, id: Id, source: &SearchSource) -> Arc<TextIndex> {
        // Sample before capture. Output that races a capture can cause one
        // extra read, but cannot give an old snapshot a new revision.
        let revision = source.revision();
        if let Some((stamp, index)) = self.panes.get(&id)
            && *stamp == revision
        {
            return index.clone();
        }
        if let Some((_, old)) = self.panes.remove(&id) {
            self.bytes -= old.cache_bytes();
        }
        let index = Arc::new(source.capture());
        let cost = index.cache_bytes();
        if cost <= INDEX_BUDGET - self.bytes && source.revision() == revision {
            self.panes.insert(id, (revision, index.clone()));
            self.bytes += cost;
        }
        index
    }
}

#[derive(Default)]
struct Matches {
    groups: Vec<(Id, Hits)>,
    total: usize,
    kept: usize,
}

impl Matches {
    fn scan(
        sources: Vec<(Id, SearchSource)>,
        all: bool,
        query: &Query,
        stop: &AtomicBool,
        cache: &mut IndexCache,
    ) -> Option<Self> {
        let mut found = Self::default();
        // Leave room for every pane, even when a common word appears in
        // thousands of lines in the first one.
        let limit = if all {
            PER_PANE.min((ALL_LIMIT / sources.len().max(1)).max(1))
        } else {
            SINGLE_LIMIT
        };
        let cancelled = || stop.load(Ordering::Relaxed);
        for (id, source) in sources {
            if cancelled() {
                return None;
            }
            let index = cache.index(id, &source);
            if cancelled() {
                return None;
            }
            let hits = index.search_until(query, limit, cancelled)?;
            if !hits.list.is_empty() {
                found.total += hits.total;
                found.kept += hits.list.len();
                found.groups.push((id, hits));
            }
        }
        Some(found)
    }

    /// Tab order, newest match in each tab first.
    fn at(&self, mut n: usize) -> Option<(Id, usize, &Match)> {
        for (id, hits) in &self.groups {
            if n < hits.list.len() {
                return Some((*id, n, &hits.list[hits.list.len() - 1 - n]));
            }
            n -= hits.list.len();
        }
        None
    }
}

#[derive(Default)]
pub(super) struct Search {
    pub(super) wheel: f32,
    regex: bool,
    job: Option<Job>,
    dirty: bool,
    accept: bool,
    copy: bool,
    error: Option<String>,
    found: Matches,
    cache: IndexCache,
    cursor: usize,
    /// The hit under the cursor before a refresh. Matches printed since come before it.
    keep: Option<Match>,
}

impl Search {
    fn invalidate(&mut self) {
        *self = Self {
            regex: self.regex,
            cache: std::mem::take(&mut self.cache),
            dirty: true,
            ..Self::default()
        };
    }

    pub(super) fn reflow(&mut self) {
        // A resize cannot stand in for the refresh a stale result requires.
        if self.error.is_some() {
            return;
        }
        let cursor = self.cursor;
        let copy = self.copy;
        let keep = self
            .found
            .at(cursor)
            .map(|(.., hit)| hit.clone())
            .or(self.keep.take());
        self.invalidate();
        self.cursor = cursor;
        self.copy = copy;
        self.keep = keep;
    }

    fn pending(&self) -> bool {
        self.dirty || self.job.is_some()
    }

    /// A result list can change until this is over.
    pub(super) fn busy(&self) -> bool {
        self.pending()
    }

    pub(super) fn uses_regex(&self) -> bool {
        self.regex
    }

    pub(super) fn summary(&self) -> String {
        self.error
            .clone()
            .unwrap_or_else(|| match self.found.total {
                1 => "1 match".into(),
                n => format!("{n} matches"),
            })
    }

    fn step(&mut self, backwards: bool) {
        let n = self.found.kept;
        if n > 0 {
            self.cursor = (self.cursor + if backwards { 1 } else { n - 1 }) % n;
        }
    }

    fn select(&mut self, desk: &mut Workspace) {
        let Some((id, _, hit)) = self.found.at(self.cursor) else {
            return;
        };
        if let Some(term) = desk.terms.get_mut(&id)
            && (self.error.is_some() || !term.reveal(hit))
        {
            // A command emitted output past the limit of retained scrollback.
            // Never select an unrelated command at the same screen position.
            term.clear_selection();
            self.error = Some(OUTPUT_CHANGED.into());
        }
    }

    pub(super) fn highlights(&self, p: &mut Paint, area: Rect, m: Metrics, screen: &Screen) {
        if self.error.is_some() {
            return;
        }
        let Some((_, hits)) = self.found.groups.first() else {
            return;
        };
        let Some((_, _, selected)) = self.found.at(self.cursor) else {
            return;
        };
        let Some(shift) = selected.line_shift(screen.origin) else {
            return;
        };
        let top = Line(shift - screen.offset as i32);
        let end = top + screen.size.rows.saturating_sub(1);
        let visible = hits.within(top, end);
        if visible.is_empty() {
            return;
        }
        let live = TextIndex::viewport(&screen.cells, top, screen.size.columns, screen.origin);
        // The marks share a drawing order. Asking GPUI to find a separate
        // place for each one can be more expensive than drawing the terminal.
        p.clip(area, |p| {
            p.layer(|p| {
                let alpha = p.alpha;
                for (row, span, current) in live.highlights(visible, selected) {
                    let y = area.y + (row.0 - top.0) as f32 * m.height;
                    let x = area.x + span.start as f32 * m.width;
                    let mut r = Rect::new(x, y, span.len() as f32 * m.width, m.height);
                    // A solid line distinguishes the current match even in
                    // palettes where the two fills look almost the same.
                    if current {
                        let width = if m.height < 17. { 1. } else { 2. };
                        r = Rect::new(r.x, r.bottom() - width, r.w, width);
                    }
                    p.alpha = if current { alpha } else { alpha * 0.21 };
                    p.round(r, if current { 0. } else { 2. }, p.theme.accent);
                }
            })
        });
    }
}

impl View {
    /// The newest results, for the control socket.
    pub(super) fn result_rows(&self, desk: &Workspace) -> Vec<remote::Row> {
        const ROWS: usize = 200;
        let all = self.menu == Some(Menu::History);
        let current = if all {
            self.choice
        } else {
            self.history.cursor
        };
        (0..self.history.found.kept.min(ROWS))
            .filter_map(|i| Some((i, self.history.found.at(i)?)))
            .filter(|(_, (id, ..))| desk.terms.contains_key(id))
            .map(|(i, (id, _, hit))| remote::Row {
                // Only the list of all terminals has rows to click.
                reference: if all {
                    format!("item:{}", i + 1)
                } else {
                    format!("match:{}", i + 1)
                },
                label: hit.snippet.trim().to_owned(),
                detail: format!("pane {id}"),
                selected: i == current,
            })
            .collect()
    }

    /// Whether the list of all terminals has a result to choose at this place.
    pub(super) fn result_listed(&self, i: usize, desk: &Workspace) -> bool {
        let found = self.history.found.at(i);
        found.is_some_and(|(id, ..)| desk.terms.contains_key(&id))
    }

    /// Start work after event dispatch. This also handles IME commits, paste,
    /// keyboard repeats and pointer actions that edit the same field.
    pub(super) fn schedule_search(&mut self, cx: &mut Context<Self>) {
        if !self.history.dirty {
            return;
        }
        self.history.dirty = false;
        let all = self.menu == Some(Menu::History);
        let desk = self.workspace.read(cx);
        let ids = match self.menu {
            Some(Menu::History) => desk.layout.all(),
            Some(Menu::Find(id)) if desk.terms.contains_key(&id) => vec![id],
            _ => return,
        };
        let text = self.edit.value().to_owned();
        if text.is_empty() {
            self.history.accept = false;
            return;
        }
        let sources: Vec<_> = ids
            .into_iter()
            .filter_map(|id| Some((id, desk.terms.get(&id)?.search_source())))
            .collect();
        let syntax = if self.history.regex {
            Syntax::Regex
        } else {
            Syntax::Literal
        };
        let stop = Arc::new(AtomicBool::new(false));
        let token = stop.clone();
        let mut cache = self.history.cache.clone();
        let delay = cache.delay(&sources);
        let task = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(delay).await;
            let (result, cache) = cx
                .background_executor()
                .spawn(async move {
                    let result = Query::new(&text, syntax)
                        .map(|query| Matches::scan(sources, all, &query, &token, &mut cache));
                    (result, cache)
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                let search = &mut this.history;
                search.job = None;
                search.cache = cache;
                match result {
                    Ok(Some(found)) => {
                        if let Some(hit) = search.keep.take() {
                            if let Some(n) = found
                                .groups
                                .first()
                                .and_then(|(_, hits)| hit.find_in(hits, search.cursor))
                            {
                                search.cursor = n;
                            } else {
                                search.error = Some(OUTPUT_CHANGED.into());
                            }
                        }
                        search.cursor = search.cursor.min(found.kept.saturating_sub(1));
                        search.found = found;
                    }
                    Ok(None) => return,
                    Err(message) => search.error = Some(message),
                }
                this.workspace
                    .clone()
                    .update(cx, |desk, cx| match this.menu {
                        Some(Menu::Find(id)) => {
                            this.history.select(desk);
                            if std::mem::take(&mut this.history.copy) {
                                this.copy_search(id, desk, cx);
                            }
                        }
                        Some(Menu::History) if this.history.accept => {
                            this.history.accept = false;
                            this.accept_history(desk, cx);
                        }
                        _ => {}
                    });
                cx.notify();
            });
        });
        self.history.job = Some(Job { stop, _task: task });
    }

    fn update_search(&mut self, desk: &mut Workspace) {
        if let Some(Menu::Find(id)) = self.menu
            && let Some(term) = desk.terms.get_mut(&id)
        {
            term.clear_selection();
        }
        self.choice = 0;
        self.menu_scroll = Default::default();
        self.history.invalidate();
    }

    pub(super) fn toggle_regex(&mut self, desk: &mut Workspace) {
        self.history.regex = !self.history.regex;
        self.update_search(desk);
    }

    pub(super) fn toggle_scope(&mut self, desk: &mut Workspace, cx: &mut Context<Workspace>) {
        if self.single.is_some() {
            return;
        }
        self.update_search(desk);
        self.menu = if self.menu == Some(Menu::History) {
            let id = self.selected(desk);
            Self::bring_here(id, desk, cx);
            if matches!(self.mode, Mode::Grid(_)) {
                self.change_tab(id, desk);
            }
            Some(Menu::Find(id))
        } else {
            Some(Menu::History)
        };
        self.motion.remove(Key::Menu);
    }

    pub(super) fn step_search(&mut self, back: bool, desk: &mut Workspace) {
        if self.history.error.is_some() || self.history.found.kept == 0 {
            if !self.history.pending() {
                self.update_search(desk);
            }
            return;
        }
        self.history.step(back);
        self.history.select(desk);
    }

    pub(super) fn accept_history(&mut self, desk: &mut Workspace, cx: &mut Context<Workspace>) {
        if self.history.pending() {
            self.history.accept = true;
            return;
        }
        let Some((id, recent, hit)) = self.history.found.at(self.choice) else {
            self.update_search(desk);
            return;
        };
        let Some(term) = desk.terms.get_mut(&id) else {
            self.update_search(desk);
            return;
        };
        let hit = hit.clone();
        if !term.reveal(&hit) {
            self.update_search(desk);
            self.flash("Output changed · search refreshed", cx);
            return;
        }
        Self::bring_here(id, desk, cx);
        self.change_tab(id, desk);
        // Re-query after the destination has been resized to its tab.
        self.menu = Some(Menu::Find(id));
        self.history.invalidate();
        self.history.cursor = recent;
        self.history.keep = Some(hit);
        self.motion.remove(Key::Menu);
        cx.notify();
    }

    pub(super) fn copy_search(
        &mut self,
        id: Id,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        if self.history.pending() {
            self.history.copy = true;
            return;
        }
        if self.history.error.is_some() {
            return;
        }
        let Some((owner, _, hit)) = self.history.found.at(self.history.cursor) else {
            return;
        };
        if owner != id {
            return;
        }
        let Some(term) = desk.terms.get_mut(&id) else {
            return;
        };
        if let Some(text) = term.copy_hit(hit) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.flash("Copied", cx);
        } else {
            term.clear_selection();
            self.history.error = Some(OUTPUT_CHANGED.into());
            cx.notify();
        }
    }

    pub(super) fn search_key(
        &mut self,
        k: &Keystroke,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let key = k.key.as_str();
        let m = k.modifiers;
        let all = self.menu == Some(Menu::History);
        if m.alt && key == "r" {
            return self.toggle_regex(desk);
        }
        if m.alt && key == "a" {
            return self.toggle_scope(desk, cx);
        }
        if key == "c" && m.control && m.shift {
            if let Some(Menu::Find(id)) = self.menu {
                self.copy_search(id, desk, cx);
            }
            return;
        }
        if all {
            let n = self.history.found.kept.max(1);
            match key {
                "enter" => self.accept_history(desk, cx),
                "up" => self.choice = (self.choice + n - 1) % n,
                "down" => self.choice = (self.choice + 1) % n,
                "pageup" => self.choice = self.choice.saturating_sub(6),
                "pagedown" => self.choice = (self.choice + 6).min(n - 1),
                "tab" => self.choice = (self.choice + if m.shift { n - 1 } else { 1 }) % n,
                _ => self.edit_query(k, desk, cx),
            }
        } else if matches!(key, "pageup" | "pagedown") {
            if let Some(Menu::Find(id)) = self.menu
                && let Some(term) = desk.terms.get_mut(&id)
            {
                term.scroll(if key == "pageup" {
                    Scroll::PageUp
                } else {
                    Scroll::PageDown
                });
            }
        } else if matches!(key, "up" | "down" | "enter") || (key == "g" && m.control) {
            self.step_search(key == "up" || m.shift, desk);
        } else {
            self.edit_query(k, desk, cx);
        }
    }

    fn edit_query(&mut self, k: &Keystroke, desk: &mut Workspace, cx: &App) {
        let before = self.edit.value().to_owned();
        self.edit.edit(k, cx);
        if before != self.edit.value() {
            self.update_search(desk);
        }
    }
}

/// Use the existing header. A floating search box can cover the very
/// match we scrolled to, and reserving a terminal row would resize TUIs.
pub(super) fn inline(head: Rect) -> Rect {
    let height = (head.h - 8.).clamp(24., 34.);
    let width = if head.w < 558. { head.w - 16. } else { 428. };
    Rect::new(
        head.right() - 8. - width,
        head.cy() - height * 0.5,
        width,
        height,
    )
}

impl View {
    fn find_slot(&self, desk: &Workspace) -> (Rect, bool) {
        if self.single.is_some() || matches!(self.mode, Mode::Lift(..)) {
            if let Some(head) = self.hits.iter().rev().find(
                |h| matches!(h.target, Target::Header(id) if self.menu == Some(Menu::Find(id))),
            ) {
                return (inline(head.bounds), false);
            }
        } else if self.sidebar(desk) {
            return (
                Rect::new(8., 7., draw::sidebar_width(self.size) - 16., 32.),
                true,
            );
        }
        (inline(Rect::new(0., 0., self.size.w, draw::BAR)), false)
    }

    /// While Find owns the keyboard, show which terminal it searches where
    /// the tab strip normally sits. A pane header already has this label.
    fn find_title(&self, desk: &Workspace, p: &mut Paint, end: f32) {
        let t = p.theme;
        let bar = Rect::new(0., 0., self.size.w, draw::BAR);
        p.round(bar, 0., t.base());
        p.round(Rect::new(0., bar.bottom() - 1., bar.w, 1.), 0., t.ink(0.06));
        let Some(Menu::Find(id)) = self.menu else {
            return;
        };
        if end < 96. || !desk.terms.contains_key(&id) {
            return;
        }
        let label = desk.caption(id);
        let mut x = 16.;
        if end > 320. {
            x += p.text(
                Rect::new(x, 0., 128., bar.h),
                &desk.name,
                13.,
                W::SEMIBOLD,
                t.text(),
            ) + 16.;
            p.round(Rect::new(x, bar.cy() - 9., 1., 18.), 0., t.ink(0.16));
            x += 16.;
        }
        if desk.settings.tab_numbers {
            let w = p.number_width(label.number.len());
            p.number(Rect::new(x, 0., w, bar.h), &label.number, t.accent);
            x += w + 9.;
        }
        x += p.text(
            Rect::new(x, 0., end - x - 12., bar.h),
            &label.title,
            13.,
            W::SEMIBOLD,
            t.text(),
        ) + 11.;
        if end - x > 70. {
            let detail = if label.group.is_empty() {
                &label.detail
            } else {
                &label.group
            };
            p.text(
                Rect::new(x, 0., end - x - 12., bar.h),
                detail,
                13.,
                W::NORMAL,
                t.secondary(0.64),
            );
        }
    }

    pub(super) fn draw_search(&mut self, desk: &Workspace, p: &mut Paint) {
        let all = self.menu == Some(Menu::History);
        let closed = matches!(self.menu, Some(Menu::Find(id)) if !desk.terms.contains_key(&id));
        let t = p.theme;
        let area = self.size.inset(12.);
        let (slot, stacked) = if all {
            (Rect::default(), false)
        } else {
            self.find_slot(desk)
        };
        let field_h = if all { 50. } else { slot.h };
        let line_h = 34.;
        let results = self.history.found.kept;
        let available = ((area.h * 0.8 - field_h - 12.) / line_h)
            .floor()
            .clamp(1., 10.) as usize;
        let count = results.clamp(1, available);
        self.choice = self.choice.min(results.saturating_sub(1));
        let rect = if all {
            let width = (area.w * 0.62).clamp(568., 718.);
            let mut rect = area.center(width, field_h + 7. + count as f32 * line_h);
            rect.y = (self.size.h * 0.15).min(136.);
            rect.clamp_inside(area)
        } else {
            slot
        };
        let pose = if all {
            self.motion.animate(
                Key::Menu,
                Pose::new(rect.scaled(0.98).offset(0., -5.), 0., 1.),
                Pose::new(rect, 1., 1.),
                145.,
            )
        } else {
            // Keep the field locked to the header while its pane moves.
            let alpha = self.motion.value(Key::Menu, 1., 135.);
            Pose::new(rect.offset(0., -3. * (1. - alpha)), alpha, 1.)
        };
        let r = pose.rect.rounded();
        self.hit(Target::Dismiss, self.size);
        self.hit(Target::Menu, r);
        if all {
            p.alpha = pose.alpha * 0.31;
            p.round(self.size, p.window_radius, 0x020409);
        }
        p.alpha = pose.alpha;
        if all {
            p.popup(r, radius::PANEL, 22., 0.32);
        } else {
            if self.single.is_none() && self.mode == Mode::Tabs && !stacked {
                self.find_title(desk, p, r.x);
            }
            p.panel(r, radius::CONTROL, t.panel(), Some(t.ink(0.17)));
        }
        let row = Rect::new(r.x + 8., r.y, r.w - 16., field_h);
        let tools = if stacked {
            let controls = Rect::new(r.x, row.bottom() + 3., r.w, 32.);
            self.hit(Target::Menu, controls);
            controls
        } else {
            row
        };
        let mut end = tools.right();
        p.icon(
            Icon::Search,
            Rect::new(row.x, row.y, 26., row.h),
            16.,
            t.ink(0.7),
        );
        let mut button = |view: &mut View, target, icon, on| {
            end -= 28.;
            let b = Rect::new(end, tools.cy() - 13., 26., 26.);
            let ink = if on { t.accent } else { t.ink(0.79) };
            if on || view.hover == Some(target) {
                p.round(
                    b,
                    radius::SMALL,
                    if on {
                        mix(t.panel(), t.accent, 0.17)
                    } else {
                        t.ink(0.11)
                    },
                );
            }
            if let Some(icon) = icon {
                p.icon(icon, b, 16., ink);
            } else {
                p.centered(b, ".*", 15., W::SEMIBOLD, ink);
            }
            view.hit(target, b);
        };
        if !all && !closed {
            button(self, Target::FindNext(false), Some(Icon::Down), false);
            button(self, Target::FindNext(true), Some(Icon::Up), false);
        }
        if self.single.is_none() {
            button(self, Target::SearchScope, Some(Icon::Grid), all);
        }
        button(self, Target::Regex, None, self.history.regex);
        if !closed && !self.edit.value().is_empty() && self.history.error.is_none() {
            let status = if self.history.pending() {
                "…".to_owned()
            } else if results == 0 {
                "No matches".to_owned()
            } else if all {
                let total = self.history.found.total;
                if total > results {
                    format!("{results} of {total}")
                } else if total == 1 {
                    "1 match".into()
                } else {
                    format!("{total} matches")
                }
            } else {
                let total = self.history.found.total;
                format!("{} / {total}", total.saturating_sub(self.history.cursor))
            };
            let width = p.measure(&status, 12., W::MEDIUM).ceil() + 3.;
            let left = if stacked { tools.x } else { row.x + 78. };
            if end - width >= left {
                end = (end - width - 8.).max(left);
                p.text(
                    Rect::new(
                        if stacked { tools.x + 2. } else { end },
                        tools.y,
                        width,
                        tools.h,
                    ),
                    &status,
                    12.,
                    W::MEDIUM,
                    t.ink(0.66),
                );
            }
        }
        let placeholder = if all {
            "Find in all terminals"
        } else {
            "Find in terminal"
        };
        let field_end = if stacked { row.right() } else { end - 7. };
        self.ime.field = Some(self.edit.draw(
            p,
            Rect::new(row.x + 29., row.y, field_end - row.x - 29., row.h),
            placeholder,
        ));
        let y = row.bottom();
        if closed || self.history.error.is_some() {
            let message = if all {
                Rect::new(row.x + 7., y - 3., row.w - 14., r.bottom() - y - 3.)
            } else {
                let w = r.w.max(318.);
                let x = if stacked { r.x } else { r.right() - w };
                let rect =
                    Rect::new(x, tools.bottom() + 6., w, 32.).clamp_inside(self.size.inset(6.));
                self.hit(Target::Menu, rect);
                p.popup(rect, radius::CONTROL, 14., 0.24);
                Rect::new(rect.x + 10., rect.y, rect.w - 20., rect.h)
            };
            if closed {
                p.text(
                    message,
                    "Terminal closed  ·  Alt+A to search all terminals",
                    12.,
                    W::MEDIUM,
                    t.ink(0.78),
                );
            } else if let Some(error) = &self.history.error {
                p.text(message, error, 12., W::MEDIUM, t.ansi[1]);
            }
        } else if all {
            p.round(Rect::new(r.x + 13., y - 2., r.w - 26., 1.), 0., t.ink(0.11));
            if results == 0 {
                let hint = if self.history.pending() {
                    "Searching scrollback…".into()
                } else if self.edit.value().is_empty() {
                    format!(
                        "{} terminals    ·    Alt R   Regular expression    ·    Alt A   Current terminal",
                        desk.terms.len()
                    )
                } else {
                    "No matching output".to_owned()
                };
                p.centered(
                    Rect::new(row.x + 7., y + 2., row.w - 14., line_h),
                    &hint,
                    12.,
                    W::NORMAL,
                    t.ink(0.68),
                );
            } else {
                let start = self.menu_scroll.reveal(self.choice, results, count);
                let result_row = |i: usize| {
                    Rect::new(row.x, y + 2. + line_h * (i - start) as f32, row.w, line_h)
                };
                let goal = result_row(self.choice);
                let hi = self.motion.rect(Key::Choice, goal, goal, 105.);
                let address_w = p.number_width(desk.layout.address_digits()).max(28.);
                p.clip(r.inset(2.), |p| {
                    p.round(hi, radius::CONTROL, mix(t.panel(), t.accent, 0.15));
                    let mut group = None;
                    for i in start..start + count {
                        let Some((id, _, hit)) = self.history.found.at(i) else {
                            break;
                        };
                        let b = result_row(i);
                        if !desk.terms.contains_key(&id) {
                            continue;
                        }
                        let name_w = (b.w * 0.22).min(120.);
                        // Keep the first visible result labeled even when the
                        // beginning of its group has already scrolled away.
                        if group != Some(id) {
                            group = Some(id);
                            let caption = desk.caption(id);
                            let ink = if i == self.choice {
                                t.accent
                            } else {
                                t.ink(0.67)
                            };
                            p.number(
                                Rect::new(b.x + 4., b.y, address_w, b.h),
                                &caption.number,
                                ink,
                            );
                            p.text(
                                Rect::new(b.x + address_w + 11., b.y, name_w, b.h),
                                &caption.title,
                                13.,
                                W::MEDIUM,
                                t.text(),
                            );
                        }
                        let code_x = b.x + name_w + address_w + 20.;
                        let code = Rect::new(code_x, b.y, b.right() - code_x - 10., b.h);
                        snippet(p, code, hit);
                        self.hit(Target::MenuItem(i), b);
                    }
                    let list = Rect::new(r.x, y + 2., r.w, r.bottom() - y - 7.);
                    self.menu_scroll.draw_thumb(p, list, line_h);
                });
            }
        }
        p.alpha = 1.;
    }
}

fn snippet(p: &mut Paint, bounds: Rect, hit: &Match) {
    if bounds.w < 24. {
        return;
    }
    let t = p.theme;
    let line = p.mono_line(&hit.snippet, 13., t.ink(0.94));
    // Use the positions from the run that is actually being painted. Shaping
    // the two halves separately drifts around fallback and combining glyphs.
    let a = f32::from(line.x_for_index(hit.highlight.start));
    let b = f32::from(line.x_for_index(hit.highlight.end));
    let lead = a.min(b);
    let width = (b - a).abs();
    let extent = f32::from(line.width);
    let mut clip = bounds;
    let mut x = bounds.x;
    if extent > bounds.w {
        // Show as much context as fits. Snap both edges to glyph starts so
        // the crop never cuts a double-width character in half.
        let pad = 13.;
        let room = (bounds.w - 2. * pad - width).max(0.);
        let desired = (lead - room * 0.42).clamp(0., extent - bounds.w + pad);
        let positions = || {
            line.runs
                .iter()
                .flat_map(|run| run.glyphs.iter())
                .map(|glyph| f32::from(glyph.position.x))
        };
        let first = positions()
            .find(|&at| at >= desired)
            .unwrap_or(lead)
            .min(lead);
        let ellipsis = |p: &mut Paint, x| {
            p.centered(
                Rect::new(x, bounds.y, pad, bounds.h),
                "…",
                12.,
                W::NORMAL,
                t.ink(0.65),
            );
        };
        if first > 0. {
            ellipsis(p, bounds.x);
            clip.x += pad;
            x = (clip.x - first).round();
        }
        clip.w = bounds.right() - clip.x;
        if x + extent > bounds.right() + 0.5 {
            let limit = bounds.right() - x - pad;
            let last = positions()
                .take_while(|&at| at <= limit)
                .last()
                .unwrap_or(first);
            clip.w = (x + last - clip.x).max(0.);
            ellipsis(p, clip.right());
        }
    }
    p.clip(clip, |p| {
        p.round(
            Rect::new(x + lead - 1., bounds.cy() - 9., width + 2., 18.),
            2.,
            mix(t.panel(), t.accent, 0.28),
        );
        let origin = point(px(x), px((bounds.cy() - 10.).round()));
        let _ = line.paint(origin, px(20.), TextAlign::Left, None, p.window, p.cx);
    });
}

#[cfg(test)]
mod index_tests {
    use super::*;
    use crate::{
        terminal::{Size, Terminal},
        theme::Theme,
    };

    #[test]
    fn queries_reuse_the_index_only_until_the_pane_changes() {
        let (tx, _rx) = async_channel::unbounded();
        let mut term = Terminal::spawn(
            1,
            "/tmp".into(),
            &["sh".into(), "-c".into(), "read -r line".into()],
            Size::default(),
            Theme::default(),
            tx,
        )
        .unwrap();
        let src = term.search_source();
        let mut search = Search::default();
        let initial = search.cache.index(1, &src);
        search.invalidate();
        assert!(Arc::ptr_eq(&initial, &search.cache.index(1, &src)));
        term.resize(Size {
            columns: 42,
            ..Size::default()
        });
        let resized = search.cache.index(1, &src);
        assert!(!Arc::ptr_eq(&initial, &resized));
        assert_eq!(search.cache.bytes, resized.cache_bytes());
        // Simulate enough other panes to leave only one byte of capacity.
        let mut full = IndexCache {
            bytes: INDEX_BUDGET - 1,
            ..Default::default()
        };
        let uncached = full.index(1, &src);
        assert!(!Arc::ptr_eq(&uncached, &full.index(1, &src)));
        assert!(full.panes.is_empty());
        let weak = Arc::downgrade(&resized);
        drop(resized);
        assert!(weak.upgrade().is_some());
        drop(search);
        assert!(weak.upgrade().is_none());
    }
}
