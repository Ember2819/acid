//! Narrow the live overview in place. The query is edited in the toolbar so
//! all the normal choices (open, inspect, pop out) act on the same tiles.
use super::*;
use crate::{activity::Mark, bindings::Binding, commands::shortcut, icons::Icon, layout::neighbor};
use gpui::{FontWeight as W, Keystroke};

/// A tab number matches every pane in that tab. A dotted address singles
/// one out. Allow the same leading zeroes that appear in the interface.
fn address(text: &str, tab: usize, pane: Option<usize>) -> bool {
    let (left, right) = text.split_once('.').unwrap_or((text, ""));
    left.parse::<usize>().ok() == Some(tab)
        && (right.is_empty() || pane.is_some_and(|n| right.parse::<usize>().ok() == Some(n)))
}

fn scope(text: &str, tab: usize, pane: Option<usize>, mark: Mark) -> bool {
    match text {
        "" => true,
        "alert" => mark.is_alert(),
        "failed" => mark == Mark::Failed,
        "ready" => mark == Mark::Ready,
        "running" => mark == Mark::Running,
        number => address(number, tab, pane),
    }
}

fn rank(query: &str, title: &str, group: &str, process: &str, path: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let title = title.to_lowercase();
    if title == query {
        return Some(0);
    }
    let group = group.to_lowercase();
    if title.starts_with(query) || group.starts_with(query) {
        return Some(1);
    }
    if title.contains(query) || group.contains(query) {
        return Some(2);
    }
    let detail = format!("{process} {path}").to_lowercase();
    if detail.contains(query) {
        return Some(3);
    }
    let fuzzy = |s: &str| {
        let mut chars = s.chars();
        query.chars().all(|ch| chars.any(|c| c == ch))
    };
    (fuzzy(&title) || fuzzy(&group) || fuzzy(&detail)).then_some(4)
}

/// Keep the result set still under an interactive preview. Typing in the shell
/// can change its title, folder or status. Recheck the query on the way back.
pub(super) struct PausedFilter {
    edit: menu::Editor,
    origin: Option<Id>,
    pub visible: Vec<Id>,
}

impl View {
    pub(super) fn pause_filter(&mut self, id: Id) {
        if !self.filtering() {
            return;
        }
        let mut visible: Vec<_> = self.positions.iter().map(|&(id, _)| id).collect();
        // Input can arrive before the next frame has laid out the results.
        if !visible.contains(&id) {
            visible.push(id);
        }
        self.cancel_field_paste();
        self.paused_filter = Some(PausedFilter {
            edit: std::mem::take(&mut self.edit),
            origin: self.filter_origin.take(),
            visible,
        });
        self.menu = None;
        self.hover = None;
    }

    pub(super) fn return_to_grid(&mut self, id: Id, desk: &Workspace) {
        self.mode = Mode::Grid(id);
        if let Some(previous) = self.paused_filter.take()
            && self.menu.is_none()
        {
            self.menu = Some(Menu::Switch);
            self.edit = previous.edit;
            self.filter_origin = previous.origin;
            let ids = self.matching_terminals(desk);
            if !ids.contains(&id) {
                self.select_match(&ids, desk);
            }
        }
    }

    pub(super) fn filtering(&self) -> bool {
        self.menu == Some(Menu::Switch) && matches!(self.mode, Mode::Grid(_))
    }

    /// Shared by the overview and the keyboard switcher. A leading "#"
    /// restricts the result set and can be followed by an ordinary query.
    pub(super) fn matching_terminals(&self, desk: &Workspace) -> Vec<Id> {
        let text = self.edit.value().trim().to_lowercase();
        if text.is_empty() {
            return desk.layout.all();
        }
        let (filter, query) = match text.strip_prefix('#') {
            Some(tail) => tail.split_once(char::is_whitespace).unwrap_or((tail, "")),
            None => ("", text.as_str()),
        };
        let query = query.trim_start();
        let mut ranked = Vec::new();
        for (i, tab) in desk.layout.tabs.iter().enumerate() {
            let ids = tab.tree.ids();
            for (j, &id) in ids.iter().enumerate() {
                let pane = (ids.len() > 1).then_some(j + 1);
                let term = &desk.terms[&id];
                if !scope(filter, i + 1, pane, term.activity.mark()) {
                    continue;
                }
                if query.is_empty() || address(query, i + 1, pane) {
                    ranked.push((0, id));
                    continue;
                }
                let caption = desk.describe(id, i, pane.map(|n| n - 1));
                if let Some(score) = rank(
                    query,
                    &caption.title,
                    &caption.group,
                    &term.process,
                    &term.path(),
                ) {
                    ranked.push((score, id));
                }
            }
        }
        ranked.sort_by_key(|(score, _)| *score);
        ranked.into_iter().map(|(_, id)| id).collect()
    }

    /// The highlighted overview tile may be different from the last tab.
    /// A query with no matches must keep that starting point for Escape.
    pub(super) fn select_match(&mut self, ids: &[Id], desk: &Workspace) {
        let fallback = self.filter_origin.filter(|i| desk.terms.contains_key(i));
        self.mode = Mode::Grid(
            ids.first()
                .copied()
                .or(fallback)
                .unwrap_or_else(|| desk.layout.focused()),
        );
    }

    pub(super) fn grid_find_key(
        &mut self,
        k: &Keystroke,
        w: &mut Window,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let action = match desk.bindings.resolve(k) {
            Binding::Default => shortcut(k),
            Binding::Action(action) => Some(action),
            _ => None,
        };
        if matches!(action, Some(Action::Switch)) || k.key == "escape" {
            self.hide_menu(desk);
            return;
        }
        if let Some(action @ (Action::Overview | Action::New | Action::History)) = action {
            self.hide_menu(desk);
            self.invoke(action, w, desk, cx);
            return;
        }
        let key = k.key.as_str();
        let m = k.modifiers;
        if !matches!(key, "enter" | "tab" | "down" | "up" | "left" | "right")
            && !matches!(action, Some(Action::Float | Action::PopOut))
        {
            self.edit.edit(k, cx);
            // Resolve immediately. A second key, including Enter, may arrive
            // before the next GPUI frame.
            self.select_match(&self.matching_terminals(desk), desk);
            return;
        }
        let ids = self.matching_terminals(desk);
        let Some(&first) = ids.first() else { return };
        let selected = self.selected(desk);
        let i = ids.iter().position(|i| *i == selected).unwrap_or(0);
        let id = ids[i];
        if action == Some(Action::PopOut) || key == "enter" || action == Some(Action::Float) {
            self.pause_filter(id);
            if let Some(filter) = &mut self.paused_filter {
                filter.visible = ids;
            }
            self.mode = Mode::Grid(id);
            if action == Some(Action::PopOut) {
                self.invoke(Action::PopOut, w, desk, cx);
            } else if key == "enter" || desk.detached.contains_key(&id) {
                self.invoke(Action::Focus(id), w, desk, cx);
            } else {
                self.lift(id);
            }
            return;
        }
        let next = if key == "tab" {
            let step = if m.shift { ids.len() - 1 } else { 1 };
            ids[(i + step) % ids.len()]
        } else if let Some((dx, dy)) = controls::direction(key) {
            neighbor(&self.positions, id, dx, dy)
                .filter(|other| ids.contains(other))
                .unwrap_or(id)
        } else {
            first
        };
        self.mode = Mode::Grid(next);
    }

    pub(super) fn draw_filter(&mut self, bar: Rect, desk: &Workspace, p: &mut Paint) {
        let t = p.theme;
        let count = self
            .paused_filter
            .as_ref()
            .map_or_else(|| self.positions.len(), |filter| filter.visible.len());
        let label = format!("{count} / {}", desk.terms.len());
        let label_w = p.measure(&label, 12., W::MEDIUM);
        let progress = self.motion.value(Key::GridFilter, 1., 190.);
        let width = (bar.w - 4.).clamp(1., 398.);
        let area = Rect::new(bar.right() - width, bar.y, width, bar.h).rounded();
        let room = area.x - bar.x - 24.;
        if room > 54. {
            p.text(
                Rect::new(bar.x, bar.y, room.min(230.), bar.h),
                &desk.name,
                15.,
                W::SEMIBOLD,
                t.text(),
            );
        }
        let x = area.x + 26.;
        p.icon(
            Icon::Search,
            Rect::new(area.x, bar.y, 20., bar.h),
            16.,
            t.secondary(0.70),
        );
        p.round(
            Rect::new(
                area.right() - area.w * progress,
                bar.bottom() + 1.,
                area.w * progress,
                1.,
            ),
            0.,
            t.ink(0.24),
        );
        let input = Rect::new(x, bar.y, area.right() - x - label_w - 18., bar.h);
        let hint = if input.w > 244. {
            "Filter by title, folder or number"
        } else {
            "Filter"
        };
        if let Some(filter) = &self.paused_filter {
            filter.edit.paint_field(p, input, hint, false);
        } else {
            self.ime.field = Some(self.edit.draw(p, input, hint));
            self.hit(Target::Menu, area);
        }
        p.text(
            Rect::new(area.right() - label_w - 2., bar.y, label_w + 2., bar.h),
            &label,
            12.,
            W::MEDIUM,
            t.secondary(0.74),
        );
        if count == 0 {
            p.centered(
                self.size.center((self.size.w - 24.).min(400.), 40.),
                "No matching terminals",
                15.,
                W::MEDIUM,
                t.secondary(0.7),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_ranking_prefers_titles_and_includes_the_group() {
        let score = |q| rank(q, "Büild tools", "Compilers", "cargo", "~/code/atlas");
        assert_eq!(score("büild tools"), Some(0));
        assert_eq!(score("büi"), Some(1));
        assert_eq!(score("tools"), Some(2));
        assert_eq!(score("compilers"), Some(1));
        assert_eq!(score("cargo"), Some(3));
        assert_eq!(score("atlas"), Some(3));
        assert_eq!(score("btl"), Some(4));
        assert_eq!(score("missing"), None);
    }

    #[test]
    fn a_scope_can_refer_to_a_tab_a_split_or_an_alert() {
        assert!(address("01", 1, None));
        assert!(address("2", 2, Some(3)));
        assert!(address("02.03", 2, Some(3)));
        assert!(!address("2.1", 2, Some(3)));
        assert!(!address("2.1", 2, None));
        assert!(!address("2.1.2", 2, Some(1)));
        assert!(!address("1", 12, None));
        assert!(scope("alert", 1, None, Mark::Failed));
        assert!(scope("alert", 2, Some(2), Mark::Ready));
        assert!(!scope("alert", 3, None, Mark::Running));
        assert!(scope("running", 3, None, Mark::Running));
        assert!(!scope("failed", 3, None, Mark::Ready));
    }
}
