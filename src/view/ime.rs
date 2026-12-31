//! Input method support: composition (preedit), commits and candidate window placement.
//!
//! GPUI's backends turn text-input-v3, XIM and dead keys into calls on [`EntityInputHandler`].
//! Ordinary keys never come through here. [`View::key_down`] stops their propagation, which also
//! stops the backend from offering their text to the input handler, so nothing is typed twice.
//!
//! The "document" shown to the input method is the composition alone. A terminal cannot edit what
//! was already sent, and its screen may show secrets, so neither the grid nor a menu's text is
//! ever returned.
use super::*;
use crate::{
    input::text_event,
    paint::{bounds, ink},
    theme::rgb24,
};
use alacritty_terminal::{grid::Scroll, vte::ansi::NamedColor};
use gpui::{
    ElementInputHandler, EntityInputHandler, Font, Keystroke, Pixels, Point, ShapedLine, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, point,
};
use std::{cell::Cell, ops::Range, rc::Rc};

const CARET: f32 = 1.5;

/// What receives composed text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    Terminal(Id),
    Menu(Menu),
}

/// Where a menu's text field was drawn. A menu without one does not take composed text.
#[derive(Clone, Copy)]
pub(super) struct Field {
    pub caret: Rect,
    pub area: Rect,
}

struct Marked {
    owner: Owner,
    text: String,
    /// The input method's cursor or selected clause, in bytes. `None` if it did not say.
    selection: Option<Range<usize>>,
}

/// The composition as last drawn, for placing the candidate window.
struct Placed {
    cell: Rect,
    area: Rect,
    x: f32,
    line: ShapedLine,
}

#[derive(Default)]
pub(super) struct Composition {
    /// Set by each text field while it draws, and taken by [`View::draw_ime`].
    pub field: Option<Field>,
    /// The menu whose text field was on screen in the last frame.
    menu: Option<Menu>,
    marked: Option<Marked>,
    placed: Option<Placed>,
    /// Refuse text for now, so that the backend resets the input method.
    refuse: Rc<Cell<bool>>,
}

impl Composition {
    /// Discard the composition without sending it.
    pub fn clear(&mut self) {
        self.marked = None;
    }

    /// A finished dead key or compose sequence arrives as a key with text, without GPUI removing
    /// the accent it had marked. Keys that continue the sequence have no text.
    ///
    /// A shortcut such as alt-2 has text too, but is not typed. The composition must outlive it for
    /// [`Self::settle`] to notice that its owner lost the focus.
    /// Returns whether the view must erase a marked accent.
    pub fn key_down(&mut self, k: &Keystroke) -> bool {
        let m = k.modifiers;
        k.key_char.is_some() && !m.control && !m.alt && !m.platform && self.marked.take().is_some()
    }

    fn mark(&mut self, owner: Owner, text: &str, selection: Option<Range<usize>>) {
        // Replacing one character by another of one UTF-16 unit keeps the selection valid.
        let text = text.replace(char::is_control, " ");
        self.marked = (!text.is_empty()).then(|| Marked {
            owner,
            selection: selection.map(|s| {
                let start = byte_at(&text, s.start);
                start..byte_at(&text, s.end).max(start)
            }),
            text,
        });
    }

    /// End the composition, returning what to type and where. Text composed for one terminal is
    /// dropped rather than sent to another which took the focus meanwhile.
    fn commit(&mut self, owner: Option<Owner>, text: &str) -> Option<(Owner, String)> {
        let marked = self.marked.take();
        let owner = owner?;
        if marked.is_some_and(|m| m.owner != owner) {
            return None;
        }
        let text = typed(text);
        (!text.is_empty()).then_some((owner, text))
    }

    /// Drop a composition that belonged to something which lost the focus. Returns whether it did,
    /// in which case text is refused until [`Self::refuse`] is unset.
    fn settle(&mut self, owner: Option<Owner>) -> bool {
        let lost = self.marked.as_ref().is_some_and(|m| Some(m.owner) != owner);
        if lost {
            self.clear();
            self.refuse.set(true);
        }
        lost
    }

    fn selection(&self) -> Range<usize> {
        let Some(m) = &self.marked else { return 0..0 };
        let s = m.selection.clone().unwrap_or(m.text.len()..m.text.len());
        utf16_at(&m.text, s.start)..utf16_at(&m.text, s.end)
    }
}

fn route(
    menu: Option<Menu>,
    field: Option<Menu>,
    mode: Mode,
    elsewhere: bool,
    id: Id,
) -> Option<Owner> {
    match menu {
        Some(menu) => (field == Some(menu)).then_some(Owner::Menu(menu)),
        // Keys navigate the overview. A terminal in its own window is typed into there.
        None if elsewhere || matches!(mode, Mode::Grid(_)) => None,
        None => Some(Owner::Terminal(id)),
    }
}

/// Text from an input method, without control characters that would act as other keys. A line break
/// is what enter would send.
fn typed(text: &str) -> String {
    text.replace("\r\n", "\r")
        .replace('\n', "\r")
        .replace(|c: char| c.is_control() && !matches!(c, '\t' | '\r'), "")
}

/// The byte offset of a UTF-16 offset, rounded down to a character and limited to the text.
fn byte_at(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (i, c) in text.char_indices() {
        units += c.len_utf16();
        if units > utf16 {
            return i;
        }
    }
    text.len()
}

fn utf16_at(text: &str, byte: usize) -> usize {
    text[..byte].encode_utf16().count()
}

/// Where to start a line of `width` that belongs at `x`. It moves left to fit between `left` and
/// `right`, and if it cannot fit it scrolls to keep the caret visible.
fn place(x: f32, left: f32, right: f32, width: f32, caret: f32) -> f32 {
    let room = right - left;
    if width <= room {
        x.min(right - width).max(left)
    } else {
        left - (caret - room).max(0.)
    }
}

/// Register the view as the window's text input. Call this while painting, in every frame.
pub(super) fn register(
    view: &Entity<View>,
    area: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let focus = view.read(cx).focus.clone();
    window.handle_input(&focus, ElementInputHandler::new(area, view.clone()), cx);
}

impl View {
    /// What composed text belongs to right now, following the same rules as `key_down`.
    fn ime_route(&self, window: &Window, desk: &Workspace) -> Option<Owner> {
        if self.saving.is_some()
            || self.restoring.is_some()
            || !window.is_window_active()
            || desk.terms.is_empty()
            || self.input_paused(desk)
        {
            return None;
        }
        let id = self.selected(desk);
        if !desk.terms.contains_key(&id) {
            return None;
        }
        let elsewhere = (self.single.is_none() && desk.detached.contains_key(&id))
            || desk.terms[&id].copy_status().is_some();
        route(self.menu, self.ime.menu, self.mode, elsewhere, id)
    }

    fn ime_owner(&self, window: &Window, cx: &App) -> Option<Owner> {
        if self.ime.refuse.get() {
            return None;
        }
        self.ime_route(window, self.workspace.read(cx))
    }

    /// Draw the composition over the cursor and keep the candidate window next to it. Call this
    /// after the terminals and menus were drawn.
    pub(super) fn draw_ime(&mut self, desk: &mut Workspace, p: &mut Paint) {
        let field = self.ime.field.take();
        self.ime.menu = field.and(self.menu);
        let owner = self.ime_route(p.window, desk);
        if self.ime.settle(owner) {
            // The backend asks whether text is accepted at the end of each frame. Key events may
            // draw any number of times between frames, so count frames and not draws. The first
            // callback runs before the backend has asked, the second after.
            let refuse = self.ime.refuse.clone();
            p.window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, _| refuse.set(false));
            });
        }
        let old = self.ime.placed.take().map(|old| (old.cell, old.x));
        let theme = p.theme;
        let (cell, area, font, size, bg, fg) = match owner {
            Some(Owner::Terminal(id)) if desk.managed_member(id).is_some() => {
                let Some(field) = field else { return };
                (
                    field.caret,
                    field.area,
                    p.fonts.ui.clone(),
                    parts::TEXT,
                    parts::field_face(theme.background, theme),
                    theme.text(),
                )
            }
            Some(Owner::Terminal(id)) => {
                let Some(surface) = self.surfaces.iter().find(|s| s.id == id) else {
                    return;
                };
                let Some(t) = desk.terms.get_mut(&id) else {
                    return;
                };
                let screen = t.screen();
                let m = surface.metrics;
                let (col, row, _) = screen.cursor;
                // The cursor is below the screen while scrolled back.
                let row = row.min(screen.size.rows.saturating_sub(1));
                let color =
                    |name: NamedColor, default| screen.colors[name].map(rgb24).unwrap_or(default);
                (
                    Rect::new(
                        surface.body.x + col as f32 * m.width,
                        surface.body.y + row as f32 * m.height,
                        m.width,
                        m.height,
                    ),
                    surface.body,
                    p.fonts.mono.clone(),
                    m.font,
                    color(NamedColor::Background, theme.background),
                    color(NamedColor::Foreground, theme.foreground),
                )
            }
            Some(Owner::Menu(menu)) => {
                let Some(field) = field else { return };
                let bg = match menu {
                    Menu::Message(_) => parts::field_face(theme.background, theme),
                    Menu::Find(_)
                        if self.single.is_some() || matches!(self.mode, Mode::Lift(..)) =>
                    {
                        parts::field_face(theme.background, theme)
                    }
                    Menu::Find(_) => parts::field_face(theme.base(), theme),
                    _ if self.filtering() => parts::field_face(theme.base(), theme),
                    _ => theme.panel(),
                };
                let font = p.fonts.ui.clone();
                (field.caret, field.area, font, parts::TEXT, bg, theme.text())
            }
            None => return,
        };
        let mut x = cell.x;
        let mut line = ShapedLine::default();
        if let Some(m) = &self.ime.marked {
            line = shape(m, font, size, fg, p);
            let width = f32::from(line.width) + CARET;
            let end = m.selection.as_ref().map_or(m.text.len(), |s| s.end);
            let caret = f32::from(line.x_for_index(end));
            x = place(cell.x, area.x, area.right(), width, caret + CARET);
            p.clip(area, |p| {
                p.round(Rect::new(x, cell.y, width, cell.h), 0., bg);
                if let Some(s) = &m.selection {
                    let start = f32::from(line.x_for_index(s.start));
                    let (w, color) = if s.is_empty() {
                        (CARET, theme.cursor)
                    } else {
                        (caret - start, theme.selection)
                    };
                    p.round(Rect::new(x + start, cell.y, w, cell.h), 0., color);
                }
                let _ = line.paint(
                    point(px(x), px(cell.y)),
                    px(cell.h),
                    TextAlign::Left,
                    None,
                    p.window,
                    p.cx,
                );
            });
        }
        if old != Some((cell, x)) {
            p.window.invalidate_character_coordinates();
        }
        self.ime.placed = Some(Placed {
            cell,
            area,
            x,
            line,
        });
    }
}

/// Underline the composition, and its selected clause more strongly.
fn shape(m: &Marked, font: Font, size: f32, color: u32, p: &Paint) -> ShapedLine {
    let end = m.text.len();
    let clause = m.selection.clone().unwrap_or(end..end);
    let run = |range: Range<usize>, color: u32, thickness: f32| TextRun {
        len: range.len(),
        font: font.clone(),
        color: ink(color, 1.),
        underline: Some(UnderlineStyle {
            thickness: px(thickness),
            color: Some(ink(color, 1.)),
            wavy: false,
        }),
        ..Default::default()
    };
    let mut runs = vec![
        run(0..clause.start, color, 1.),
        run(clause.clone(), p.theme.selection_text, 2.),
        run(clause.end..end, color, 1.),
    ];
    runs.retain(|run| run.len > 0);
    p.window
        .text_system()
        .shape_line(m.text.clone().into(), px(size), &runs, None)
}

// Both Linux backends pass no range, or the whole composition when they delete it, so an edit
// always replaces all of it.
impl EntityInputHandler for View {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text = &self.ime.marked.as_ref()?.text;
        let start = byte_at(text, range.start);
        let end = byte_at(text, range.end).max(start);
        *adjusted = Some(utf16_at(text, start)..utf16_at(text, end));
        Some(text[start..end].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        self.ime_owner(window, cx)?;
        Some(UTF16Selection {
            range: self.ime.selection(),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let text = &self.ime.marked.as_ref()?.text;
        Some(0..utf16_at(text, text.len()))
    }

    /// Called when a click interrupts the composition, after which the input method starts anew.
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.ime.clear();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = self.ime_owner(window, cx);
        if let Some((owner, text)) = self.ime.commit(owner, text) {
            self.dismiss_hover();
            let workspace = self.workspace.clone();
            workspace.update(cx, |desk, cx| match owner {
                Owner::Terminal(id) if desk.managed_member(id).is_none() => {
                    if let Some(t) = desk.terms.get_mut(&id) {
                        t.input(text_event(&text, t.mode()));
                    }
                }
                Owner::Menu(_) | Owner::Terminal(_) => {
                    if let Owner::Terminal(id) = owner {
                        self.show_menu(Menu::Message(id), desk);
                    }
                    // The text may spell the name of a key, so it cannot be the key as well.
                    let k = Keystroke {
                        modifiers: Default::default(),
                        key: String::new(),
                        key_char: Some(text),
                    };
                    self.menu_key(&k, window, desk, cx);
                }
            });
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.ime_owner(window, cx) {
            Some(owner) => self.ime.mark(owner, text, selection),
            None => self.ime.clear(),
        }
        if let Some(Marked {
            owner: Owner::Terminal(id),
            ..
        }) = self.ime.marked
        {
            self.dismiss_hover();
            // As typing does, return to the prompt.
            self.workspace.update(cx, |desk, _| {
                if let Some(t) = desk.terms.get_mut(&id)
                    && t.screen().offset > 0
                {
                    t.scroll(Scroll::Bottom);
                }
            });
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let placed = self.ime.placed.as_ref()?;
        let text = self.ime.marked.as_ref().map_or("", |m| &m.text);
        let x = |utf16| {
            let x = placed.x + f32::from(placed.line.x_for_index(byte_at(text, utf16)));
            x.clamp(placed.area.x, placed.area.right().max(placed.area.x))
        };
        let (start, end) = (x(range.start), x(range.end));
        let width = (end - start).max(placed.cell.w);
        Some(bounds(Rect::new(
            start,
            placed.cell.y,
            width,
            placed.cell.h,
        )))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        // Neither Linux backend asks.
        None
    }

    fn accepts_text_input(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.ime_owner(window, cx).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: Owner = Owner::Terminal(1);
    const TWO: Owner = Owner::Terminal(2);

    fn text(ime: &Composition) -> Option<&str> {
        ime.marked.as_ref().map(|m| m.text.as_str())
    }

    fn key(key: &str, key_char: Option<&str>) -> Keystroke {
        Keystroke {
            modifiers: Default::default(),
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    #[test]
    fn utf16_offsets_round_to_characters_and_stay_in_the_text() {
        let text = "a😀語";
        let bytes = [0, 1, 1, 5, 8, 8];
        for (utf16, byte) in bytes.into_iter().enumerate() {
            assert_eq!(byte_at(text, utf16), byte, "offset {utf16}");
        }
        assert_eq!(utf16_at(text, 5), 3);
        assert_eq!(utf16_at(text, text.len()), 4);
        assert_eq!(byte_at("", 3), 0);
    }

    #[test]
    fn preedit_tracks_the_selection_and_ends_when_empty() {
        let mut ime = Composition::default();
        assert_eq!(ime.selection(), 0..0);
        ime.mark(ONE, "😀にほん", Some(2..4));
        assert_eq!(ime.marked.as_ref().unwrap().selection, Some(4..10));
        assert_eq!(ime.selection(), 2..4);
        ime.mark(ONE, "に", None);
        assert_eq!(ime.selection(), 1..1);
        #[allow(clippy::reversed_empty_ranges)]
        ime.mark(ONE, "にほ", Some(9..1));
        assert_eq!(ime.selection(), 2..2);
        ime.mark(ONE, "a\n\u{85}b", Some(3..4));
        assert_eq!(text(&ime), Some("a  b"));
        assert_eq!(ime.selection(), 3..4);
        ime.mark(ONE, "", Some(0..0));
        assert!(ime.marked.is_none());
    }

    #[test]
    fn commit_then_delete_types_once() {
        // text-input-v3: a commit, then `done` without a preedit deletes what is still marked.
        let mut ime = Composition::default();
        ime.mark(ONE, "nihao", Some(5..5));
        assert_eq!(ime.commit(Some(ONE), "你好"), Some((ONE, "你好".into())));
        assert!(ime.marked.is_none());
        assert_eq!(ime.commit(Some(ONE), ""), None);
        // Some input methods commit without a preedit.
        assert_eq!(ime.commit(Some(ONE), "你"), Some((ONE, "你".into())));
        // Deleting a preedit sends nothing.
        ime.mark(ONE, "ni", None);
        assert_eq!(ime.commit(Some(ONE), ""), None);
        assert!(ime.marked.is_none());
    }

    #[test]
    fn commit_does_not_follow_the_focus() {
        let mut ime = Composition::default();
        for owner in [None, Some(TWO), Some(Owner::Menu(Menu::Commands))] {
            ime.mark(ONE, "ni", None);
            assert_eq!(ime.commit(owner, "你"), None);
            assert!(ime.marked.is_none());
        }
    }

    #[test]
    fn focus_change_resets_the_input_method_once() {
        let mut ime = Composition::default();
        assert!(!ime.settle(Some(ONE)));
        ime.mark(ONE, "ni", None);
        assert!(!ime.settle(Some(ONE)));
        assert_eq!(text(&ime), Some("ni"));
        assert!(!ime.refuse.get());
        assert!(ime.settle(Some(TWO)));
        assert!(ime.marked.is_none());
        // More draws before the next frame do not end the refusal.
        assert!(!ime.settle(Some(TWO)));
        assert!(!ime.settle(Some(TWO)));
        assert!(ime.refuse.get());
    }

    #[test]
    fn dead_key_accent_lasts_until_the_composed_key() {
        let mut ime = Composition::default();
        ime.mark(ONE, "´", None);
        assert!(!ime.key_down(&key("dead_acute", None)));
        assert_eq!(text(&ime), Some("´"));
        assert!(ime.key_down(&key("eacute", Some("é"))));
        assert!(!ime.key_down(&key("a", Some("a"))));
        assert!(ime.marked.is_none());
    }

    #[test]
    fn composition_outlives_a_shortcut_that_has_text() {
        let mut ime = Composition::default();
        ime.mark(ONE, "ni", None);
        let mut alt_2 = key("2", Some("2"));
        alt_2.modifiers.alt = true;
        assert!(!ime.key_down(&alt_2));
        assert_eq!(text(&ime), Some("ni"));
        assert_eq!(ime.commit(Some(TWO), "你"), None);
    }

    #[test]
    fn only_the_visible_input_takes_text() {
        let lift = Mode::Lift(3, Rect::default());
        assert_eq!(
            route(None, None, Mode::Tabs, false, 3),
            Some(Owner::Terminal(3))
        );
        assert_eq!(route(None, None, lift, false, 3), Some(Owner::Terminal(3)));
        assert_eq!(route(None, None, Mode::Grid(3), false, 3), None);
        assert_eq!(route(None, None, Mode::Tabs, true, 3), None);
        let find = Some(Menu::Find(3));
        assert_eq!(
            route(find, find, Mode::Grid(3), false, 3),
            Some(Owner::Menu(Menu::Find(3)))
        );
        // A confirmation has no text field, nor does a menu that was not drawn yet.
        assert_eq!(route(Some(Menu::Quit), None, Mode::Tabs, false, 3), None);
        assert_eq!(route(Some(Menu::Quit), find, Mode::Tabs, false, 3), None);
        // A field of a closed menu is forgotten.
        assert_eq!(
            route(None, find, Mode::Tabs, false, 3),
            Some(Owner::Terminal(3))
        );
    }

    #[test]
    fn committed_text_cannot_act_as_other_keys() {
        assert_eq!(typed("你\x1b[A\u{9b}好\x03"), "你[A好");
        assert_eq!(typed("a\r\nb\nc\td"), "a\rb\rc\td");
    }

    #[test]
    fn preedit_stays_visible() {
        assert_eq!(place(50., 10., 110., 30., 30.), 50.);
        assert_eq!(place(100., 10., 110., 30., 30.), 80.);
        assert_eq!(place(100., 10., 110., 100., 0.), 10.);
        assert_eq!(place(100., 10., 110., 160., 20.), 10.);
        assert_eq!(place(100., 10., 110., 160., 160.), -50.);
    }
}
