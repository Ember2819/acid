//! Keyboard copy mode: walk the scrollback, select and copy without the mouse.
//!
//! This is a thin layer over Alacritty's vi mode, which already knows about wrapped lines, wide
//! characters and scrolling. It adds the keys, and what a mode that stays open while a program
//! keeps printing needs:
//!
//! - The view holds still. Alacritty pins a view that is scrolled back, but one at the bottom
//!   follows the output. [`CopyMode::sync`] turns the latter into the former.
//! - The view and the cursor stay inside the grid when the screen, the history limit or the size
//!   changes. Alacritty does not check, and may panic when it draws or moves a cursor outside.
//!
//! Nothing here writes to the PTY or the clipboard. Every method expects the terminal lock to be
//! held by the caller, and none of them blocks.
//!
//! While the mode is active, call [`CopyMode::sync`] under the *same* lock as each
//! `renderable_content`, and make other changes to the view or selection through
//! [`CopyMode::apply`].
use std::time::{Duration, Instant};

use alacritty_terminal::{
    Term,
    event::EventListener,
    grid::{Dimensions, Scroll},
    index::{Boundary, Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{TermMode, cell::Flags},
    vi_mode::ViMotion,
};
use gpui::Keystroke;

/// What a key did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The mode goes on, and the screen may look different.
    Handled,
    /// Not a key of this mode. Window shortcuts may use it, but the PTY must not see it.
    Unhandled,
    /// The mode ended and the terminal is back to normal. Holds the text to copy, if any.
    Exit(Option<String>),
}

/// What to show about the mode. Cheap, and needs no lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub selecting: Option<SelectionType>,
    /// Lines between the view and the bottom, out of `history`.
    pub offset: usize,
    pub history: usize,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self.selecting {
            None => "Copy mode",
            Some(SelectionType::Lines) => "Copy lines",
            Some(SelectionType::Block) => "Copy block",
            Some(SelectionType::Simple | SelectionType::Semantic) => "Copy text",
        }
    }

    pub fn hint(self) -> &'static str {
        match self.selecting {
            None => "V select · Shift V lines · Ctrl V block · Esc cancel",
            Some(_) => "Y copy · Esc cancel",
        }
    }
}

/// An active copy mode. It belongs to one terminal, not to a view of it: the cursor and the
/// selection live in the [`Term`], which several windows may show.
#[derive(Debug)]
pub struct CopyMode {
    selecting: Option<SelectionType>,
    cursor: Point,
    /// The first line of `Term::selection`, which moves along with the text.
    mark: i32,
    offset: usize,
    history: usize,
    alternate: bool,
    /// `g` was pressed, and waits for another.
    prefix: bool,
}

impl CopyMode {
    /// Start at the visible selection, such as a search result, or else at the terminal's cursor.
    pub fn enter<T: EventListener>(term: &mut Term<T>) -> Self {
        let range = term.selection.take().and_then(|s| s.to_range(term));
        let mut mode = Self::start(term);
        if let Some(range) = range
            && in_view(term, range.start.line)
        {
            term.vi_mode_cursor.point = range.start;
            mode.settle(term);
        }
        mode
    }

    fn start<T: EventListener>(term: &mut Term<T>) -> Self {
        if term.mode().contains(TermMode::VI) {
            term.toggle_vi_mode();
        }
        term.toggle_vi_mode();
        clamp_view(term);
        let mut mode = Self {
            selecting: None,
            cursor: Point::default(),
            mark: 0,
            offset: 0,
            history: 0,
            alternate: term.mode().contains(TermMode::ALT_SCREEN),
            prefix: false,
        };
        mode.settle(term);
        mode
    }

    /// End the mode without copying, for example because the user pasted.
    pub fn leave<T: EventListener>(self, term: &mut Term<T>) {
        end(term);
    }

    pub fn status(&self) -> Status {
        Status {
            selecting: self.selecting,
            offset: self.offset,
            history: self.history,
        }
    }

    /// Handle a key press. `repeat` says that the key is being held down, see [`Repeats`].
    ///
    /// Drop the mode after [`Outcome::Exit`].
    pub fn key<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        k: &Keystroke,
        repeat: bool,
    ) -> Outcome {
        self.sync(term);
        let prefix = std::mem::take(&mut self.prefix);
        let Some(command) = command(k) else {
            return Outcome::Unhandled;
        };
        let rows = term.screen_lines() as i32;
        match command {
            Command::Move(motion) => term.vi_motion(motion),
            Command::Middle => term.vi_motion(ViMotion::Middle),
            Command::Page(up) => page(term, if up { 1 } else { -1 } * (rows - 2).max(1)),
            Command::HalfPage(up) => page(term, if up { 1 } else { -1 } * (rows / 2).max(1)),
            Command::Prefix if !prefix => self.prefix = true,
            Command::Prefix | Command::Top => {
                term.vi_goto_point(Point::new(term.topmost_line(), Column(0)));
            }
            Command::Bottom => {
                term.scroll_display(Scroll::Bottom);
                // The rest of the screen is empty until a new shell has filled it.
                let line = (0..rows)
                    .rev()
                    .map(Line)
                    .find(|line| !term.grid()[*line].is_clear())
                    .unwrap_or(term.bottommost_line());
                term.vi_goto_point(Point::new(line, Column(0)));
            }
            // Holding these would undo them, or act on whatever comes after the mode.
            Command::Select(_) | Command::Copy | Command::Cancel if repeat => {}
            Command::Select(kind) => self.toggle(term, kind),
            Command::Copy => {
                let text = self.selecting.and_then(|_| text(term));
                end(term);
                return Outcome::Exit(text.filter(|text| !text.is_empty()));
            }
            Command::Cancel => {
                end(term);
                return Outcome::Exit(None);
            }
        }
        self.settle(term);
        Outcome::Handled
    }

    /// Start selecting, change the kind of selection, or stop if it is this kind already.
    fn toggle<T>(&mut self, term: &mut Term<T>, kind: SelectionType) {
        if self.selecting == Some(kind) {
            self.selecting = None;
            return;
        }
        let point = term.vi_mode_cursor.point;
        let mut selection = match term.selection.take() {
            Some(selection) if self.selecting.is_some() => selection,
            _ => Selection::new(kind, point, Side::Left),
        };
        selection.ty = kind;
        selection.include_all();
        term.selection = Some(selection);
        self.selecting = Some(kind);
    }

    /// Catch up with what the program printed, and with resizes and changed options.
    ///
    /// The mode survives everything, since the user would otherwise continue typing into the
    /// shell. If the selected text is gone, only the selection ends.
    pub fn sync<T: EventListener>(&mut self, term: &mut Term<T>) {
        let alternate = term.mode().contains(TermMode::ALT_SCREEN);
        if alternate != self.alternate || !term.mode().contains(TermMode::VI) {
            term.selection = None;
            *self = Self::start(term);
            return;
        }
        // Scrolling the view retargets a selection, so keep it out of the way.
        let selection = term.selection.take();
        clamp_view(term);
        let pushed = selection
            .as_ref()
            .map(|s| self.mark.saturating_sub(first_line(s)));
        if let Some(pushed @ 1..) = pushed
            && self.offset == 0
            && term.grid().display_offset() == 0
        {
            term.scroll_display(Scroll::Delta(pushed));
            let line = Line(self.cursor.line.0.saturating_sub(pushed));
            goto(term, Point::new(line, self.cursor.column));
        }
        term.selection =
            selection.filter(|s| self.selecting.is_some() && s.to_range(term).is_some());
        if term.selection.is_none() {
            self.selecting = None;
        }
        self.settle(term);
    }

    /// Scroll, search or select by other means than this mode's keys. A new selection becomes the
    /// mode's own, with the cursor at its end.
    pub fn apply<T: EventListener, R>(
        &mut self,
        term: &mut Term<T>,
        change: impl FnOnce(&mut Term<T>) -> R,
    ) -> R {
        self.sync(term);
        let result = change(term);
        let range = term.selection.as_ref().and_then(|s| s.to_range(term));
        self.selecting = range.and(term.selection.as_ref()).map(|s| s.ty);
        if let Some(range) = range
            && !range.contains(term.vi_mode_cursor.point)
        {
            goto(term, range.end);
        }
        self.settle(term);
        result
    }

    /// Restore the invariants that the next motion, drawing and `sync` rely on.
    fn settle<T>(&mut self, term: &mut Term<T>) {
        let last = term.last_column();
        let bottom = term.bottommost_line();

        let offset = term.grid().display_offset();
        let top = Line(-(offset as i32));
        let point = &mut term.vi_mode_cursor.point;
        point.line = point.line.clamp(top, top + bottom.0);
        point.column = point.column.min(last);
        self.cursor = *point;
        self.offset = offset;
        self.history = term.history_size();

        if self.selecting.is_none() {
            // An empty selection is invisible, but still moves with the text. That is the only
            // exact count of lines pushed into the history once it is full. In the line above the
            // screen it is out of reach of programs that redraw or scroll a part of the screen.
            let above = Point::new(Line(-1), Column(0));
            term.selection = Some(Selection::new(SelectionType::Simple, above, Side::Left));
        }
        self.mark = term.selection.as_ref().map_or(0, first_line);
    }
}

fn end<T: EventListener>(term: &mut Term<T>) {
    term.selection = None;
    if term.mode().contains(TermMode::VI) {
        term.toggle_vi_mode();
    }
    term.scroll_display(Scroll::Bottom);
}

/// Alacritty lets a view that is scrolled back drift when a program scrolls only the lower part of
/// the screen, even past the top of the history.
fn clamp_view<T: EventListener>(term: &mut Term<T>) {
    term.scroll_display(Scroll::Delta(0));
}

fn in_view<T>(term: &Term<T>, line: Line) -> bool {
    let row = line.0 + term.grid().display_offset() as i32;
    (0..term.screen_lines() as i32).contains(&row)
}

/// Like `vi_goto_point`, for points that may be outside of the grid.
fn goto<T: EventListener>(term: &mut Term<T>, mut point: Point) {
    point.line = point.line.grid_clamp(term, Boundary::Grid);
    point.column = point.column.min(term.last_column());
    term.vi_goto_point(point);
}

/// Move the view and the cursor up by a number of lines, or down if it is negative.
fn page<T: EventListener>(term: &mut Term<T>, lines: i32) {
    let mut point = term.vi_mode_cursor.point;
    point.line -= lines;
    term.scroll_display(Scroll::Delta(lines));
    goto(term, point);
}

/// The first line of a selection, which has no accessor. The line may be long gone from the grid.
fn first_line(selection: &Selection) -> i32 {
    let (mut low, mut high) = (i64::from(i32::MIN), i64::from(i32::MAX));
    while low < high {
        let middle = (low + high) >> 1;
        if selection.intersects_range(..=Line(middle as i32)) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low as i32
}

/// The selected text.
///
/// Unlike `Term::selection_to_string`, a block that ends at the blank cell left by a wide character
/// that did not fit does not include that character, which is outside of the block.
fn text<T>(term: &Term<T>) -> Option<String> {
    let selection = term.selection.as_ref()?;
    let range = selection.to_range(term)?;
    let last = term.last_column();
    let blank = |line: Line, column: Column| {
        column == last
            && term.grid()[line][last]
                .flags
                .contains(Flags::LEADING_WIDE_CHAR_SPACER)
    };
    if range.is_block {
        let rows: Vec<_> = (range.start.line.0..=range.end.line.0)
            .map(|line| {
                let line = Line(line);
                let end = range.end.column - usize::from(blank(line, range.end.column));
                let start = Point::new(line, range.start.column);
                let row = term.bounds_to_string(start, Point::new(line, end));
                row.trim_end().to_owned()
            })
            .collect();
        return Some(rows.join("\n"));
    }
    let mut text = term.bounds_to_string(range.start, range.end);
    if selection.ty == SelectionType::Lines {
        text.push('\n');
    }
    Some(text)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Move(ViMotion),
    Middle,
    /// Up if true.
    Page(bool),
    HalfPage(bool),
    Prefix,
    Top,
    Bottom,
    Select(SelectionType),
    Copy,
    Cancel,
}

fn command(k: &Keystroke) -> Option<Command> {
    use Command::*;
    let m = k.modifiers;
    if m.alt || m.platform {
        return None;
    }
    // Letters are named in lower case, except those which arrive through an input method.
    let shift = m.shift || matches!(k.key.as_bytes(), [b'A'..=b'Z']);
    let key = k.key.to_ascii_lowercase();
    if m.control {
        return Some(match key.as_str() {
            _ if shift => return None,
            "c" => Cancel,
            "v" => Select(SelectionType::Block),
            "b" => Page(true),
            "f" => Page(false),
            "u" => HalfPage(true),
            "d" => HalfPage(false),
            "left" => Move(ViMotion::SemanticLeft),
            "right" => Move(ViMotion::SemanticRight),
            "home" => Top,
            "end" => Bottom,
            _ => return None,
        });
    }
    let letter = matches!(key.as_bytes(), [b'a'..=b'z']);
    Some(match key.as_str() {
        "g" if shift => Bottom,
        "h" if shift => Move(ViMotion::High),
        "m" if shift => Middle,
        "l" if shift => Move(ViMotion::Low),
        "w" if shift => Move(ViMotion::WordRight),
        "b" if shift => Move(ViMotion::WordLeft),
        "e" if shift => Move(ViMotion::WordRightEnd),
        "v" if shift => Select(SelectionType::Lines),
        _ if shift && letter => return None,
        "left" | "h" => Move(ViMotion::Left),
        "down" | "j" => Move(ViMotion::Down),
        "up" | "k" => Move(ViMotion::Up),
        "right" | "l" => Move(ViMotion::Right),
        "w" => Move(ViMotion::SemanticRight),
        "b" => Move(ViMotion::SemanticLeft),
        "e" => Move(ViMotion::SemanticRightEnd),
        "home" | "0" => Move(ViMotion::First),
        "^" => Move(ViMotion::FirstOccupied),
        "end" | "$" => Move(ViMotion::Last),
        "{" => Move(ViMotion::ParagraphUp),
        "}" => Move(ViMotion::ParagraphDown),
        "%" => Move(ViMotion::Bracket),
        "pageup" => Page(true),
        "pagedown" => Page(false),
        "g" => Prefix,
        "v" | "space" | " " => Select(SelectionType::Simple),
        "y" | "enter" | "return" => Copy,
        "escape" | "q" => Cancel,
        _ => return None,
    })
}

/// X11 repeats a held key as a release and a press at the same moment. No finger is this fast.
const BOUNCE: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    New,
    Repeat,
    /// A repeat of the key that ended the mode. Without this, holding `y` would type into the
    /// shell once the text was copied.
    Muted,
}

/// Tells new key presses from repeats, which GPUI only does on Wayland.
///
/// Unlike [`CopyMode`] this belongs to a window. It needs to see every key, in any mode.
#[derive(Debug, Default)]
pub struct Repeats {
    key: String,
    released: Option<Instant>,
    muted: bool,
}

impl Repeats {
    pub fn down(&mut self, key: &str, held: bool, now: Instant) -> Press {
        let released = self.released.take();
        let bounced = released.is_some_and(|at| now.saturating_duration_since(at) < BOUNCE);
        if self.key == key && (held || bounced) {
            return if self.muted {
                Press::Muted
            } else {
                Press::Repeat
            };
        }
        self.muted = false;
        key.clone_into(&mut self.key);
        Press::New
    }

    pub fn up(&mut self, key: &str, now: Instant) {
        if self.key == key {
            self.released = Some(now);
        }
    }

    /// Ignore the current key until it is pressed anew. Call this on [`Outcome::Exit`].
    pub fn mute(&mut self) {
        self.muted = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        event::Event,
        term::{Config, test::TermSize},
        vte::ansi::Processor,
    };
    use std::{cell::Cell, rc::Rc};

    /// Counts what the terminal wants written to its PTY.
    #[derive(Clone, Default)]
    struct Listener(Rc<Cell<usize>>);

    impl EventListener for Listener {
        fn send_event(&self, event: Event) {
            if matches!(event, Event::PtyWrite(_)) {
                self.0.set(self.0.get() + 1);
            }
        }
    }

    struct Test {
        term: Term<Listener>,
        parser: Processor,
        mode: Option<CopyMode>,
        writes: Listener,
    }

    fn config(history: usize) -> Config {
        Config {
            scrolling_history: history,
            kitty_keyboard: true,
            ..Config::default()
        }
    }

    impl Test {
        fn new(columns: usize, rows: usize, history: usize, output: &str) -> Self {
            let writes = Listener::default();
            let size = TermSize::new(columns, rows);
            let mut test = Self {
                term: Term::new(config(history), &size, writes.clone()),
                parser: Processor::new(),
                mode: None,
                writes,
            };
            test.print(output);
            test
        }

        /// `lines` numbered lines and a prompt.
        fn numbered(rows: usize, history: usize, lines: usize) -> Self {
            let mut test = Self::new(20, rows, history, "");
            test.count(0..lines);
            test.print("$ ");
            test
        }

        fn count(&mut self, lines: std::ops::Range<usize>) {
            for i in lines {
                self.print(&format!("line {i}\r\n"));
            }
        }

        fn print(&mut self, output: &str) {
            self.parser.advance(&mut self.term, output.as_bytes());
        }

        fn enter(mut self) -> Self {
            self.mode = Some(CopyMode::enter(&mut self.term));
            self.check();
            self
        }

        fn sync(&mut self) {
            self.mode.as_mut().unwrap().sync(&mut self.term);
            self.check();
        }

        fn press(&mut self, key: &'static str) -> Outcome {
            let k = Keystroke::parse(key).unwrap();
            let outcome = self.mode.as_mut().unwrap().key(&mut self.term, &k, false);
            if let Outcome::Exit(_) = outcome {
                self.mode = None;
                assert!(!self.term.mode().contains(TermMode::VI));
                assert!(self.term.selection.is_none());
                assert_eq!(self.term.grid().display_offset(), 0);
            } else {
                self.check();
            }
            outcome
        }

        fn keys(&mut self, keys: &'static str) -> &mut Self {
            for key in keys.split_whitespace() {
                assert_eq!(self.press(key), Outcome::Handled, "{key}");
            }
            self
        }

        fn copy(&mut self) -> Option<String> {
            match self.press("y") {
                Outcome::Exit(text) => text,
                other => panic!("{other:?}"),
            }
        }

        /// The cursor as line and column, after drawing the way the application does.
        fn check(&self) -> (i32, usize) {
            let content = self.term.renderable_content();
            assert_eq!(
                content.display_iter.count(),
                self.term.columns() * self.term.screen_lines()
            );
            let point = self.term.vi_mode_cursor.point;
            assert!(in_view(&self.term, point.line), "{point:?}");
            (point.line.0, point.column.0)
        }

        fn row(&self, line: i32) -> String {
            let line = Line(line);
            self.term
                .bounds_to_string(
                    Point::new(line, Column(0)),
                    Point::new(line, self.term.last_column()),
                )
                .trim_end()
                .to_owned()
        }

        fn at_cursor(&self) -> String {
            self.row(self.check().0)
        }

        fn view(&self) -> Vec<String> {
            let offset = self.term.grid().display_offset() as i32;
            (0..self.term.screen_lines() as i32)
                .map(|row| self.row(row - offset))
                .collect()
        }

        fn status(&self) -> Status {
            self.mode.as_ref().unwrap().status()
        }
    }

    #[test]
    fn moves_by_cell_word_and_line() {
        let mut t = Test::new(20, 4, 10, "one two.rs  three\r\n  four\r\n").enter();
        assert_eq!(t.check(), (2, 0));
        for (keys, at) in [
            ("k k", (0, 0)),
            ("l right", (0, 2)),
            ("h left", (0, 0)),
            ("j down", (2, 0)),
            ("up up", (0, 0)),
            ("w", (0, 4)),
            ("shift-w", (0, 12)),
            ("b", (0, 4)),
            ("e", (0, 9)),
            ("$", (0, 16)),
            ("shift-b shift-b", (0, 4)),
            ("shift-e", (0, 9)),
            ("0", (0, 0)),
            ("end", (0, 16)),
            ("home", (0, 0)),
            ("ctrl-right", (0, 4)),
            ("ctrl-left", (0, 0)),
            ("j ^", (1, 2)),
        ] {
            assert_eq!(t.keys(keys).check(), at, "{keys}");
        }
    }

    #[test]
    fn walks_the_scrollback() {
        let mut t = Test::numbered(10, 1000, 100).enter();
        assert_eq!(t.at_cursor(), "$");
        assert_eq!(t.keys("g").at_cursor(), "$");
        assert_eq!(t.keys("g").at_cursor(), "line 0");
        let status = t.status();
        assert_eq!((status.offset, status.history), (91, 91));
        assert_eq!(t.keys("pagedown").at_cursor(), "line 8");
        assert_eq!(t.keys("ctrl-f").at_cursor(), "line 16");
        assert_eq!(t.keys("pageup").at_cursor(), "line 8");
        assert_eq!(t.keys("ctrl-d").at_cursor(), "line 13");
        assert_eq!(t.keys("ctrl-u").at_cursor(), "line 8");
        assert_eq!(t.view()[0], "line 8");
        assert_eq!(t.keys("shift-l").at_cursor(), "line 17");
        assert_eq!(t.keys("shift-m").at_cursor(), "line 12");
        assert_eq!(t.keys("shift-h").at_cursor(), "line 8");
        // Moving past the edge scrolls by one line.
        assert_eq!(t.keys("k").view()[0], "line 7");
        assert_eq!(t.keys("shift-g").at_cursor(), "$");
        assert_eq!(t.status().offset, 0);
        assert_eq!(t.keys("ctrl-home").at_cursor(), "line 0");
        assert_eq!(t.keys("pageup").at_cursor(), "line 0");
        assert_eq!(t.keys("ctrl-end pagedown").at_cursor(), "$");
        // Another key in between is not `gg`.
        assert_eq!(t.keys("g h g").at_cursor(), "$");
        assert_eq!(t.press("escape"), Outcome::Exit(None));
    }

    #[test]
    fn bottom_skips_the_unused_screen() {
        let mut t = Test::new(20, 10, 10, "one\r\ntwo").enter();
        t.keys("g g");
        assert_eq!(t.keys("shift-g").check(), (1, 0));
        let mut t = Test::new(20, 10, 10, "").enter();
        assert_eq!(t.keys("shift-g").check(), (9, 0));
    }

    #[test]
    fn selects_text_lines_and_blocks() {
        let screen = "one two\r\nthree four\r\nfive";
        let mut t = Test::new(20, 4, 10, screen).enter();
        t.keys("g g w v");
        assert_eq!(t.status().selecting, Some(SelectionType::Simple));
        assert_eq!(t.keys("j").copy().unwrap(), "two\nthree");

        // Backwards, including the cell where it started.
        let mut t = Test::new(20, 4, 10, screen).enter();
        t.keys("g g j $ space b");
        assert_eq!(t.press("enter"), Outcome::Exit(Some("four".into())));

        let mut t = Test::new(20, 4, 10, screen).enter();
        t.keys("g g w shift-v j");
        assert_eq!(t.status().selecting, Some(SelectionType::Lines));
        assert_eq!(t.copy().unwrap(), "one two\nthree four\n");

        let mut t = Test::new(20, 4, 10, screen).enter();
        t.keys("g g l ctrl-v j j l");
        assert_eq!(t.status().selecting, Some(SelectionType::Block));
        assert_eq!(t.copy().unwrap(), "ne\nhr\niv");

        // A single cell counts.
        let mut t = Test::new(20, 4, 10, screen).enter();
        assert_eq!(t.keys("g g v").copy().unwrap(), "o");
    }

    #[test]
    fn selection_changes_kind_and_stops() {
        let screen = "abcd\r\nefgh";
        let mut t = Test::new(20, 4, 10, screen).enter();
        // The anchor stays when the kind changes, whichever side the cursor is on.
        t.keys("g g l l v j h ctrl-v");
        assert_eq!(t.copy().unwrap(), "bc\nfg");
        let mut t = Test::new(20, 4, 10, screen).enter();
        t.keys("g g l ctrl-v j l v");
        assert_eq!(t.copy().unwrap(), "bcd\nefg");

        let mut t = Test::new(20, 4, 10, screen).enter();
        t.keys("g g v l v");
        assert_eq!(t.status().selecting, None);
        assert!(t.term.renderable_content().selection.is_none());
        t.keys("j v");
        assert_eq!(t.copy().unwrap(), "f", "starts anew at the cursor");
        let mut t = Test::new(20, 4, 10, screen).enter();
        assert_eq!(t.copy(), None);
    }

    #[test]
    fn replaced_wide_character() {
        let mut t = Test::new(4, 3, 10, "abc汉\r\x1b[Kx").enter();
        t.keys("g g v l l l");
        assert_eq!(t.copy().unwrap(), "abc");
    }

    #[test]
    fn wrapped_and_wide_text() {
        let mut t = Test::new(5, 4, 10, "abcdefgh\r\n汉字x").enter();
        t.keys("g g shift-v");
        assert_eq!(t.copy().unwrap(), "abcdefgh\n");
        let mut t = Test::new(5, 4, 10, "abcdefgh\r\n汉字x").enter();
        t.keys("g g j j v l");
        assert_eq!(t.copy().unwrap(), "汉字");
    }

    #[test]
    fn wide_character_that_did_not_fit() {
        // The last column of the first line is blank, and the line above does not exist.
        for (keys, copied) in [
            ("g g v l l l", "abc汉"),
            ("g g ctrl-v l l l", "abc"),
            ("g g l l l ctrl-v", ""),
        ] {
            let mut t = Test::new(4, 3, 10, "abc汉").enter();
            t.keys(keys);
            assert_eq!(t.copy().unwrap_or_default(), copied, "{keys}");
        }
    }

    #[test]
    fn output_does_not_move_the_view() {
        for history in [1000, 95] {
            let mut t = Test::numbered(10, history, 100).enter();
            t.keys("k k");
            let (view, line) = (t.view(), t.at_cursor());
            // From the bottom, then scrolled back, and in the end with a full history.
            for lines in [100..103, 103..104, 104..160] {
                t.print("\r");
                t.count(lines);
                t.sync();
                assert_eq!(t.view()[..9], view[..9]);
                assert_eq!(t.at_cursor(), line);
            }
            assert_eq!(t.status().offset, 60);
            // Following is only a key away.
            assert_eq!(t.keys("shift-g").at_cursor(), "line 159");
        }
    }

    #[test]
    fn output_does_not_change_the_selection() {
        for keys in ["k k k v j", "k k v k"] {
            let mut t = Test::numbered(10, 1000, 100).enter();
            t.keys(keys);
            let before = text(&t.term).unwrap();
            t.print("\r");
            t.count(100..150);
            assert_eq!(text(&t.term).unwrap(), before);
            // The next key continues from the same place.
            t.keys("l");
            assert_eq!(t.status().offset, 50);
            t.keys("h");
            assert_eq!(text(&t.term).unwrap(), before);
            t.print("more\r\n");
            assert_eq!(t.copy().unwrap(), before);
        }
    }

    #[test]
    fn text_beyond_the_history_is_let_go() {
        let mut t = Test::numbered(5, 20, 30).enter();
        t.keys("k v h");
        t.count(100..500);
        t.sync();
        assert_eq!(t.status().selecting, None);
        assert_eq!(t.at_cursor(), t.row(-20));
        assert_eq!(t.copy(), None);
    }

    #[test]
    fn redrawing_part_of_the_screen_is_not_scrolling() {
        let mut t = Test::numbered(10, 100, 50).enter();
        t.keys("k k k");
        // Clear the first line, then scroll below it and repaint the last one.
        t.print("\x1b[H\x1b[2Kstatus\x1b[2;9r\x1b[9H\n\n\n\x1b[r\x1b[10Hbar");
        t.sync();
        assert_eq!(t.status().offset, 0);
        assert_eq!(t.view()[0], "status");
        // The program overwrote what was selected.
        t.keys("shift-h v");
        t.print("\x1b[H\x1b[2Kchanged");
        t.sync();
        assert_eq!(t.status().selecting, None);
        assert_eq!(t.view()[0], "changed");
    }

    #[test]
    fn scrolling_part_of_the_screen_does_not_leave_the_history() {
        let mut t = Test::numbered(10, 100, 50).enter();
        t.keys("g g");
        t.print("\x1b[2;9r\x1b[9H\n\n\n");
        t.sync();
        assert_eq!(t.status().offset, t.status().history);
        assert_eq!(t.at_cursor(), "line 0");
    }

    #[test]
    fn stays_active_across_screens_clearing_and_reset() {
        for output in [
            "\x1b[?1049h",
            "\x1b[?1049hvim\x1b[?1049l",
            "\x1b[H\x1b[2J",
            "\x1b[H\x1b[2J\x1b[3J",
            "\x1b[3J",
            "\x1bc",
        ] {
            for keys in ["g g v j j", "g g", "k v h", ""] {
                let mut t = Test::numbered(10, 100, 100).enter();
                t.keys(keys);
                t.print(output);
                t.sync();
                assert!(t.term.mode().contains(TermMode::VI), "{output:?}");
                t.keys("k j w b $ 0 shift-h shift-m shift-l pageup pagedown g g v shift-g");
                assert!(matches!(t.press("y"), Outcome::Exit(_)));
            }
        }
        // Drawing for another screen would otherwise use a line that it does not have.
        let mut t = Test::numbered(10, 100, 100).enter();
        t.keys("g g v");
        t.print("\x1b[?1049h\x1b[Heditor");
        t.sync();
        assert_eq!((t.status().selecting, t.status().history), (None, 0));
        assert_eq!(t.keys("0 v e").copy().unwrap(), "editor");
    }

    #[test]
    fn survives_resizing_and_less_history() {
        for (columns, rows) in [(20, 4), (20, 20), (7, 10), (2, 1), (60, 30)] {
            for keys in ["g g", "g g v j j", "k k", "k k v k", "pageup shift-v"] {
                let mut t = Test::numbered(10, 100, 60).enter();
                t.keys(keys);
                t.term.resize(TermSize::new(columns, rows));
                t.sync();
                t.keys("k j l h shift-m $ 0 pageup pagedown g g w shift-g");
            }
        }
        // Only the height changed, so the cursor and the selection stay where they were.
        for (rows, keys) in [(4, "k k v k"), (20, "k k v k"), (4, "g g j v j")] {
            let mut t = Test::numbered(10, 100, 60).enter();
            t.keys(keys);
            let (line, selected) = (t.at_cursor(), text(&t.term));
            t.term.resize(TermSize::new(20, rows));
            t.sync();
            assert_eq!((t.at_cursor(), text(&t.term)), (line, selected));
        }
        let mut t = Test::numbered(10, 100, 60).enter();
        t.keys("g g v j");
        t.term.set_options(config(5));
        t.sync();
        assert_eq!((t.status().selecting, t.status().history), (None, 5));
    }

    #[test]
    fn line_wrapped_below_the_scrolling_region() {
        // The last line claims to continue below the screen.
        for wide in ["abcdef", "abc汉"] {
            for keys in [
                "$", "$ $", "$ l l", "0 0", "^ ^", "w w w", "shift-v", "e e e",
            ] {
                let mut t = Test::new(4, 4, 10, "\x1b[1;3r\x1b[4H").enter();
                t.print(wide);
                t.print("\r");
                t.sync();
                t.keys("shift-l").keys(keys);
                text(&t.term);
            }
        }
    }

    #[test]
    fn half_a_wide_character() {
        let output = "one\r\n汉x\r\x1b[P\r\ntwo\r\n";
        let mut t = Test::new(10, 3, 100, output).enter();
        t.keys("k k 0 h l b w");
        t.print(output);
        t.count(0..20);
        t.keys("shift-g b b b b g g w w w w w w");
        t.print(output);
        t.print("\x1b[A\x1b[A");
        t.keys("shift-g k k k 0");
    }

    #[test]
    fn mouse_wheel_and_search_go_through_apply() {
        let mut t = Test::numbered(10, 100, 60).enter();
        t.keys("k v");
        let mode = t.mode.as_mut().unwrap();
        mode.apply(&mut t.term, |term| term.scroll_display(Scroll::Delta(20)));
        assert_eq!(t.status().offset, 20);
        // The cursor is carried along at the edge of the view, and the selection with it.
        assert_eq!(t.at_cursor(), "line 40");
        let selected = text(&t.term).unwrap();
        assert!(selected.starts_with("ne 40\nline 41\n"), "{selected}");
        assert!(selected.ends_with("line 58\nlin"), "{selected}");

        // A search hit replaces the selection, and is ready to be copied or extended.
        let hit = |term: &mut Term<Listener>| {
            let line = Line(-31);
            term.scroll_to_point(Point::new(line, Column(0)));
            let mut s = Selection::new(
                SelectionType::Simple,
                Point::new(line, Column(0)),
                Side::Left,
            );
            s.update(Point::new(line, Column(3)), Side::Right);
            term.selection = Some(s);
        };
        t.mode.as_mut().unwrap().apply(&mut t.term, hit);
        assert_eq!(t.status().selecting, Some(SelectionType::Simple));
        assert_eq!(t.at_cursor(), "line 20");
        t.count(100..110);
        assert_eq!(text(&t.term).unwrap(), "line");
        assert_eq!(t.keys("e").copy().unwrap(), "line 20");

        // Closing the search clears its selection, and leaves the cursor there.
        let mut t = Test::numbered(10, 100, 60).enter();
        let mode = t.mode.as_mut().unwrap();
        mode.apply(&mut t.term, hit);
        mode.apply(&mut t.term, |term| term.selection = None);
        assert_eq!(t.status().selecting, None);
        assert_eq!(t.at_cursor(), "line 20");
    }

    #[test]
    fn starts_at_a_visible_selection() {
        let mut t = Test::numbered(10, 100, 60);
        t.term.scroll_display(Scroll::Delta(20));
        let mut s = Selection::new(
            SelectionType::Simple,
            Point::new(Line(-15), Column(5)),
            Side::Left,
        );
        s.update(Point::new(Line(-15), Column(6)), Side::Right);
        t.term.selection = Some(s);
        let t = t.enter();
        assert_eq!(t.check(), (-15, 5));
        assert_eq!(t.status().selecting, None);
        assert_eq!(t.status().offset, 20);

        // Otherwise at the terminal's cursor if it is in view, or else at the top.
        let mut t = Test::numbered(10, 100, 60);
        t.term.scroll_display(Scroll::Delta(20));
        assert_eq!(t.enter().check(), (-20, 0));
    }

    #[test]
    fn keys_that_are_not_ours() {
        let mut t = Test::numbered(10, 100, 60).enter();
        let before = t.check();
        for key in [
            "x",
            "i",
            "/",
            "tab",
            "backspace",
            "f1",
            "shift-j",
            "alt-h",
            "super-v",
            "ctrl-a",
            "ctrl-shift-c",
            "ctrl-shift-v",
            "ctrl-pageup",
            "ctrl-alt-left",
            "alt-1",
            "ctrl-enter",
        ] {
            assert_eq!(t.press(key), Outcome::Unhandled, "{key}");
        }
        assert_eq!(t.check(), before);
        for key in ["escape", "ctrl-c", "q", "enter", "y"] {
            let mut t = Test::numbered(10, 100, 60).enter();
            t.keys("pageup");
            assert_eq!(t.press(key), Outcome::Exit(None), "{key}");
        }
    }

    #[test]
    fn letters_from_an_input_method() {
        // GPUI passes these with the text as the key, and without modifiers.
        let mut t = Test::numbered(10, 100, 60).enter();
        t.keys("g g");
        let k = Keystroke {
            modifiers: Default::default(),
            key: "G".into(),
            key_char: Some("G".into()),
        };
        assert_eq!(command(&k), Some(Command::Bottom));
        t.mode.as_mut().unwrap().key(&mut t.term, &k, false);
        assert_eq!(t.at_cursor(), "$");
    }

    #[test]
    fn holding_a_key_repeats_only_motions() {
        let mut t = Test::numbered(10, 100, 60).enter();
        let mut hold = |key: &'static str| {
            let k = Keystroke::parse(key).unwrap();
            t.mode.as_mut().unwrap().key(&mut t.term, &k, true)
        };
        for key in ["enter", "y", "escape", "v", "ctrl-c", "k"] {
            assert_eq!(hold(key), Outcome::Handled);
        }
        assert_eq!(t.status().selecting, None);
        assert_eq!(t.at_cursor(), "line 59");
    }

    #[test]
    fn repeats_on_both_platforms() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut r = Repeats::default();
        // Wayland reports them.
        assert_eq!(r.down("y", false, at(0)), Press::New);
        assert_eq!(r.down("y", true, at(500)), Press::Repeat);
        r.mute();
        assert_eq!(r.down("y", true, at(540)), Press::Muted);
        assert_eq!(r.down("y", true, at(580)), Press::Muted);
        r.up("y", at(590));
        assert_eq!(r.down("y", false, at(690)), Press::New);
        assert_eq!(r.down("y", true, at(1190)), Press::Repeat);
        // X11 releases and presses the key.
        r.mute();
        for ms in [1230, 1270] {
            r.up("y", at(ms));
            assert_eq!(r.down("y", false, at(ms)), Press::Muted);
        }
        assert_eq!(r.down("x", false, at(1280)), Press::New);
        r.up("y", at(1290));
        assert_eq!(r.down("y", false, at(1291)), Press::New);
        // A lost release must not swallow what is typed later.
        r.mute();
        assert_eq!(r.down("y", false, at(5000)), Press::New);
    }

    #[test]
    fn writes_nothing() {
        let mut t = Test::numbered(10, 100, 60).enter();
        t.keys("pageup v k k shift-g ctrl-v w shift-v g g");
        assert!(t.copy().is_some());
        assert_eq!(t.writes.0.get(), 0);
    }

    #[test]
    fn viewing_does_not_change_the_grid() {
        let cells = |term: &Term<Listener>| -> Vec<_> {
            (term.topmost_line().0..=term.bottommost_line().0)
                .map(|line| term.grid()[Line(line)][..].to_vec())
                .collect()
        };
        for output in [
            "\x1b[1;3r\x1b[4Habc汉\r",
            "\x1b[1;3r\x1b[4Habcdef\r",
            "abcdefgh\x1b[2T",
            "abc汉\x1b[3T",
            "abcdefgh\x1b[H\x1b[3L",
            "汉x\r\x1b[P",
            "汉x\r\x1b[X",
            "ab汉\x1b[3G\x1b[X\x1b[4G",
        ] {
            for size in [(4, 4), (2, 4), (4, 2)] {
                let mut t = Test::new(4, 4, 10, "");
                t.print(output);
                t.term.resize(TermSize::new(size.0, size.1));
                let before = cells(&t.term);
                let mut t = t.enter();
                t.sync();
                t.keys("$ $ l l w e b h 0 0 ^ ^ shift-h shift-m shift-l v $ $ l shift-v j k ctrl-v h l shift-g");
                text(&t.term);
                assert!(t.press("escape") == Outcome::Exit(None));
                assert!(cells(&t.term) == before, "{output:?} {size:?}");
            }
        }
    }

    /// Any output, resize or option may come between any two keys.
    #[test]
    fn random_sessions() {
        const KEYS: &[&str] = &[
            "h", "j", "k", "l", "w", "b", "e", "shift-w", "shift-b", "shift-e", "0", "^", "$", "{",
            "}", "%", "g", "g", "shift-g", "shift-h", "shift-m", "shift-l", "pageup", "pagedown",
            "ctrl-u", "ctrl-d", "v", "shift-v", "ctrl-v",
        ];
        const OUTPUT: &[&str] = &[
            "\r\n",
            "\n\n\n\n",
            "word ",
            "(a [b] c)",
            "汉字汉字汉",
            "a long line that wraps",
            "\t",
            "\r",
            "\x1b[H",
            "\x1b[2J",
            "\x1b[3J",
            "\x1b[K",
            "\x1b[1K",
            "\x1b[J",
            "\x1b[1J",
            "\x1b[?1049h",
            "\x1b[?1049l",
            "\x1bc",
            "\x1b[2;3r",
            "\x1b[r",
            "\x1b[1;2r",
            "\x1bM",
            "\x1b[2L",
            "\x1b[2M",
            "\x1b[3S",
            "\x1b[3T",
            "\x1b[99;99H",
            "\x1b[3P",
            "\x1b[3@",
            "\x1b[?7l",
            "\x1b[?7h",
            "👩‍👩‍👧e\u{301}",
        ];
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut random = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 16) as usize % n
        };
        for _ in 0..400 {
            let history = [0, 3, 50][random(3)];
            let mut t = Test::new(2 + random(12), 1 + random(8), history, "").enter();
            for _ in 0..150 {
                match random(20) {
                    0 => {
                        let size = TermSize::new(2 + random(12), 1 + random(8));
                        t.term.resize(size);
                    }
                    1 => t.term.set_options(config([0, 3, 50][random(3)])),
                    2 => {
                        let by = Scroll::Delta(random(20) as i32 - 10);
                        let mode = t.mode.as_mut().unwrap();
                        mode.apply(&mut t.term, |term| term.scroll_display(by));
                    }
                    3..10 => t.print(OUTPUT[random(OUTPUT.len())]),
                    10 => t.sync(),
                    _ => {
                        t.keys(KEYS[random(KEYS.len())]);
                        text(&t.term);
                    }
                }
            }
            assert!(matches!(t.press("y"), Outcome::Exit(_)));
        }
    }
}
