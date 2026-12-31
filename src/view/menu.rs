use super::layout_preview::Position;
use super::parts::{BUTTON, FIELD, GUTTER, INSET, NOTE, ROW, TEXT, Tone};
use super::*;
use crate::motion::Pose;
use crate::{
    commands::{Command, commands, filter},
    icons::Icon,
    settings::WriteOutcome,
    terminal::clean_label,
};
use gpui::{ClipboardItem, FontWeight as W, Keystroke};
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;
mod paste;

impl Menu {
    /// An action on an old pane must never apply to its successor. Find and
    /// Rename keep their own fields so their text can still be used.
    fn action_target_gone(self, desk: &Workspace) -> bool {
        matches!(self, Self::Context(i) | Self::Tab(i) | Self::Confirm(i)
            if !desk.terms.contains_key(&i))
            || matches!(self, Self::ConfirmTab(id) if !desk.layout.tabs.iter().any(|t| t.id == id))
    }
}

fn draw_warning(p: &mut Paint, rect: Rect, text: &str) {
    let t = p.theme;
    let ink = crate::theme::mix(t.text(), t.ansi[1], 0.6);
    if let Some((first, second)) = p.wrap_once(text, rect.w, 12., W::NORMAL) {
        let line = Rect {
            h: rect.h * 0.5,
            ..rect
        };
        p.text(line, first, 12., W::NORMAL, ink);
        p.text(line.offset(0., line.h), second, 12., W::NORMAL, ink);
    } else {
        p.text(rect, text, 12., W::NORMAL, ink);
    }
}

/// Keep the list still when moving the highlight within the visible rows.
/// A trackpad can send many fractional deltas per row.
#[derive(Default)]
pub(super) struct ListScroll {
    start: usize,
    total: usize,
    rows: usize,
    pixels: f32,
}

impl ListScroll {
    pub fn reveal(&mut self, choice: usize, total: usize, rows: usize) -> usize {
        self.total = total;
        self.rows = rows;
        self.start = self
            .start
            .min(choice)
            .max((choice + 1).saturating_sub(rows))
            .min(total.saturating_sub(rows));
        self.start
    }

    /// Place the indicator in the gutter outside the selection highlight.
    pub fn draw_thumb(&self, p: &mut Paint, list: Rect, row: f32) {
        if self.total <= self.rows {
            return;
        }
        let below = self.total - self.rows - self.start;
        let track = Rect::new(
            list.x,
            list.y + 3.,
            list.w,
            (self.rows as f32 * row - 6.).min(list.h - 6.),
        );
        p.scroll_thumb(track, self.start as f32 * row, below as f32 * row);
    }

    pub fn scroll(&mut self, choice: &mut usize, delta: f32) {
        self.pixels += delta;
        let steps = (self.pixels / 28.) as isize;
        self.pixels -= 28. * steps as f32;
        self.start = self
            .start
            .saturating_add_signed(steps)
            .min(self.total.saturating_sub(self.rows));
        *choice = choice
            .saturating_add_signed(steps)
            .min(self.total.saturating_sub(1));
    }
}

#[derive(Clone, Copy)]
pub(super) enum Step {
    Up,
    Down,
    PageUp,
    PageDown,
}

impl Step {
    fn from_key(k: &Keystroke) -> Option<Self> {
        Some(match k.key.as_str() {
            "up" => Self::Up,
            "tab" if k.modifiers.shift => Self::Up,
            "down" | "tab" => Self::Down,
            "pageup" => Self::PageUp,
            "pagedown" => Self::PageDown,
            _ => return None,
        })
    }

    pub(super) fn apply(self, choice: &mut usize, count: usize) {
        let n = count.max(1);
        *choice = match self {
            Self::Up => (*choice + n - 1) % n,
            Self::Down => (*choice + 1) % n,
            Self::PageUp => choice.saturating_sub(7),
            Self::PageDown => (*choice + 7).min(n - 1),
        };
    }
}

#[derive(Default)]
pub(super) struct Editor {
    text: String,
    at: usize,
    all: bool,
    paste: Option<paste::Pending>,
    paste_failed: bool,
    message: bool,
}

impl Editor {
    /// For text of several lines, as long as an agent takes.
    pub(super) fn message() -> Self {
        Self {
            message: true,
            ..Self::default()
        }
    }

    fn limit(&self) -> usize {
        if self.message {
            crate::agents::MESSAGE_LIMIT
        } else {
            512
        }
    }

    fn sanitized(text: &str, message: bool) -> String {
        if !message {
            return clean_label(text);
        }
        text.replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ")
            .chars()
            .filter(|&c| !c.is_control() || c == '\n')
            .collect()
    }

    pub(super) fn caret(&self) -> usize {
        self.at
    }
    pub(super) fn selected_all(&self) -> bool {
        self.all
    }
    pub(super) fn place(&mut self, at: usize) {
        self.at = self.text.floor_char_boundary(at.min(self.text.len()));
        self.all = false;
    }

    pub(super) fn ready(&self) -> bool {
        self.paste.is_none() && !self.paste_failed
    }

    pub(super) fn value(&self) -> &str {
        &self.text
    }

    pub(super) fn edit(&mut self, k: &Keystroke, cx: &App) {
        let m = k.modifiers;
        let key = k.key.as_str();
        let prev = self.text[..self.at]
            .grapheme_indices(true)
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        let next = self.text[self.at..]
            .grapheme_indices(true)
            .nth(1)
            .map(|(i, _)| i + self.at)
            .unwrap_or(self.text.len());
        let remove_all = |edit: &mut Self| {
            if edit.all {
                edit.text.clear();
                edit.at = 0;
                edit.all = false;
            }
        };
        let insert = |edit: &mut Self, value: &str| {
            let s = Self::sanitized(value, edit.message);
            let len = if edit.all { 0 } else { edit.text.len() };
            if len + s.len() <= edit.limit() {
                remove_all(edit);
                edit.text.insert_str(edit.at, &s);
                edit.at += s.len();
            } else if edit.message {
                edit.paste_failed = true;
            }
        };
        match key {
            "a" if m.control => {
                self.all = true;
                return;
            }
            "c" | "x" if m.control && self.all => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.text.clone()));
                if key == "x" {
                    remove_all(self);
                }
                return;
            }
            "enter" if self.message && m.shift => insert(self, "\n"),
            "backspace" | "delete" if self.all => remove_all(self),
            "backspace" if m.control => {
                self.text.drain(..self.at);
                self.at = 0;
            }
            "backspace" => {
                self.text.drain(prev..self.at);
                self.at = prev;
            }
            "delete" => {
                self.text.drain(self.at..next);
            }
            "left" => self.at = if self.all || m.control { 0 } else { prev },
            "right" => {
                self.at = if self.all || m.control {
                    self.text.len()
                } else {
                    next
                }
            }
            "home" => self.at = 0,
            "end" => self.at = self.text.len(),
            _ if !m.control && !m.platform => {
                if let Some(s) = &k.key_char {
                    insert(self, s);
                } else {
                    return;
                }
            }
            _ => return,
        }
        self.all = false;
    }

    pub(super) fn draw(&self, p: &mut Paint, r: Rect, placeholder: &str) -> ime::Field {
        self.paint_field(p, r, placeholder, true)
    }

    pub(super) fn paint_field(
        &self,
        p: &mut Paint,
        r: Rect,
        placeholder: &str,
        active: bool,
    ) -> ime::Field {
        let t = p.theme;
        let r = self.draw_paste_status(p, r);
        let text = &self.text;
        let before = p.measure(&text[..self.at], TEXT, W::NORMAL);
        let offset = (before - r.w + 3.).max(0.);
        let x = r.x - offset;
        let caret = Rect::new(x + before, r.cy() - 8., 1.5, 16.);
        p.clip(r, |p| {
            if active && self.all && !text.is_empty() {
                let w = p.measure(text, TEXT, W::NORMAL);
                p.round(Rect::new(x, r.cy() - 9., w, 18.), 2., t.ink(0.24));
            }
            if text.is_empty() {
                p.body(r.offset(3., 0.), placeholder, t.dim(false));
            } else {
                p.body(Rect::new(x, r.y, 16000., r.h), text, t.text());
            }
            if active && (!self.all || text.is_empty()) {
                p.round(caret, 0., t.accent);
            }
        });
        ime::Field { caret, area: r }
    }
}

impl View {
    pub(super) fn show_menu(&mut self, menu: Menu, desk: &Workspace) {
        self.save_draft();
        self.save_error = None;
        self.restoring = None;
        self.recorder = None;
        self.catalog = Default::default();
        self.menu = Some(menu);
        self.filter_origin = self.filtering().then(|| self.selected(desk));
        self.dismiss_hover();
        self.menu_scroll = Default::default();
        self.choice = if menu == Menu::Switch {
            desk.layout
                .all()
                .iter()
                .position(|id| *id == self.selected(desk))
                .unwrap_or(0)
        } else {
            0
        };
        self.history = history::Search::default();
        self.motion.remove(Key::Menu);
        self.motion.remove(Key::Choice);
        self.edit = if let Menu::Message(id) = menu {
            self.agents
                .drafts
                .remove(&id)
                .unwrap_or_else(Editor::message)
        } else {
            Editor::default()
        };
        if let Menu::Rename(id) = menu
            && let Some(i) = desk.layout.tab_for(id)
        {
            let tab = &desk.layout.tabs[i];
            let text = if tab.name.is_empty() {
                desk.tab_caption(tab.active).title
            } else {
                tab.name.clone()
            };
            self.edit = Editor {
                at: text.len(),
                text,
                all: true,
                ..Default::default()
            };
        }
    }

    pub(super) fn name_layout_again(&mut self) {
        self.save_error = None;
        self.menu = Some(Menu::SaveLayout);
        self.edit.all = true;
        self.hover = None;
    }

    pub(super) fn save_draft(&mut self) {
        let owner = match self.menu {
            Some(Menu::Message(id)) => Some(id),
            Some(Menu::Agents) => self.agents.writes(),
            _ => None,
        };
        if let Some(id) = owner {
            self.cancel_field_paste();
            if self.edit.text.is_empty() {
                self.agents.drafts.remove(&id);
            } else {
                self.agents
                    .drafts
                    .insert(id, std::mem::take(&mut self.edit));
            }
        }
    }

    pub(super) fn hide_menu(&mut self, desk: &mut Workspace) {
        self.save_draft();
        self.restoring = None;
        self.save_error = None;
        self.recorder = None;
        self.cancel_field_paste();
        if let Some(Menu::Find(id)) = self.menu
            && let Some(t) = desk.terms.get_mut(&id)
        {
            t.clear_selection();
        }
        self.catalog = Default::default();
        self.menu = None;
        self.history = history::Search::default();
        self.hover = None;
    }

    pub(super) fn items(&mut self, desk: &Workspace) -> Rc<Vec<Command>> {
        if let Some(menu @ (Menu::Sessions | Menu::Layouts)) = self.menu {
            return self
                .catalog
                .items(menu == Menu::Sessions, self.edit.value(), desk);
        }
        Rc::new(self.commands(desk))
    }

    fn commands(&self, desk: &Workspace) -> Vec<Command> {
        if self.menu == Some(Menu::Shortcuts) {
            let mut items = crate::commands::shortcut_commands();
            desk.bindings.relabel(&mut items);
            return filter(items, &self.edit.text);
        }
        use Action::*;
        let mut items = commands(
            self.single.is_some(),
            desk.sidebar,
            self.zoomed,
            desk.ephemeral,
            desk.reduced_motion,
        );
        match self.menu {
            Some(Menu::Switch) => items.clear(),
            Some(Menu::Context(_)) => {
                let order = [
                    Copy,
                    Paste,
                    SelectAll,
                    Find,
                    Split(Axis::Columns),
                    Split(Axis::Rows),
                    Float,
                    PopOut,
                    Dock,
                    Close,
                ];
                items.retain(|c| order.contains(&c.action));
                items.sort_by_key(|c| order.iter().position(|a| *a == c.action));
            }
            Some(Menu::Tab(id)) => {
                items.retain(|c| {
                    matches!(
                        c.action,
                        Rename
                            | New
                            | Split(_)
                            | Float
                            | PopOut
                            | Dock
                            | CloseTab
                            | BreakOut
                            | JoinNext
                            | Balance
                            | MoveLeft
                            | MoveRight
                    )
                });
                if self.single.is_none() && desk.detached.contains_key(&id) {
                    items.retain(|c| c.action != PopOut);
                    items.insert(
                        0,
                        Command::new(Dock, "Return to main window", "Ctrl Alt Enter", Icon::Dock),
                    );
                }
            }
            Some(Menu::Commands) => {
                if self.single.is_none()
                    && desk.detached.contains_key(&self.selected(desk))
                    && let Some(command) = items.iter_mut().find(|item| item.action == PopOut)
                {
                    command.title = "Return to main window".to_owned();
                    command.icon = Icon::Dock;
                }
            }
            _ => return vec![],
        }
        desk.bindings.relabel(&mut items);
        let mut items = filter(items, &self.edit.text);
        if (self.menu == Some(Menu::Switch)
            || (self.menu == Some(Menu::Commands) && !self.edit.text.trim().is_empty()))
            && self.single.is_none()
        {
            for id in self.matching_terminals(desk) {
                let key = desk
                    .layout
                    .tabs
                    .iter()
                    .take(9)
                    .position(|tab| tab.active == id)
                    .map(|i| desk.bindings.tab_label(i + 1))
                    .unwrap_or_default();
                // A terminal gets its caption only when its row is in view.
                items.push(Command::new(Focus(id), "", key, Icon::Layout));
            }
        }
        items
    }

    pub(super) fn accept_menu(
        &mut self,
        w: &mut Window,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        if self.menu.is_some_and(|m| m.action_target_gone(desk)) {
            self.hide_menu(desk);
            return;
        }
        if let Some(pending) = &mut self.catalog.pending {
            pending.submit = true;
            self.repeats.mute();
            return;
        }
        match self.menu {
            Some(Menu::Preferences) => self.finish_preferences(true, desk, cx),
            Some(Menu::Shortcuts) => self.record_shortcut(self.choice, desk),
            Some(Menu::Record) => self.save_shortcut(cx),
            Some(Menu::Quit) => {
                desk.end(cx);
            }
            Some(Menu::ConfirmTab(tab_id)) => {
                self.hide_menu(desk);
                if let Some(tab) = desk.layout.tabs.iter().find(|tab| tab.id == tab_id) {
                    for id in tab.tree.ids() {
                        desk.close(id, cx);
                    }
                }
            }
            Some(Menu::Confirm(id)) => {
                self.hide_menu(desk);
                desk.close(id, cx);
            }
            Some(Menu::SaveLayout | Menu::ReplaceLayout(_)) => {
                let confirmed = match self.menu {
                    Some(Menu::ReplaceLayout(stamp)) => Some(stamp),
                    _ => None,
                };
                let write = desk.layout_writer(self.edit.text.trim().to_owned(), confirmed);
                self.write_document(
                    write,
                    move |this, desk, cx, outcome| match outcome {
                        WriteOutcome::Saved => {
                            this.hide_menu(desk);
                            this.flash("Layout saved", cx);
                            true
                        }
                        WriteOutcome::Confirm(stamp) => {
                            this.menu = Some(Menu::ReplaceLayout(stamp));
                            this.hover = None;
                            if confirmed.is_some() {
                                this.save_error = Some(format!(
                                    "“{}” changed on disk. Replace it anyway?",
                                    this.edit.text.trim()
                                ));
                            }
                            false
                        }
                    },
                    cx,
                );
            }
            Some(Menu::Rename(id)) => {
                if let Some(i) = desk.layout.tab_for(id) {
                    desk.layout.tabs[i].name = self.edit.text.trim().to_string();
                    cx.notify();
                }
                self.hide_menu(desk);
            }
            Some(Menu::Find(_)) => self.step_search(false, desk),
            Some(Menu::History) => self.accept_history(desk, cx),
            _ => {
                if let Some(item) = self.items(desk).get(self.choice) {
                    self.invoke(item.action, w, desk, cx);
                }
            }
        }
    }

    fn apply_menu_key(
        &mut self,
        k: &Keystroke,
        w: &mut Window,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let Some(menu) = self.menu else { return };
        if self.filtering() {
            return self.grid_find_key(k, w, desk, cx);
        }
        if menu == Menu::Agents {
            return self.launcher_key(k, w, desk, cx);
        }
        if menu == Menu::Hub {
            return self.hub_key(k, desk, cx);
        }
        if menu == Menu::Review {
            return self.review_key(k, desk);
        }
        if menu == Menu::Stats {
            return self.stats_key(k, desk);
        }
        if let Menu::Message(id) = menu {
            return self.composer_key(id, k, desk, cx);
        }
        if menu == Menu::Record {
            self.recorder_key(k, desk, cx);
            return;
        }
        if matches!(menu, Menu::Commands | Menu::Shortcuts)
            && k.modifiers == gpui::Modifiers::control()
            && k.key == "k"
        {
            self.record_shortcut(self.choice, desk);
            return;
        }
        if menu == Menu::Preferences {
            self.preference_key(k, desk, cx);
            return;
        }
        let key = k.key.as_str();
        if menu == Menu::Layouts
            && k.modifiers == gpui::Modifiers::alt()
            && matches!(key, "left" | "right")
            && Position::for_area(self.size.inset(9.)) != Position::Hidden
        {
            self.browse_diagram(key == "right");
            return;
        }
        if key == "escape" || (key == "g" && k.modifiers.control && !matches!(menu, Menu::Find(_)))
        {
            if matches!(menu, Menu::ReplaceLayout(_)) {
                self.name_layout_again();
            } else {
                self.hide_menu(desk);
            }
            return;
        }
        if menu.action_target_gone(desk)
            || matches!(
                menu,
                Menu::Quit | Menu::Confirm(_) | Menu::ConfirmTab(_) | Menu::ReplaceLayout(_)
            )
        {
            if key == "enter" {
                self.accept_menu(w, desk, cx);
            }
            return;
        }
        if let Menu::Find(id) = menu
            && match desk.bindings.resolve(k) {
                crate::bindings::Binding::Default => {
                    crate::commands::shortcut(k) == Some(Action::CopyMode)
                }
                crate::bindings::Binding::Action(Action::CopyMode) => true,
                _ => false,
            }
            && let Some(t) = desk.terms.get_mut(&id)
        {
            // Enter before hiding Find, while the highlighted match still anchors the cursor.
            if t.copy_status().is_none() {
                t.toggle_copy();
            }
            self.pressed.clear();
            self.hide_menu(desk);
            return;
        }
        if matches!(menu, Menu::Find(_) | Menu::History) {
            return self.search_key(k, desk, cx);
        }
        if key == "enter" {
            self.accept_menu(w, desk, cx);
            return;
        }
        if matches!(menu, Menu::Rename(_) | Menu::SaveLayout) {
            self.save_error = None;
            self.edit.edit(k, cx);
            return;
        }
        if let Some(step) = Step::from_key(k) {
            if let Some(pending) = &mut self.catalog.pending {
                if pending.moves.len() < 512 {
                    pending.moves.push(step);
                }
            } else {
                let count = self.items(desk).len();
                step.apply(&mut self.choice, count);
            }
        } else if !matches!(menu, Menu::Tab(_) | Menu::Context(_)) {
            if let Some(pending) = &mut self.catalog.pending {
                pending.moves.clear();
            }
            self.edit.edit(k, cx);
            self.choice = 0;
        }
    }

    /// The upper edge of every list in the middle of the window.
    pub(super) fn drop(&self, area: Rect) -> f32 {
        if area.h < 300. {
            return area.y;
        }
        (self.size.h * 0.15).clamp(draw::BAR + 4., 136.)
    }

    pub(super) fn draw_menu(&mut self, desk: &Workspace, p: &mut Paint) {
        if self.filtering() {
            return;
        }
        let Some(menu) = self.menu else { return };
        if menu == Menu::Agents {
            return self.draw_launcher(desk, p);
        }
        if matches!(menu, Menu::Message(_)) {
            return;
        }
        if menu == Menu::Preferences {
            return self.draw_preferences(desk, p);
        }
        if menu == Menu::Stats {
            return self.draw_stats(desk, p);
        }
        if menu == Menu::Hub {
            return self.draw_hub(p);
        }
        if menu == Menu::Review {
            return self.draw_review(desk, p);
        }
        if matches!(menu, Menu::History | Menu::Find(_)) {
            return self.draw_search(desk, p);
        }
        let t = p.theme;
        let area = self.size.inset(6.);
        if menu.action_target_gone(desk) {
            let r = area.center(300., 52.).clamp_inside(area);
            self.hit(Target::Dismiss, self.size);
            p.surface(r);
            let line = Rect::new(r.x + INSET, r.y, r.w - INSET - 12., r.h);
            let end = self.button(p, line, "Done", Target::Confirm, Tone::Main);
            let line = Rect::new(line.x, line.y, end - line.x - 8., line.h);
            p.body(line, "Terminal closed", t.text());
            return;
        }
        let anchored = matches!(menu, Menu::Context(_) | Menu::Tab(_));
        let items = self.items(desk);
        self.choice = self.choice.min(items.len().saturating_sub(1));
        let head = if anchored {
            GUTTER
        } else {
            FIELD + 1. + GUTTER
        };
        let beside = if menu == Menu::Layouts {
            Position::for_area(area)
        } else {
            Position::Hidden
        };
        let diagram = if items.is_empty() && self.catalog.pending.is_none() {
            Position::Hidden
        } else {
            beside
        };
        // A list stays below the tabs, unless that leaves too little of it.
        let drop = self.drop(area);
        let top = if anchored { area.y } else { drop };
        let space = area.bottom() - top - head - diagram.extra_height() - GUTTER;
        let max_rows = (space / ROW).floor().clamp(1., 12.) as usize;
        let n = items.len().clamp(1, max_rows);
        let list = |rows: usize| head + rows as f32 * ROW + GUTTER;
        let rect = match menu {
            Menu::Agents
            | Menu::Message(_)
            | Menu::Preferences
            | Menu::Stats
            | Menu::Hub
            | Menu::Review
            | Menu::Find(_)
            | Menu::History => unreachable!(),
            Menu::Quit | Menu::Confirm(_) | Menu::ConfirmTab(_) | Menu::ReplaceLayout(_) => {
                area.center(360., 134.)
            }
            Menu::Rename(_) => area.center(360., 72.),
            Menu::SaveLayout => {
                area.center(360., if self.save_error.is_some() { 106. } else { 72. })
            }
            Menu::Context(_) | Menu::Tab(_) => {
                Rect::new(self.menu_anchor.0, self.menu_anchor.1, 304., list(n))
            }
            Menu::Sessions => Rect::new(6., draw::BAR, 340., list(n)),
            Menu::Switch | Menu::Layouts => Rect::new(
                area.cx() - beside.width() * 0.5,
                drop,
                beside.width(),
                list(diagram.rows(n)) + diagram.extra_height(),
            ),
            Menu::Record => area.center(400., 192.),
            Menu::Commands | Menu::Shortcuts => {
                let mut r = area.center(460., list(n));
                r.y = drop;
                r
            }
        }
        .clamp_inside(area);
        let pose = self.motion.animate(
            Key::Menu,
            Pose::new(rect.offset(0., -6.), 0., 1.),
            Pose::new(rect, 1., 1.),
            155.,
        );
        let r = pose.rect.rounded();
        self.hit(Target::Dismiss, self.size);
        self.hit(Target::Menu, r);
        p.alpha = pose.alpha;
        p.surface(r);
        let pad = Rect::new(r.x + INSET, r.y, r.w - 2. * INSET, r.h);
        let line = |y: f32, h: f32| Rect::new(pad.x, r.y + y, pad.w, h);
        match menu {
            Menu::Record => self.draw_recorder(p, r),
            Menu::Rename(_) | Menu::SaveLayout => {
                let title = if menu == Menu::SaveLayout {
                    if self.saving_slowly() {
                        "Saving layout…"
                    } else {
                        "Save current layout"
                    }
                } else if matches!(menu, Menu::Rename(id) if !desk.terms.contains_key(&id)) {
                    "Terminal closed · Name won’t be saved"
                } else {
                    "Rename tab"
                };
                p.note(line(11., 18.), title, t.dim(false));
                let field = line(32., 30.);
                let enter = Rect::new(field.right() - 20., field.y + 3., 24., 24.);
                self.ime.field = Some(self.edit.draw(
                    p,
                    Rect {
                        w: field.w - 28.,
                        ..field
                    },
                    if menu == Menu::SaveLayout {
                        "Layout name"
                    } else {
                        "Use automatic name"
                    },
                ));
                self.icon_button(p, enter, Icon::Return, Target::Confirm);
                if let Some(error) = &self.save_error {
                    draw_warning(p, line(66., 32.), error);
                }
            }
            Menu::Quit | Menu::Confirm(_) | Menu::ConfirmTab(_) | Menu::ReplaceLayout(_) => {
                let (heading, detail, button) = match menu {
                    Menu::ReplaceLayout(_) => (
                        "Replace saved layout?",
                        "These tabs and splits will replace".into(),
                        if self.saving_slowly() {
                            "Saving…"
                        } else {
                            "Replace"
                        },
                    ),
                    Menu::ConfirmTab(id) => {
                        let count = desk
                            .layout
                            .tabs
                            .iter()
                            .find(|tab| tab.id == id)
                            .map_or(0, |tab| tab.tree.ids().len());
                        let detail = if count > 1 {
                            format!("All {count} terminals in this tab will stop.")
                        } else {
                            "Running jobs in this tab will stop.".into()
                        };
                        ("Close tab?", detail, "Close tab")
                    }
                    Menu::Confirm(_) => (
                        "End this terminal?",
                        "Running jobs will stop.".into(),
                        "End terminal",
                    ),
                    _ => (
                        "End this session?",
                        if desk.terms.len() == 1 {
                            "The running terminal will stop.".into()
                        } else {
                            format!("All {} terminals will stop.", desk.terms.len())
                        },
                        "End session",
                    ),
                };
                p.title(line(12., 20.), heading, t.text());
                let ink = t.secondary(0.8);
                if let Some(error) = &self.save_error {
                    draw_warning(p, line(38., 36.), error);
                } else {
                    // Keep consequences and identifiers on separate lines.
                    // A long layout name should never shorten a warning.
                    p.body(line(37., 20.), &detail, ink);
                    let second = line(57., 20.);
                    if matches!(menu, Menu::ReplaceLayout(_)) {
                        let name = format!("“{}”.", self.edit.text.trim());
                        p.identifier(second, &name, TEXT, W::NORMAL, t.text());
                    } else {
                        p.body(second, "You may lose unsaved work.", ink);
                    }
                }
                let back = if matches!(menu, Menu::ReplaceLayout(_)) {
                    "Back"
                } else {
                    "Cancel"
                };
                let mut buttons = line(r.h - 12. - BUTTON, BUTTON);
                buttons.w = self.button(p, buttons, button, Target::Confirm, Tone::Danger) - pad.x;
                self.button(p, buttons, back, Target::Cancel, Tone::Plain);
            }
            _ => {
                if self.restoring.as_ref().is_some_and(|pending| pending.slow) {
                    self.draw_opening(p, line(0., FIELD));
                } else if !anchored {
                    let field = line(0., FIELD);
                    p.icon(
                        Icon::Search,
                        Rect::new(field.x, field.y, 15., field.h),
                        15.,
                        t.dim(false),
                    );
                    self.ime.field = Some(self.edit.draw(
                        p,
                        Rect::new(field.x + 25., field.y, field.w - 25., field.h),
                        match menu {
                            Menu::Shortcuts => "Search keyboard shortcuts…",
                            Menu::Switch => "Go to terminal…",
                            Menu::Sessions => "Find or create a session…",
                            Menu::Layouts => "Open a saved layout…",
                            _ => "Search commands…",
                        },
                    ));
                }
                if !anchored {
                    p.rule(r.x + 1., r.y + FIELD, r.w - 2.);
                }
                let r = self.draw_diagram(p, diagram, r, head);
                let rows = Rect::new(r.x, r.y + head, r.w, (r.h - head - GUTTER).max(0.));
                p.clip(rows, |p| {
                    let start = self.menu_scroll.reveal(self.choice, items.len(), n);
                    let slot = |i: usize| {
                        Rect::new(
                            r.x + GUTTER,
                            r.y + head + (i - start) as f32 * ROW,
                            r.w - 2. * GUTTER,
                            ROW,
                        )
                    };
                    let choice = slot(self.choice.max(start));
                    let hi = self.motion.rect(Key::Choice, choice, choice, 90.);
                    if items.is_empty() {
                        let empty = match menu {
                            _ if self.catalog.pending.is_some() => "Loading…",
                            Menu::Layouts if self.catalog.names.is_empty() => {
                                "No saved layouts yet"
                            }
                            Menu::Sessions if self.edit.text.is_empty() => {
                                "Type a name to start a session"
                            }
                            _ => "No results",
                        };
                        let text = Rect::new(pad.x, choice.y, pad.w, choice.h);
                        p.body(text, empty, t.dim(false));
                    } else {
                        p.selected(hi);
                    }
                    let number_w = p.number_width(parts::address_digits(desk));
                    for (i, item) in items.iter().enumerate().skip(start).take(n) {
                        let b = slot(i);
                        let selected = i == self.choice;
                        let fg = if matches!(
                            item.action,
                            Action::Quit | Action::Close | Action::CloseTab
                        ) {
                            // The highlight takes contrast away from the red.
                            crate::theme::mix(t.ansi[1], t.text(), if selected { 0.2 } else { 0. })
                        } else {
                            t.text()
                        };
                        let dim = t.dim(selected);
                        let editable =
                            menu == Menu::Commands && shortcuts::target(item.action).is_some();
                        let edit = Target::EditShortcut(i);
                        let unassigned =
                            item.shortcut.is_empty() && (menu == Menu::Shortcuts || editable);
                        let key: &str = if !unassigned {
                            &item.shortcut
                        } else if menu == Menu::Shortcuts {
                            "Set…"
                        } else if selected || self.hover == Some(edit) {
                            "Set shortcut   Ctrl K"
                        } else {
                            ""
                        };
                        let mut line = Rect::new(pad.x, b.y, pad.w, b.h);
                        let key_w = p.measure(key, NOTE, W::NORMAL).ceil().max(24.);
                        let pad_w = (key_w + 2. * (INSET - GUTTER)).min(b.w * 0.55);
                        let key_pad = Rect::new(b.right() - pad_w, b.y, pad_w, b.h);
                        let hot = editable && self.hover == Some(edit);
                        line.w = p.note_end(line, key, if hot { t.text() } else { dim });
                        if let Action::Focus(id) = item.action {
                            let caption = desk.caption(id);
                            let slot = Rect::new(line.x - 3., b.y, number_w, b.h);
                            p.number(slot, &parts::address(&caption.number), dim);
                            if desk.settings.activity {
                                p.activity(slot, desk.terms[&id].activity.mark());
                            }
                            line.x += number_w + 6.;
                            line.w -= number_w + 6.;
                            let used = if id == self.selected(desk) {
                                p.title(line, &caption.title, fg)
                            } else {
                                p.body(line, &caption.title, fg)
                            };
                            let detail = if caption.group.is_empty() {
                                caption.detail
                            } else {
                                caption.group
                            };
                            line.x += used + 10.;
                            line.w -= used + 10.;
                            p.note(line, &detail, dim);
                        } else {
                            // Right-click menus have a small, stable set of actions.
                            if anchored {
                                let slot = Rect::new(line.x - 2., b.y, 16., b.h);
                                p.icon(item.icon, slot, 15., dim);
                                line.x += 24.;
                                line.w -= 24.;
                            }
                            p.body(line, &item.title, fg);
                        }
                        self.hit(Target::MenuItem(i), b.intersect(rows));
                        if editable {
                            self.hit(edit, key_pad.intersect(rows));
                        }
                    }
                    self.menu_scroll.draw_thumb(p, rows, ROW);
                });
            }
        }
        p.alpha = 1.;
    }
}

#[cfg(test)]
mod tests {
    use super::ListScroll;

    #[test]
    fn changing_the_highlight_does_not_move_rows_under_the_pointer() {
        let mut view = ListScroll::default();
        assert_eq!(view.reveal(18, 100, 10), 9);
        assert_eq!(view.reveal(14, 100, 10), 9);
        assert_eq!(view.reveal(9, 100, 10), 9);
        assert_eq!(view.reveal(8, 100, 10), 8);
        assert_eq!(view.reveal(2, 4, 4), 0);
        assert_eq!(view.reveal(0, 0, 1), 0);
    }

    #[test]
    fn trackpad_motion_scrolls_in_whole_rows() {
        let mut view = ListScroll::default();
        let mut choice = 0;
        view.reveal(choice, 20, 10);
        for delta in [0., 6., 10., 10.] {
            view.scroll(&mut choice, delta);
            assert_eq!(choice, 0);
        }
        view.scroll(&mut choice, 4.);
        assert_eq!((view.start, choice), (1, 1));
        view.scroll(&mut choice, 28. * 50.);
        assert_eq!((view.start, choice), (10, 19));
        view.scroll(&mut choice, -28. * 50.);
        assert_eq!((view.start, choice), (0, 0));
    }
}
