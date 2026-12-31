use super::*;
use crate::{
    bindings::Binding,
    commands::shortcut,
    copy_mode::{Outcome, Press},
    input::{ModifierKeys, key_event, mouse_bytes},
    keys::{modifiers, stroke},
    layout::{Edge, neighbor},
    paste::Selection,
    prompts::Output,
};
use alacritty_terminal::{
    grid::Scroll, index::Direction, selection::SelectionType, term::TermMode,
};
use gpui::{
    ClipboardItem, KeyDownEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PinchEvent,
    ScrollEvent,
};

/// GPUI can name the same key differently after a modifier or layout change.
/// Input method and synthetic events may have no physical key.
#[derive(Hash, PartialEq, Eq)]
enum KeyId {
    Physical(u32),
    Logical(String),
}

impl KeyId {
    fn of(k: &Keystroke, physical: Option<PhysicalKey>) -> Self {
        match physical {
            Some(p) => Self::Physical(p.code),
            None => Self::Logical(k.key.clone()),
        }
    }
}

#[derive(Default)]
pub(super) struct Pressed {
    keys: std::collections::HashMap<KeyId, (Id, Keystroke, Option<PhysicalKey>)>,
    modifiers: ModifierKeys,
}

impl Pressed {
    pub(super) fn clear(&mut self) {
        self.keys.clear();
        self.modifiers.clear();
    }
}

/// Keep fractional trackpad movement in the context that received it.
fn scroll_lines(remainder: &mut f32, delta: f32, height: f32) -> i32 {
    *remainder += delta;
    let lines = (*remainder / height).trunc().clamp(-100., 100.) as i32;
    *remainder %= height;
    lines
}

impl View {
    pub(super) fn change_tab(&mut self, id: Id, desk: &mut Workspace) {
        if !desk.terms.contains_key(&id) {
            return;
        }
        if self.mode != Mode::Tabs || desk.layout.tab_for(id) != Some(desk.layout.index) {
            self.zoomed = false;
        }
        self.pause_filter(id);
        self.mode = Mode::Tabs;
        self.dismiss_hover();
        self.reveal_tab = true;
        desk.focus(id);
    }

    pub(super) fn lift(&mut self, id: Id, desk: &mut Workspace, cx: &mut Context<Workspace>) {
        Self::bring_here(id, desk, cx);
        self.pause_filter(id);
        let tile = if matches!(self.mode, Mode::Grid(_)) {
            self.positions
                .iter()
                .find(|&&(key, _)| key == id)
                .map(|&(_, r)| r)
        } else {
            None
        };
        self.mode = Mode::Lift(id, crate::layout::lift_bounds(self.size, tile));
        self.dismiss_hover();
    }

    pub(super) fn invoke(
        &mut self,
        action: Action,
        w: &mut Window,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        use Action::*;
        let id = self.selected(desk);
        if !desk.terms.contains_key(&id) {
            return;
        }
        if self.single.is_some()
            && matches!(
                action,
                New | Agents
                    | Stats
                    | Inbox
                    | Machines
                    | Review
                    | StartAgent(_)
                    | NewTeam
                    | CloseTab
                    | Manager
                    | Overview
                    | Split(_)
                    | BreakOut
                    | JoinNext
                    | Balance
                    | Resize(_)
                    | Zoom
                    | Float
                    | Sessions
                    | Session(_)
                    | CreateSession
                    | SaveLayout
                    | Layouts
                    | ApplyLayout(_)
                    | Preferences
                    | Sidebar
                    | Switch
                    | NextAlert
                    | History
                    | Next
                    | Previous
                    | MoveLeft
                    | MoveRight
                    | Detach
                    | TabAt(_)
                    | Focus(_)
            )
        {
            return;
        }
        self.save_draft();
        self.cancel_field_paste();
        self.dismiss_hover();
        self.drag = None;
        if matches!(action, Focus(_) | Float | Zoom | PopOut) {
            self.pause_filter(id);
        }
        let catalog = std::mem::take(&mut self.catalog);
        self.menu = None;
        if self.single.is_none()
            && matches!(
                action,
                Find | CopyMode
                    | Paste
                    | SelectAll
                    | PreviousPrompt
                    | NextPrompt
                    | SelectOutput
                    | ResetInput
            )
        {
            Self::bring_here(id, desk, cx);
        }
        match action {
            Agents | NewTeam => self.open_launcher(action == NewTeam, desk),
            Inbox | Machines => self.open_hub(action == Machines, desk),
            Review => self.open_review(id, desk),
            Stats => self.show_menu(Menu::Stats, desk),
            StartAgent(provider) => {
                self.start_agent(crate::agents::Start::Interactive(provider), w, desk)
            }
            Manager => {
                if let Some(t) = desk.team(id).or_else(|| desk.teams.last()) {
                    self.open_member(t.manager(), desk, cx);
                } else {
                    self.open_launcher(true, desk);
                }
            }
            New | Split(_) => {
                let split = if let Split(axis) = action {
                    Some(axis)
                } else {
                    None
                };
                let grid = matches!(self.mode, Mode::Grid(_)) && action == New;
                self.change_tab(id, desk);
                self.zoomed = false;
                match desk.add(split, draw::viewport(desk, w)) {
                    Ok(new) if grid => self.mode = Mode::Grid(new),
                    Ok(_) => {}
                    Err(e) => {
                        self.hold = Some(Hold::Unavailable);
                        desk.alert = Some(format!("{e:#}"));
                    }
                }
                self.reveal_tab = true;
            }
            Overview => match self.mode {
                Mode::Tabs => {
                    self.paused_filter = None;
                    self.mode = Mode::Grid(id);
                }
                _ => self.change_tab(desk.layout.focused(), desk),
            },
            Float => match self.mode {
                Mode::Lift(..) => self.return_to_grid(id, desk),
                _ => self.lift(id, desk, cx),
            },
            BreakOut | JoinNext | Balance | Resize(_) => {
                self.change_tab(id, desk);
                self.zoomed = false;
                match action {
                    BreakOut => {
                        if !desk.layout.break_out(id) {
                            self.flash("Already in its own tab", cx);
                        }
                    }
                    JoinNext => {
                        let total = desk.layout.tabs.len();
                        if total > 1 {
                            let target = desk.layout.tabs[(desk.layout.index + 1) % total].active;
                            desk.layout.move_pane(id, target, Edge::Right);
                            desk.focus(id);
                        } else {
                            self.flash("Open another tab to join", cx);
                        }
                    }
                    Balance => desk.layout.equalize(),
                    Resize(edge) => self.move_divider(desk, id, edge),
                    _ => unreachable!(),
                }
                self.reveal_tab = true;
            }
            Zoom => {
                if self.mode != Mode::Tabs {
                    self.change_tab(id, desk);
                } else if desk.layout.current().tree.ids().len() > 1 {
                    self.zoomed = !self.zoomed;
                } else {
                    self.lift(id, desk, cx);
                }
            }
            NextAlert => {
                // Follow the visible order, including the other panes in a split.
                let mut order = desk.layout.all();
                if let Some(i) = order.iter().position(|&pane| pane == id) {
                    order.rotate_left(i + 1);
                }
                if let Some(target) = order
                    .into_iter()
                    .find(|pane| desk.terms[pane].activity.mark().is_alert())
                {
                    return self.invoke(Focus(target), w, desk, cx);
                }
                self.flash("No new alerts", cx);
            }
            Focus(target) => {
                Self::bring_here(target, desk, cx);
                self.change_tab(target, desk);
            }
            PopOut | Dock => {
                if self.single.is_none() && self.mode != Mode::Tabs {
                    self.return_to_grid(id, desk);
                }
                if self.single.is_some() {
                    self.request_dock(id, w, desk, cx);
                } else if desk.detached.contains_key(&id) {
                    Self::bring_here(id, desk, cx);
                } else if action == PopOut {
                    windows::open_later(desk, cx, Some(id));
                }
            }
            Sidebar => {
                if self.size.w < SIDEBAR_AT && !desk.sidebar {
                    self.flash("Widen the window to use vertical tabs", cx);
                } else {
                    desk.sidebar = !desk.sidebar;
                    self.tab_offset = 0.;
                    self.reveal_tab = true;
                    self.motion.remove(Key::Scroll);
                    self.motion.remove(Key::Highlight);
                }
            }
            Next | Previous | MoveLeft | MoveRight => {
                let n = desk.layout.tabs.len();
                let index = desk.layout.index;
                let next = if matches!(action, Next | MoveRight) {
                    (index + 1) % n
                } else {
                    (index + n - 1) % n
                };
                if matches!(action, MoveLeft | MoveRight) {
                    desk.layout.move_tab(index, next);
                }
                self.change_tab(desk.layout.tabs[next].active, desk);
            }
            Commands => self.show_menu(Menu::Commands, desk),
            Shortcuts => self.show_menu(Menu::Shortcuts, desk),
            TabAt(n) => {
                if let Some(tab) = desk.layout.tabs.get(n.saturating_sub(1)) {
                    self.invoke(Focus(tab.active), w, desk, cx);
                }
            }
            Preferences => self.start_preferences(desk, w, cx),
            SaveLayout => self.show_menu(Menu::SaveLayout, desk),
            Sessions => self.show_catalog(Menu::Sessions, desk, cx),
            Layouts => self.show_catalog(Menu::Layouts, desk, cx),
            Session(index) => {
                if let Some(name) = catalog.names.get(index)
                    && desk.show_session(name.clone(), false, cx)
                {
                    self.hold = Some(Hold::Switching);
                }
            }
            CreateSession => {
                if desk.show_session(self.edit.value().trim().to_owned(), true, cx) {
                    self.hold = Some(Hold::Switching);
                }
            }
            ApplyLayout(index) => {
                if let Some(name) = catalog.names.get(index).cloned() {
                    // Keep the selected row and its preview in place during startup.
                    self.catalog = catalog;
                    self.open_layout(name, desk.files(), cx);
                }
            }
            Switch => self.show_menu(Menu::Switch, desk),
            Rename => self.show_menu(Menu::Rename(id), desk),
            History => self.show_menu(Menu::History, desk),
            Find => {
                if matches!(self.mode, Mode::Grid(_)) {
                    self.lift(id, desk, cx);
                }
                self.show_menu(Menu::Find(id), desk);
            }
            ResetInput => {
                if matches!(self.mode, Mode::Grid(_)) {
                    self.lift(id, desk, cx);
                }
                self.pressed.clear();
                self.reports.retain(|report| report.id != id);
                desk.terms.get_mut(&id).unwrap().reset_input();
                self.flash("Terminal input reset", cx);
            }
            CopyMode => {
                if matches!(self.mode, Mode::Grid(_)) {
                    self.lift(id, desk, cx);
                }
                self.pressed.clear();
                self.release_reports(desk);
                desk.terms.get_mut(&id).unwrap().toggle_copy();
            }
            Copy => {
                if let Some(text) = desk.terms[&id].selection() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.flash("Copied", cx);
                }
            }
            Paste if desk.terms[&id].copy_status().is_some() => {
                self.flash("Leave copy mode to paste", cx);
            }
            Paste if desk.managed_member(id).is_some() => {
                if matches!(self.mode, Mode::Grid(_)) {
                    self.lift(id, desk, cx);
                }
                self.show_menu(Menu::Message(id), desk);
                self.menu_key(
                    &Keystroke {
                        modifiers: gpui::Modifiers::control(),
                        key: "v".into(),
                        key_char: None,
                    },
                    w,
                    desk,
                    cx,
                );
            }
            Paste => {
                if desk.paste(id, Selection::Clipboard, cx) && matches!(self.mode, Mode::Grid(_)) {
                    self.lift(id, desk, cx);
                }
            }
            SelectAll => desk.terms.get_mut(&id).unwrap().select_all(),
            PreviousPrompt | NextPrompt | SelectOutput => {
                if matches!(self.mode, Mode::Grid(_)) {
                    self.lift(id, desk, cx);
                }
                let t = desk.terms.get_mut(&id).unwrap();
                let problem = match action {
                    PreviousPrompt if !t.jump_to_prompt(Direction::Left) => "No earlier prompt",
                    NextPrompt if !t.jump_to_prompt(Direction::Right) => "No later prompt",
                    SelectOutput => match t.select_output() {
                        Output::Selected => "",
                        Output::Empty => "The last command has no output",
                        Output::Missing => "The shell did not mark any output",
                    },
                    _ => "",
                };
                if !problem.is_empty() {
                    self.flash(problem, cx);
                }
            }
            Bigger | Smaller | ResetFont => {
                desk.font_size = match action {
                    Bigger => desk.font_size + 1.,
                    Smaller => desk.font_size - 1.,
                    _ => desk.settings.font_size as f32,
                }
                .clamp(9., 36.);
                self.flash(format!("{} px", desk.font_size), cx);
            }
            Motion => {
                desk.reduced_motion = !desk.reduced_motion;
            }
            CloseTab => {
                if let Some(index) = desk.layout.tab_for(id) {
                    self.request_close_tab(desk.layout.tabs[index].id, desk, cx);
                }
            }
            Close => {
                if desk.busy(id) {
                    self.show_menu(Menu::Confirm(id), desk);
                } else {
                    desk.close(id, cx);
                }
            }
            Detach if !desk.ephemeral => w.remove_window(),
            Detach | Quit => self.show_menu(Menu::Quit, desk),
            Fullscreen => w.toggle_fullscreen(),
        }
        cx.notify();
    }

    fn request_close_tab(&mut self, tab_id: Id, desk: &mut Workspace, cx: &mut Context<Workspace>) {
        let Some(tab) = desk.layout.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        let (panes, active) = (tab.tree.ids().len(), tab.active);
        if panes > 1 || desk.busy(active) {
            self.show_menu(Menu::ConfirmTab(tab_id), desk);
        } else {
            desk.close(active, cx);
        }
    }

    pub(super) fn key_down(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Don't drop a key arriving between the first buffer and placement.
        if self.starting.is_some() {
            self.start(w, cx);
        }
        self.link_press = None;
        self.last_press = None;
        let was_previewing = self.strip;
        if was_previewing || self.hover_ready {
            cx.notify();
        }
        self.dismiss_hover();
        let press = self.repeats.down(&event.keystroke.key, event.is_held);
        if press == Press::New {
            self.key_recipient = None;
        }
        if press == Press::Muted || self.saving.is_some() {
            self.repeats.mute();
            cx.stop_propagation();
            return;
        }
        self.last_lifted_click = None;
        let unmarked = self.ime.key_down(&event.keystroke);
        let mut repaint = true;
        let workspace = self.workspace.clone();
        workspace.update(cx, |desk, cx| {
            if desk.terms.is_empty() {
                return;
            }
            self.finish_dock(desk, cx);
            let k = &event.keystroke;
            let m = k.modifiers;
            let key = k.key.as_str();
            let id = self.selected(desk);
            if !desk.terms.contains_key(&id) {
                return;
            }
            // Typing into a terminal must never confirm a dialog or act on a
            // different shell when focus moves before the key is released.
            if press == Press::Repeat
                && let Some(original) = self.key_recipient
                && (original != id || self.menu.is_some() || matches!(self.mode, Mode::Grid(_)))
            {
                self.repeats.mute();
                return;
            }
            // Return, shortcuts and dialog confirmations all belong to the
            // old surface, even if its successor already has a dialog open.
            if self.holding(desk) {
                if key == "escape" && press == Press::New {
                    self.resume_input(desk, cx);
                }
                self.repeats.mute();
                return;
            }
            if let Some(Menu::Message(owner)) = self.menu {
                // Drafts follow their own pane. An ordinary workspace shortcut
                // can still switch tabs, pop out, search, or stop a session.
                if owner != id || desk.managed_member(id).is_none() {
                    self.hide_menu(desk);
                    self.repeats.mute();
                    return;
                }
                let shortcut = match desk.bindings.resolve(k) {
                    Binding::Default => shortcut(k),
                    Binding::Action(a) => Some(a),
                    Binding::Tab(n) => Some(Action::TabAt(n)),
                    Binding::Pass => None,
                };
                if shortcut.is_some_and(|action| action != Action::Paste)
                    || matches!(key, "pageup" | "pagedown")
                {
                    self.hide_menu(desk);
                } else if shortcut == Some(Action::Paste) {
                    self.menu_key(
                        &Keystroke {
                            modifiers: gpui::Modifiers::control(),
                            key: "v".into(),
                            key_char: None,
                        },
                        w,
                        desk,
                        cx,
                    );
                    return;
                }
            }
            if let Some(before) = self.menu {
                self.menu_key(k, w, desk, cx);
                // A held Return that selected a command cannot confirm a
                // subsequent dialog or send blank commands into the shell.
                if self.menu != Some(before) {
                    self.repeats.mute();
                }
                return;
            }
            if key == "escape" && matches!(self.drag, Some(Drag::Arrange { .. } | Drag::Tab(..))) {
                if let Some(Drag::Tab(d)) = self.drag
                    && let Some(from) = desk.layout.tabs.iter().position(|t| t.id == d.id)
                {
                    desk.layout.move_tab(from, d.original);
                    self.reveal_tab = true;
                }
                self.drag = None;
                return;
            }
            if !matches!(self.mode, Mode::Grid(_))
                && (self.single.is_some() || !desk.detached.contains_key(&id))
                && let Some(t) = desk.terms.get_mut(&id)
            {
                if key == "escape" && t.paste_error.take().is_some() {
                    self.repeats.mute();
                    cx.notify();
                    return;
                }
                if key == "c"
                    && m.control
                    && !(m.shift || m.alt || m.platform)
                    && let Some(paste) = t.slow_paste()
                {
                    // While the cancel hint is visible this always cancels,
                    // even when Ctrl+C is bound to a custom action.
                    t.fail_paste(paste);
                    self.repeats.mute();
                    self.flash("Paste cancelled", cx);
                    return;
                }
            }
            let binding = desk.bindings.resolve(k);
            let action = match binding {
                Binding::Default => shortcut(k),
                Binding::Action(a) => Some(a),
                Binding::Pass => None,
                Binding::Tab(n) => Some(Action::TabAt(n)),
            };
            if action.is_none()
                && !matches!(self.mode, Mode::Grid(_))
                && (self.single.is_some() || !desk.detached.contains_key(&id))
            {
                match desk
                    .terms
                    .get_mut(&id)
                    .unwrap()
                    .copy_key(&stroke(k), press == Press::Repeat)
                {
                    Some(Outcome::Exit(text)) => {
                        self.repeats.mute();
                        if let Some(text) = text {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            self.flash("Copied", cx);
                        }
                        return;
                    }
                    Some(Outcome::Handled) => return,
                    Some(Outcome::Unhandled) | None => {}
                }
            }
            if binding == Binding::Default && key == "escape" {
                if desk.dismiss_message() {
                    cx.notify();
                    return;
                }
                if was_previewing {
                    return;
                }
                match self.mode {
                    Mode::Grid(_) => {
                        self.change_tab(desk.layout.focused(), desk);
                        return;
                    }
                    Mode::Lift(i, _) if !desk.terms[&i].mode().contains(TermMode::ALT_SCREEN) => {
                        self.return_to_grid(i, desk);
                        return;
                    }
                    _ => {}
                }
            }
            if let Some(action) = action {
                if event.is_held && !action.repeatable() {
                    return;
                }
                self.invoke(action, w, desk, cx);
                return;
            }
            if binding == Binding::Default
                && self.single.is_none()
                && m.alt
                && !m.control
                && !m.shift
                && !m.platform
                && let Ok(n @ 1..=9) = key.parse::<usize>()
                && let Some(tab) = desk.layout.tabs.get(n - 1)
            {
                self.invoke(Action::Focus(tab.active), w, desk, cx);
                return;
            }
            if matches!(self.mode, Mode::Grid(_)) {
                match key {
                    "enter" => {
                        self.repeats.mute();
                        self.invoke(Action::Focus(id), w, desk, cx);
                    }
                    "space" => {
                        self.repeats.mute();
                        self.lift(id, desk, cx);
                    }
                    "tab" => {
                        let ids = desk.layout.all();
                        let i = ids.iter().position(|i| *i == id).unwrap_or(0);
                        let step = if m.shift { ids.len() - 1 } else { 1 };
                        self.mode = Mode::Grid(ids[(i + step) % ids.len()]);
                    }
                    _ if direction(key).is_some() => {
                        let (dx, dy) = direction(key).unwrap();
                        if let Some(i) = neighbor(&self.positions, id, dx, dy) {
                            self.mode = Mode::Grid(i);
                        }
                    }
                    _ if !m.control && !m.alt && !m.platform && k.key_char.is_some() => {
                        self.show_menu(Menu::Switch, desk);
                        self.menu_key(k, w, desk, cx);
                    }
                    _ => {}
                }
                return;
            }
            if binding == Binding::Default
                && self.single.is_none()
                && m.alt
                && m.control
                && let Some((dx, dy)) = direction(key)
            {
                if let Some(i) = neighbor(&self.positions, id, dx, dy) {
                    if m.shift {
                        desk.layout.swap_panes(id, i);
                        self.change_tab(id, desk);
                    } else {
                        self.change_tab(i, desk);
                    }
                }
                return;
            }
            if self.single.is_none() && desk.detached.contains_key(&id) {
                // Merely cycling tabs must not grab other native windows, or
                // type into a background process. An explicit jump or click
                // brings a pane back. Keep the mirror visibly read-only.
                self.repeats.mute();
                self.flash("Click the pane to bring it here", cx);
                return;
            }
            if desk.managed_member(id).is_some() && desk.terms[&id].copy_status().is_none() {
                let scroll = match key {
                    "pageup" => Some(Scroll::PageUp),
                    "pagedown" => Some(Scroll::PageDown),
                    "home" if m.shift => Some(Scroll::Top),
                    "end" if m.shift => Some(Scroll::Bottom),
                    _ => None,
                };
                if let Some(scroll) = scroll {
                    desk.terms.get_mut(&id).unwrap().scroll(scroll);
                } else if key == "c" && m == gpui::Modifiers::control() {
                    desk.stop_team(id, cx);
                } else if key != "escape" {
                    self.show_menu(Menu::Message(id), desk);
                    self.menu_key(k, w, desk, cx);
                    if self.menu.is_none() {
                        self.repeats.mute();
                    }
                }
                return;
            }
            let t = desk.terms.get_mut(&id).unwrap();
            if t.copy_status().is_some() {
                return;
            }
            let mode = t.mode();
            // Full-screen applications own the paging keys. The alternate screen
            // has no scrollback, but Shift+Insert still pastes the primary selection.
            if binding == Binding::Default
                && m == gpui::Modifiers::shift()
                && (key == "insert" || !mode.contains(TermMode::ALT_SCREEN))
            {
                match key {
                    "pageup" => return t.scroll(Scroll::PageUp),
                    "pagedown" => return t.scroll(Scroll::PageDown),
                    "home" => return t.scroll(Scroll::Top),
                    "end" => return t.scroll(Scroll::Bottom),
                    "insert" => {
                        if event.is_held {
                            return;
                        }
                        if desk.paste(id, Selection::Primary, cx) {
                            return;
                        }
                    }
                    _ => {}
                }
            }
            let t = desk.terms.get_mut(&id).unwrap();
            if t.paste_error.is_some() {
                self.repeats.mute();
                return;
            }
            // Conversely a key first pressed in the UI stays there.
            if press == Press::Repeat && self.key_recipient.is_none() {
                self.repeats.mute();
                return;
            }
            self.key_recipient = Some(id);
            let physical = crate::keys::current();
            let bytes = key_event(&stroke(k), physical, mode, event.is_held, false);
            if !bytes.is_empty() && mode.contains(TermMode::REPORT_EVENT_TYPES) {
                self.pressed
                    .keys
                    .insert(KeyId::of(k, physical), (id, k.clone(), physical));
            }
            // Painting the old screen can hold up the echo for a refresh.
            // A key sent to the PTY only needs a frame of its own when it
            // also changed something visible, such as a selection.
            repaint = t.input(bytes) || unmarked;
        });
        cx.stop_propagation();
        if repaint {
            cx.notify();
        }
    }

    pub(super) fn key_up(
        &mut self,
        event: &gpui::KeyUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &event.keystroke;
        self.repeats.up(&k.key);
        if self.pressed.keys.is_empty() {
            return;
        }
        let current = crate::keys::current();
        let Some((id, mut key, physical)) = self.pressed.keys.remove(&KeyId::of(k, current)) else {
            return;
        };
        // Use the symbol at the time of the press with the modifiers still held now.
        key.modifiers = k.modifiers;
        let physical = physical.map(|p| PhysicalKey {
            shift: current.map_or(k.modifiers.shift, |c| c.shift),
            caps_lock: current.is_some_and(|c| c.caps_lock),
            num_lock: current.is_some_and(|c| c.num_lock),
            ..p
        });
        if self.pty_focus == Some(id)
            && !self.input_paused(self.workspace.read(cx))
            && let Some(t) = self.workspace.read(cx).terms.get(&id)
        {
            t.write(key_event(&stroke(&key), physical, t.mode(), false, true));
        }
    }

    pub(super) fn modifiers_changed(
        &mut self,
        event: &gpui::ModifiersChangedEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(key) = crate::keys::current().filter(|k| k.modifier.is_some()) {
            if let Some(id) = self.pty_focus
                && !self.input_paused(self.workspace.read(cx))
                && let Some(t) = self.workspace.read(cx).terms.get(&id)
            {
                t.write(
                    self.pressed
                        .modifiers
                        .event(key, modifiers(event.modifiers), t.mode()),
                );
            }
            return;
        }
        let old = std::mem::replace(&mut self.modifiers, event.modifiers);
        if links::reveals_links(old) != links::reveals_links(event.modifiers) {
            self.link_press = None;
            cx.notify();
        }
    }

    pub(super) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.link_press = None;
        self.dismiss_hover();
        let previous = self.last_press.take().map(|(hit, _)| hit);
        if self.can_receive_dock() && self.workspace.read(cx).docking.is_some() {
            self.workspace
                .clone()
                .update(cx, |desk, cx| self.finish_dock(desk, cx));
            // The old hit map belongs to the tab we just left.
            cx.notify();
            return;
        }
        let desk = self.workspace.read(cx);
        if self.saving.is_some() || !desk.terms.contains_key(&self.selected(desk)) {
            return;
        }
        // An extra button during a left drag must not paste, open a menu or
        // steal the gesture. Terminal mouse reports are tracked separately.
        if self.drag.is_some() && event.button != MouseButton::Left {
            return;
        }
        // The first left click explicitly resumes typing. Middle-click
        // paste and application mouse reports must not go to a new shell.
        if self.input_paused(desk) {
            if event.button == MouseButton::Left {
                self.workspace
                    .clone()
                    .update(cx, |desk, cx| self.resume_input(desk, cx));
                cx.notify();
            }
            return;
        }
        let (x, y) = (event.position.x.into(), event.position.y.into());
        let lifted = self.last_lifted_click.take();
        if event.click_count == 2
            && event.button == MouseButton::Left
            && self.menu.is_none()
            && let Some(id) = lifted
            && matches!(self.mode,Mode::Lift(i,_) if i==id)
        {
            // The first click already raised the tile. The second can land on
            // its body, title or backdrop depending on animation progress.
            self.workspace
                .clone()
                .update(cx, |desk, _| self.change_tab(id, desk));
            cx.notify();
            return;
        }
        let Some(target) = self.at(x, y) else { return };
        self.last_press = Some((target, (x, y)));
        if self.restoring.is_some() && !matches!(target, Target::Dismiss | Target::Cancel) {
            return;
        }
        if !matches!(target, Target::Agent(agents::Hit::Submit(_))) {
            self.cancel_field_paste();
        }
        let workspace = self.workspace.clone();
        workspace.update(cx, |desk, cx| {
            if matches!(self.menu, Some(Menu::Message(_)))
                && !matches!(
                    target,
                    Target::Agent(agents::Hit::Submit(_) | agents::Hit::Compose(_))
                )
            {
                self.hide_menu(desk);
            }
            if desk.terms.is_empty() {
                return;
            }
            if let Target::Pane(id)
            | Target::Header(id)
            | Target::Thumbnail(id)
            | Target::PaneAction(id, _)
            | Target::Scrollbar(id) = target
                && !desk.terms.contains_key(&id)
            {
                return;
            }
            self.drag = None;
            let button = event.button;
            if let Target::Pane(id) = target
                && let Some(surface) = self.surface(id)
                && let Some(t) = desk.terms.get(&id)
            {
                let mode = t.mode();
                if self.single.is_none() && self.mode == Mode::Tabs {
                    desk.focus(id);
                }
                let t = desk.terms.get_mut(&id).unwrap();
                let (col, row, side) = surface.cell(x, y);
                if button == MouseButton::Left
                    && links::reveals_links(event.modifiers)
                    && surface.body.contains(x, y)
                    && let Some(link) = t.link(col, row)
                {
                    // Only arm the first press on a link the user has already seen.
                    if event.click_count == 1
                        && w.is_window_active()
                        && w.is_window_hovered()
                        && self.link.as_ref() == Some(&(id, link))
                    {
                        self.link_press = Some((x, y));
                    }
                    return;
                }
                if t.copy_status().is_some() && button == MouseButton::Middle {
                    return;
                }
                if t.copy_status().is_none()
                    && mode.intersects(TermMode::MOUSE_MODE)
                    && !event.modifiers.shift
                    && let Some(cell) = t.program_cell(col, row)
                {
                    let bytes = mouse_bytes(
                        mode,
                        button_code(button),
                        cell.0,
                        cell.1,
                        false,
                        modifiers(event.modifiers),
                    );
                    if bytes.is_empty() {
                        return;
                    }
                    t.write(bytes);
                    self.mouse_cell = Some((id, cell.0, cell.1));
                    self.reports.retain(|r| r.button != button);
                    self.reports.push(Report { id, button, cell });
                    return;
                }
                match button {
                    MouseButton::Left => {
                        let kind = if event.modifiers.alt {
                            SelectionType::Block
                        } else {
                            match event.click_count {
                                2 => SelectionType::Semantic,
                                3 => SelectionType::Lines,
                                _ => SelectionType::Simple,
                            }
                        };
                        t.select(col, row, side, Some(kind));
                        self.drag = Some(Drag::Select(surface));
                    }
                    MouseButton::Middle => {
                        desk.paste(id, Selection::Primary, cx);
                    }
                    MouseButton::Right => {
                        self.menu_anchor = (x, y);
                        self.show_menu(Menu::Context(id), desk);
                    }
                    _ => {}
                }
                return;
            }
            // After + or an arrow, the second click can land on what took its place.
            let double = event.click_count == 2 && previous == Some(target);
            if let Target::Tab(tab_id) | Target::TabClose(tab_id) | Target::Preview(tab_id) = target
            {
                let Some(tab) = desk.layout.tabs.iter().find(|t| t.id == tab_id) else {
                    return;
                };
                let id = tab.active;
                if button == MouseButton::Left && matches!(target, Target::TabClose(_)) {
                    // Commit only on release over the same tab.
                    return;
                }
                if button == MouseButton::Middle && tab.tree.ids().len() > 1 {
                    self.request_close_tab(tab_id, desk, cx);
                    return;
                }
                // Closing a tab in the background is no reason to leave this one.
                if button == MouseButton::Middle && id != desk.layout.focused() && !desk.busy(id) {
                    desk.close(id, cx);
                    return;
                }
                self.change_tab(id, desk);
                if button == MouseButton::Right {
                    self.menu_anchor = (x, y);
                    self.show_menu(Menu::Tab(id), desk);
                } else if button == MouseButton::Middle {
                    self.invoke(Action::Close, w, desk, cx);
                } else if double {
                    self.show_menu(Menu::Rename(id), desk);
                } else if button == MouseButton::Left && matches!(target, Target::Preview(_)) {
                    Self::bring_here(id, desk, cx);
                } else if button == MouseButton::Left {
                    let original = desk.layout.index;
                    if let Some(&(_, frame)) = self.tab_slots.iter().find(|(i, _)| *i == original) {
                        self.drag = Some(Drag::Tab(tabs::TabDrag {
                            id: tab_id,
                            original,
                            frame,
                            vertical: self.sidebar(desk),
                            start: (x, y),
                            current: (x, y),
                            moved: false,
                        }));
                    }
                }
                return;
            }
            if button == MouseButton::Right && target == Target::Action(Action::New) {
                self.invoke(Action::Agents, w, desk, cx);
                return;
            }
            if button == MouseButton::Right
                && let Target::Header(id) | Target::Thumbnail(id) = target
            {
                if self.mode == Mode::Tabs {
                    desk.focus(id);
                } else {
                    self.mode = Mode::Grid(id);
                }
                self.menu_anchor = (x, y);
                self.show_menu(Menu::Tab(id), desk);
                return;
            }
            if button != MouseButton::Left {
                return;
            }
            match target {
                Target::Agent(hit) => {
                    self.agent_click(hit, w, desk, cx);
                    if let agents::Hit::Compose(id) = hit {
                        self.place_agent_caret(id, x, y);
                    } else if hit == agents::Hit::Write {
                        self.place_map_caret(x, y);
                    }
                }
                Target::ScrollTabs(forward) => {
                    let step = if forward {
                        self.tab_step
                    } else {
                        -self.tab_step
                    };
                    self.tab_offset = (self.tab_offset + step).clamp(0., self.max_offset);
                    self.wheel = 0.;
                }
                Target::Action(action) => self.invoke(action, w, desk, cx),
                Target::PaneAction(id, action) => {
                    if self.single.is_none() {
                        if matches!(self.mode, Mode::Grid(_)) {
                            self.mode = Mode::Grid(id);
                        } else if self.mode == Mode::Tabs {
                            desk.focus(id);
                        }
                    }
                    self.invoke(action, w, desk, cx);
                }
                Target::Thumbnail(id) => {
                    if desk.detached.contains_key(&id) && !matches!(self.mode, Mode::Grid(_)) {
                        Self::bring_here(id, desk, cx);
                        self.change_tab(id, desk);
                    } else if event.modifiers.shift {
                        self.mode = Mode::Grid(id);
                        self.invoke(Action::PopOut, w, desk, cx);
                    } else if double || event.modifiers.control {
                        Self::bring_here(id, desk, cx);
                        self.change_tab(id, desk);
                    } else {
                        self.drag = Some(Drag::Arrange {
                            source: id,
                            origin: (x, y),
                            x,
                            y,
                            moved: false,
                        });
                    }
                }
                Target::Header(id) => {
                    if self.single.is_some() {
                        if double {
                            w.zoom_window();
                        } else {
                            w.start_window_move();
                        }
                    } else if let Mode::Lift(_, r) = self.mode {
                        if double {
                            self.change_tab(id, desk);
                        } else {
                            self.drag = Some(Drag::Lift(id, r, x, y, false));
                        }
                    } else {
                        desk.focus(id);
                        if double {
                            self.invoke(Action::Zoom, w, desk, cx);
                        } else {
                            self.drag = Some(Drag::Arrange {
                                source: id,
                                origin: (x, y),
                                x,
                                y,
                                moved: false,
                            });
                        }
                    }
                }
                Target::Move => {
                    if double {
                        w.zoom_window();
                    } else {
                        w.start_window_move();
                    }
                }
                Target::Divider(id) => {
                    if let Some(d) = self.dividers.iter().find(|d| d.id == id) {
                        if double {
                            let layout = &mut desk.layout;
                            layout.tabs[layout.index].tree.set_ratio(id, 0.5);
                        } else {
                            self.drag = Some(Drag::Divider(*d));
                        }
                    }
                }
                Target::Resize => {
                    if let Mode::Lift(id, r) = self.mode {
                        self.drag = Some(Drag::Lift(id, r, x, y, true));
                    }
                }
                Target::Backdrop => {
                    if let Mode::Lift(id, _) = self.mode {
                        self.return_to_grid(id, desk);
                    }
                }
                Target::DismissPaste(id) => {
                    if let Some(t) = desk.terms.get_mut(&id) {
                        t.paste_error = None;
                    }
                }
                Target::CancelPaste(id, ticket) => {
                    if let Some(t) = desk.terms.get_mut(&id)
                        && t.slow_paste() == Some(ticket)
                    {
                        t.fail_paste(ticket);
                        self.flash("Paste cancelled", cx);
                    }
                }
                Target::Cancel if matches!(self.menu, Some(Menu::ReplaceLayout(_))) => {
                    self.name_layout_again()
                }
                Target::Dismiss | Target::Cancel if self.menu == Some(Menu::Record) => {
                    self.end_recording()
                }
                Target::EditShortcut(i) => self.record_shortcut(i, desk),
                Target::ClearShortcut => self.prepare_removal(false, desk),
                Target::ResetShortcut => self.prepare_removal(true, desk),
                Target::Dismiss | Target::Cancel if self.menu == Some(Menu::Preferences) => {
                    self.finish_preferences(false, desk, cx)
                }
                Target::Dismiss | Target::Cancel => self.hide_menu(desk),
                Target::Preference(i, step) => self.change_preference(i, step, desk, cx),
                Target::Hub(hit) => self.hub_click(hit, desk, cx),
                Target::Review(hit) => self.review_click(hit, desk),
                Target::Stats(hit) => self.stats_click(hit),
                Target::Option(i) => self.select_option(i, desk, cx),
                Target::CloseOptions | Target::OptionsBack => self.close_options(),
                Target::LayoutTab(forward) => self.browse_diagram(forward),
                Target::MenuItem(i) => {
                    self.choice = i;
                    self.accept_menu(w, desk, cx);
                }
                Target::Confirm => self.accept_menu(w, desk, cx),
                Target::FindNext(back) => self.step_search(back, desk),
                Target::Regex => self.toggle_regex(desk),
                Target::SearchScope => self.toggle_scope(desk, cx),
                Target::Alert => {
                    desk.dismiss_message();
                }
                Target::Scrollbar(id) => {
                    if let Some(s) = self.surface(id) {
                        let offset = desk.terms.get_mut(&id).unwrap().screen().offset;
                        self.drag = Some(Drag::Scrollbar(s, y, offset));
                    }
                }
                _ => {}
            }
        });
        cx.notify();
    }

    fn surface(&self, id: Id) -> Option<Surface> {
        self.surfaces.iter().find(|s| s.id == id).copied()
    }

    pub(super) fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.input_paused(self.workspace.read(cx)) {
            return;
        }
        let (x, y) = (event.position.x.into(), event.position.y.into());
        if event.pressed_button == Some(MouseButton::Left)
            && links::reveals_links(event.modifiers)
            && !cx.has_active_drag()
        {
            self.track_link_press(x, y);
        } else {
            self.link_press = None;
        }
        if cx.has_active_drag() {
            return;
        }
        if self
            .last_press
            .is_some_and(|(_, origin)| tabs::moved(origin, x, y))
        {
            self.last_press = None;
        }
        let target = self.at(x, y);
        let changed = self.hover != target;
        self.hover_changed(target, cx);
        if event.modifiers.control || self.link.is_some() {
            cx.notify();
        }
        if changed
            && self.single.is_none()
            && self.mode == Mode::Tabs
            && self.menu.is_none()
            && event.pressed_button.is_none()
            && let Some(Target::Pane(id)) = target
            && self.workspace.read(cx).settings.focus_follows_mouse
        {
            self.workspace.update(cx, |desk, cx| {
                if desk.layout.tab_for(id) == Some(desk.layout.index) && desk.layout.focused() != id
                {
                    desk.focus(id);
                    cx.notify();
                }
            });
        }
        if let Some(Target::Option(i)) = target {
            self.hover_option(i);
        }
        if self.restoring.is_none()
            && let Some(Target::MenuItem(i) | Target::EditShortcut(i)) = target
        {
            self.choice = i;
        }
        if event.pressed_button.is_none() {
            self.drag = None;
            // The compositor took the pointer away before these were released.
            if !self.reports.is_empty() {
                self.release_reports(self.workspace.read(cx));
            }
            if let Some(Target::Pane(id)) = target
                && let Some(s) = self.surface(id)
                && let Some(t) = self.workspace.read(cx).terms.get(&id)
            {
                let mode = t.mode();
                let (col, row, _) = s.cell(x, y);
                if mode.contains(TermMode::MOUSE_MOTION)
                    && !event.modifiers.shift
                    && let Some((col, row)) = t.program_cell(col, row)
                {
                    let cell = Some((id, col, row));
                    if !changed && self.mouse_cell == cell {
                        return;
                    }
                    self.mouse_cell = cell;
                    t.write(mouse_bytes(
                        mode,
                        35,
                        col,
                        row,
                        false,
                        modifiers(event.modifiers),
                    ));
                }
            }
            return;
        }
        let Some(drag) = self.drag else {
            if let Some(mut report) = self.reports.pop() {
                let cell = self.report_cell(report, x, y, cx);
                if cell != report.cell {
                    report.cell = cell;
                    self.send_report(report, true, event.modifiers, self.workspace.read(cx));
                }
                self.reports.push(report);
            }
            return;
        };
        let workspace = self.workspace.clone();
        workspace.update(cx, |desk, _| match drag {
            Drag::Select(s) => {
                if let Some(t) = desk.terms.get_mut(&s.id) {
                    if y < s.body.y {
                        t.scroll(Scroll::Delta(1));
                    }
                    if y > s.body.bottom() {
                        t.scroll(Scroll::Delta(-1));
                    }
                    let (col, row, side) = s.cell(x, y);
                    t.select(col, row, side, None);
                }
            }
            Drag::Tab(mut d) => {
                d.moved |= d.past_threshold(x, y);
                d.current = (x, y);
                if d.moved {
                    self.dismiss_hover();
                    if let Some(to) = d.place(&self.tab_slots, self.max_offset > 0., x, y)
                        && let Some(from) = desk.layout.tabs.iter().position(|t| t.id == d.id)
                    {
                        desk.layout.move_tab(from, to);
                    }
                }
                self.drag = Some(Drag::Tab(d));
            }
            Drag::Arrange {
                source,
                origin,
                moved,
                ..
            } => {
                let moved = moved || (x - origin.0).hypot(y - origin.1) > 5.;
                self.drag = Some(Drag::Arrange {
                    source,
                    origin,
                    x,
                    y,
                    moved,
                });
            }
            Drag::Divider(d) => {
                let layout = &mut desk.layout;
                if let Some(tab) = layout.tabs.get_mut(layout.index) {
                    tab.tree.set_ratio(d.id, d.ratio(x, y));
                }
            }
            Drag::Lift(id, r, sx, sy, resize) => {
                if matches!(self.mode, Mode::Lift(current, _) if current == id) {
                    self.mode = Mode::Lift(id, r.drag_lift(self.size, x - sx, y - sy, resize));
                }
            }
            Drag::Scrollbar(s, sy, offset) => {
                if let Some(t) = desk.terms.get_mut(&s.id) {
                    let screen = t.screen();
                    let lines = ((sy - y) / s.body.h * (screen.history + screen.size.rows) as f32)
                        .round() as i32;
                    t.scroll(Scroll::Delta(offset as i32 + lines - screen.offset as i32));
                }
            }
        });
        cx.notify();
    }

    /// The program's cell nearest to the pointer. A pane that is not on screen, or a pointer in
    /// its scrollback, leaves the last one.
    fn report_cell(&self, r: Report, x: f32, y: f32, cx: &Context<Self>) -> (usize, usize) {
        let Some(s) = self.surface(r.id) else {
            return r.cell;
        };
        let (col, row, _) = s.cell(x, y);
        let desk = self.workspace.read(cx);
        desk.terms
            .get(&r.id)
            .and_then(|t| t.program_cell(col, row))
            .unwrap_or(r.cell)
    }

    /// Report motion with a button held, or its release, at the cell in `r`.
    fn send_report(&mut self, r: Report, motion: bool, m: gpui::Modifiers, desk: &Workspace) {
        let (col, row) = r.cell;
        if let Some(t) = desk.terms.get(&r.id) {
            let code = button_code(r.button) + if motion { 32 } else { 0 };
            t.write(mouse_bytes(t.mode(), code, col, row, !motion, modifiers(m)));
        }
        self.mouse_cell = Some((r.id, col, row));
    }

    /// Release what programs believe is held, for when the real releases will not arrive.
    pub(super) fn release_reports(&mut self, desk: &Workspace) {
        while let Some(report) = self.reports.pop() {
            self.send_report(report, false, Default::default(), desk);
        }
    }

    pub(super) fn mouse_up(&mut self, e: &MouseUpEvent, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.reports.iter().position(|r| r.button == e.button) {
            let mut report = self.reports.remove(i);
            let (x, y) = (e.position.x.into(), e.position.y.into());
            report.cell = self.report_cell(report, x, y, cx);
            self.send_report(report, false, e.modifiers, self.workspace.read(cx));
            return;
        }
        if self.link_press.is_some() {
            self.release_link(e, w, cx);
            return;
        }
        // Every other gesture belongs to the left button.
        if e.button != MouseButton::Left {
            return;
        }
        if let Some((target @ Target::TabClose(tab), _)) = self.last_press {
            self.last_press = None;
            if self.menu.is_none()
                && self.at(e.position.x.into(), e.position.y.into()) == Some(target)
            {
                self.workspace
                    .clone()
                    .update(cx, |desk, cx| self.request_close_tab(tab, desk, cx));
                cx.notify();
            }
            return;
        }
        let Some(drag) = self.drag.take() else {
            return;
        };
        let (x, y) = (e.position.x.into(), e.position.y.into());
        let workspace = self.workspace.clone();
        workspace.update(cx, |desk, cx| match drag {
            Drag::Select(s) => {
                if let Some(text) = desk.terms.get(&s.id).and_then(|t| t.selection()) {
                    if desk.settings.copy_on_select {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    }
                    cx.write_to_primary(ClipboardItem::new_string(text));
                }
            }
            Drag::Arrange { source, moved, .. } if desk.terms.contains_key(&source) => {
                if moved {
                    self.drop_pane(source, x, y, desk);
                } else if matches!(self.mode, Mode::Grid(_)) && self.size.contains(x, y) {
                    self.lift(source, desk, cx);
                    self.last_lifted_click = Some(source);
                }
            }
            Drag::Tab(d) if !desk.layout.tabs.is_empty() && desk.layout.current().id == d.id => {
                // A release may carry the only pointer position past the drag threshold.
                if d.detached(x, y) {
                    self.invoke(Action::PopOut, w, desk, cx);
                } else if !d.moved && !d.past_threshold(x, y) {
                    Self::bring_here(desk.layout.focused(), desk, cx);
                }
            }
            _ => {}
        });
        cx.notify();
    }

    pub(super) fn scroll(&mut self, event: &ScrollEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.link_press = None;
        if self.input_paused(self.workspace.read(cx)) {
            return;
        }
        let (x, y) = (event.position.x.into(), event.position.y.into());
        let target = self.at(x, y);
        if let Some(Menu::Find(id)) = self.menu {
            // Find owns all input. Only read the chosen pane's scrollback,
            // even when the foreground program requested mouse reporting.
            if target == Some(Target::Dismiss)
                && !event.modifiers.control
                && let Some(s) = self.surface(id).filter(|s| s.body.contains(x, y))
            {
                let h = s.metrics.height;
                let delta = event.delta.pixel_delta(px(h));
                let dy = if event.modifiers.shift && delta.y == px(0.) {
                    delta.x
                } else {
                    delta.y
                };
                let lines = scroll_lines(&mut self.history.wheel, dy.into(), h);
                if lines != 0 {
                    self.workspace.update(cx, |desk, cx| {
                        if let Some(t) = desk.terms.get_mut(&id) {
                            t.scroll(Scroll::Delta(lines));
                            cx.notify();
                        }
                    });
                }
            }
            return;
        }
        let line = match target {
            Some(Target::Pane(id) | Target::Scrollbar(id)) => {
                self.surface(id).map_or(20., |s| s.metrics.height)
            }
            Some(Target::Tab(_) | Target::TabClose(_) | Target::Strip | Target::Preview(_))
                if self.tab_step > 0. =>
            {
                12.
            }
            _ => 28.,
        };
        let delta = event.delta.pixel_delta(gpui::px(line));
        let (mut dx, mut dy) = (f32::from(delta.x), f32::from(delta.y));
        // GPUI's Linux backends turn the wheel sideways while Shift is held. Here Shift
        // means "not for the program", so undo that.
        if event.modifiers.shift && dy == 0. {
            (dx, dy) = (0., dx);
        }
        let dominant = if dx.abs() > dy.abs() { dx } else { dy };
        if self.menu == Some(Menu::Record) || self.saving.is_some() || self.restoring.is_some() {
            return;
        }
        if self.menu == Some(Menu::Preferences) {
            self.scroll_preferences(-dominant);
            cx.notify();
            return;
        }
        if self.menu == Some(Menu::Agents) && self.agents.writes().is_some() {
            self.scroll_talk(dominant);
            cx.notify();
            return;
        }
        if self.menu == Some(Menu::Review) {
            self.scroll_review(-dominant);
            cx.notify();
            return;
        }
        if self.menu == Some(Menu::Stats) {
            self.scroll_stats(-dominant);
            cx.notify();
            return;
        }
        if self.menu.is_some() && !matches!(self.menu, Some(Menu::Message(_))) {
            self.menu_scroll.scroll(&mut self.choice, -dominant);
            cx.notify();
            return;
        }
        if matches!(
            target,
            Some(
                Target::Tab(_)
                    | Target::TabClose(_)
                    | Target::Strip
                    | Target::Preview(_)
                    | Target::ScrollTabs(_)
            )
        ) {
            if self.tab_step > 0. {
                self.wheel -= dominant;
                let steps = (self.wheel / 36.).trunc();
                self.wheel -= steps * 36.;
                self.tab_offset =
                    (self.tab_offset + steps * self.tab_step).clamp(0., self.max_offset);
            } else {
                self.tab_offset = (self.tab_offset - dominant).clamp(0., self.max_offset);
            }
            cx.notify();
            return;
        }
        let Some(Target::Pane(id) | Target::Scrollbar(id)) = target else {
            return;
        };
        let Some(s) = self.surface(id) else {
            return;
        };
        let workspace = self.workspace.clone();
        workspace.update(cx, |desk, cx| {
            if event.modifiers.control {
                self.invoke(
                    if dy > 0. {
                        Action::Bigger
                    } else {
                        Action::Smaller
                    },
                    w,
                    desk,
                    cx,
                );
                return;
            }
            let Some(t) = desk.terms.get_mut(&id) else {
                return;
            };
            let mode = t.mode();
            let m = event.modifiers;
            let (col, row, _) = s.cell(x, y);
            // Over scrollback the wheel is ours, as the program knows no such rows.
            let program =
                (t.copy_status().is_none() && mode.intersects(TermMode::MOUSE_MODE) && !m.shift)
                    .then(|| t.program_cell(col, row))
                    .flatten();
            let horizontal = program.is_some() && dx.abs() > dy.abs();
            let lines = scroll_lines(
                &mut t.scroll_pixels,
                if horizontal { dx } else { dy },
                s.metrics.height,
            );
            if lines == 0 {
                return;
            }
            if t.copy_status().is_some() {
                t.scroll(Scroll::Delta(lines));
            } else if let Some((col, row)) = program {
                let bytes = mouse_bytes(
                    mode,
                    if horizontal {
                        if lines > 0 { 66 } else { 67 }
                    } else if lines > 0 {
                        64
                    } else {
                        65
                    },
                    col,
                    row,
                    false,
                    modifiers(m),
                );
                t.write(bytes.repeat(lines.unsigned_abs() as usize));
            } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !m.shift {
                let seq = if lines > 0 { b"\x1bOA" } else { b"\x1bOB" };
                t.write(seq.repeat(lines.unsigned_abs() as usize));
            } else {
                t.scroll(Scroll::Delta(lines));
            }
        });
        cx.notify();
    }

    pub(super) fn pinch(&mut self, e: &PinchEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.pinch += e.delta;
        if self.pinch.abs() < 0.09 {
            return;
        }
        let action = if self.pinch > 0. {
            Action::Bigger
        } else {
            Action::Smaller
        };
        self.pinch = 0.;
        self.workspace
            .clone()
            .update(cx, |desk, cx| self.invoke(action, w, desk, cx));
    }
}

fn button_code(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::Navigate(gpui::NavigationDirection::Back) => 128,
        MouseButton::Navigate(gpui::NavigationDirection::Forward) => 129,
    }
}

pub(super) fn direction(key: &str) -> Option<(f32, f32)> {
    match key {
        "left" => Some((-1., 0.)),
        "right" => Some((1., 0.)),
        "up" => Some((0., -1.)),
        "down" => Some((0., 1.)),
        _ => None,
    }
}
