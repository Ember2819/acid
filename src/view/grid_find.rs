//! Narrow the live overview in place. The query is edited in the toolbar so
//! all the normal choices (open, inspect, pop out) act on the same tiles.
use super::*;
use crate::{bindings::Binding, commands::shortcut, icons::Icon, layout::neighbor};
use gpui::{FontWeight as W, Keystroke};

/// Prefer exact tile numbers and titles. A leading '#' restricts the search
/// to a tab, which can contain more than one terminal.
fn rank(query: &str, number: usize, title: &str, process: &str, path: &str) -> Option<u8> {
    let by_number = query.trim_start_matches('#').parse::<usize>().ok();
    if by_number == Some(number) {
        return Some(0);
    }
    if query.starts_with('#') {
        return None;
    }
    let title = title.to_lowercase();
    if title == query {
        return Some(0);
    }
    if title.starts_with(query) {
        return Some(1);
    }
    if title.contains(query) {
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
    (fuzzy(&title) || fuzzy(&detail)).then_some(4)
}

impl View {
    pub(super) fn filtering(&self) -> bool {
        self.menu == Some(Menu::Switch) && matches!(self.mode, Mode::Grid(_))
    }

    pub(super) fn grid_ids(&self, desk: &Workspace) -> Vec<Id> {
        if !self.filtering() || self.edit.value().trim().is_empty() {
            return desk.layout.all();
        }
        let query = self.edit.value().trim().to_lowercase();
        let mut ranked = Vec::new();
        for (i, tab) in desk.layout.tabs.iter().enumerate() {
            for id in tab.tree.ids() {
                let term = &desk.terms[&id];
                if let Some(score) = rank(
                    &query,
                    i + 1,
                    &desk.caption(id).title,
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
            if let Some(id) = self.grid_ids(desk).first() {
                self.mode = Mode::Grid(*id);
            }
            return;
        }
        let ids = self.grid_ids(desk);
        let Some(&first) = ids.first() else { return };
        let selected = self.selected(desk);
        let i = ids.iter().position(|i| *i == selected).unwrap_or(0);
        let id = ids[i];
        if action == Some(Action::PopOut) || key == "enter" || action == Some(Action::Float) {
            self.hide_menu(desk);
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
        let count = self.positions.len();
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
            t.ink(0.70),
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
        self.ime.field = Some(self.edit.draw(p, input, hint));
        p.text(
            Rect::new(area.right() - label_w - 2., bar.y, label_w + 2., bar.h),
            &label,
            12.,
            W::MEDIUM,
            t.ink(0.74),
        );
        self.hit(Target::Menu, area);
        if count == 0 {
            p.centered(
                self.size.center((self.size.w - 24.).min(400.), 40.),
                "No matching terminals",
                15.,
                W::MEDIUM,
                t.ink(0.7),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_ranking_prefers_titles_and_respects_numbers() {
        let score = |q, n| rank(q, n, "Büild tools", "cargo", "~/code/atlas");
        assert_eq!(score("büild tools", 1), Some(0));
        assert_eq!(score("büi", 1), Some(1));
        assert_eq!(score("tools", 1), Some(2));
        assert_eq!(score("cargo", 1), Some(3));
        assert_eq!(score("atlas", 1), Some(3));
        assert_eq!(score("btl", 1), Some(4));
        assert_eq!(score("01", 1), Some(0));
        assert_eq!(score("#12", 12), Some(0));
        assert_eq!(score("#1", 12), None);
        assert_eq!(score("missing", 1), None);
    }
}
