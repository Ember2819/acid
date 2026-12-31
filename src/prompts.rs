//! Jump between shell prompts, and select the output of the last command.
//!
//! This relies on shells that mark their prompts with `OSC 133`. The marks belong to the rows of
//! the grid, so they move, reflow and disappear along with the text. Nothing is guessed from what
//! is on the screen: without marks, nothing happens.
//!
//! Every function expects the terminal lock to be held by the caller, and reads each row of the
//! history once at most. During copy mode, call them through `CopyMode::apply`.
use alacritty_terminal::{
    Term,
    event::EventListener,
    grid::{Dimensions, Scroll},
    index::{Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{TermMode, cell::Flags},
    vte::ansi::SemanticPrompt::{self, *},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Selected,
    /// The last command printed nothing that is still there.
    Empty,
    /// The shell does not mark its output, or the output was erased.
    Missing,
}

/// Go to the previous prompt (left) or the next one (right). Returns whether anything moved.
///
/// The prompt ends up in the first line of the view if there is enough below it. In vi mode the
/// cursor goes to the prompt, and an active selection extends to it.
pub fn jump<T: EventListener>(term: &mut Term<T>, direction: Direction) -> bool {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return false;
    }
    let vi = term.mode().contains(TermMode::VI);
    let offset = term.grid().display_offset();
    let from = if vi {
        term.vi_mode_cursor.point.line.0
    } else {
        -(offset as i32)
    };
    let prompt = |line| position(term, Line(line), PromptStart);
    let found = match direction {
        Direction::Left => (term.topmost_line().0..from)
            .rev()
            .filter_map(prompt)
            .find(|p| p.line < from),
        Direction::Right => (from..=term.bottommost_line().0)
            .filter_map(prompt)
            .find(|p| p.line > from),
    };
    match found {
        Some(point) => {
            term.scroll_display(Scroll::Delta(-point.line.0 - offset as i32));
            if vi {
                term.vi_goto_point(point);
            }
        }
        None if direction == Direction::Right && !vi => term.scroll_display(Scroll::Bottom),
        None => return false,
    }
    vi || term.grid().display_offset() != offset
}

/// Select what the last command printed, or has printed so far, and scroll to its start.
pub fn select_output<T: EventListener>(term: &mut Term<T>) -> Output {
    let Some((start, end)) = last_output(term) else {
        return Output::Missing;
    };
    let Some(last) = last_glyph(term, start, end) else {
        return Output::Empty;
    };
    term.scroll_to_point(last);
    term.scroll_to_point(start);
    let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
    selection.update(last, Side::Right);
    term.selection = Some(selection);
    Output::Selected
}

/// The start of the last command's output, and the position after its end.
fn last_output<T>(term: &Term<T>) -> Option<(Point, Point)> {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let running = term.command_running();
    let mut end = Point::new(term.bottommost_line() + 1, Column(0));
    let mut ended = false;
    // Anything below the cursor is left over from before the cursor was moved up.
    for line in (term.topmost_line().0..=term.grid().cursor.point.line.0).rev() {
        let marks = term.grid()[Line(line)].marks();
        if marks.is_empty() {
            continue;
        }
        // From the newest to the oldest. At the same position, the order is as listed here.
        let mut marks = [OutputStart, OutputEnd, PromptStart].map(|kind| (marks.get(kind), kind));
        marks.sort_by_key(|(column, _)| *column);
        for (column, kind) in marks.into_iter().rev() {
            let Some(column) = column else { continue };
            match kind {
                OutputStart => return Some((position(term, Line(line), kind)?, end)),
                // The start was erased. What comes before belongs to another command.
                _ if running => return None,
                OutputEnd if ended => return None,
                PromptStart if ended => {}
                PromptStart | OutputEnd => {
                    end = Point::new(Line(line), column);
                    ended = kind == OutputEnd;
                }
            }
        }
    }
    None
}

/// Where the text after a mark starts.
fn position<T>(term: &Term<T>, line: Line, kind: SemanticPrompt) -> Option<Point> {
    let column = term.grid()[line].marks().get(kind)?;
    Some(if column <= term.last_column() {
        Point::new(line, column)
    } else if line < term.bottommost_line() {
        Point::new(line + 1, Column(0))
    } else {
        Point::new(line, term.last_column())
    })
}

/// The last character in a range that isn't blank.
fn last_glyph<T>(term: &Term<T>, start: Point, end: Point) -> Option<Point> {
    let bottom = term.bottommost_line().0;
    (start.line.0..=end.line.0.min(bottom))
        .rev()
        .find_map(|line| {
            let row = &term.grid()[Line(line)];
            let first = if line == start.line {
                start.column.0
            } else {
                0
            };
            let limit = if line == end.line {
                end.column.0.min(term.columns())
            } else {
                term.columns()
            };
            let column = (first..limit).rev().find(|column| {
                let cell = &row[Column(*column)];
                !matches!(cell.c, ' ' | '\t') || cell.zerowidth().is_some_and(|z| !z.is_empty())
            })?;
            // Include both halves of a wide character.
            let wide = row[Column(column)].flags.contains(Flags::WIDE_CHAR);
            let column = (column + usize::from(wide)).min(term.columns() - 1);
            Some(Point::new(Line(line), Column(column)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, test::TermSize},
        vte::ansi::Processor,
    };

    type Terminal = Term<VoidListener>;

    fn term(columns: usize, lines: usize, input: &str) -> Terminal {
        let mut term = Term::new(
            Config::default(),
            &TermSize::new(columns, lines),
            VoidListener,
        );
        feed(&mut term, input);
        term
    }

    /// Write text in which `<A>`, `<C>` and `<D>` stand for marks.
    fn feed(term: &mut Terminal, input: &str) {
        let input = input
            .replace("<A>", "\x1b]133;A\x07")
            .replace("<C>", "\x1b]133;C\x07")
            .replace("<D>", "\x1b]133;D;0\x07");
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(term, input.as_bytes());
    }

    fn output(term: &mut Terminal) -> Result<String, Output> {
        term.selection = None;
        match select_output(term) {
            Output::Selected => Ok(term.selection_to_string().unwrap()),
            other => {
                assert!(term.selection.is_none());
                Err(other)
            }
        }
    }

    fn top(term: &Terminal) -> String {
        let line = Line(-(term.grid().display_offset() as i32));
        let text = term.bounds_to_string(
            Point::new(line, Column(0)),
            Point::new(line, term.last_column()),
        );
        text.trim_end().to_owned()
    }

    #[test]
    fn jumps_between_prompts() {
        let mut input = String::new();
        for i in 0..5 {
            input += &format!("<A>$ {i}\r\n<C>$ not a prompt\r\nout\r\nout\r\n<D>");
        }
        let mut t = term(20, 4, &(input + "<A>$ "));
        assert!(!jump(&mut t, Direction::Right), "already at the bottom");
        for i in (0..5).rev() {
            assert!(jump(&mut t, Direction::Left));
            assert_eq!(top(&t), format!("$ {i}"));
        }
        assert!(!jump(&mut t, Direction::Left), "no more prompts");
        assert_eq!(top(&t), "$ 0");

        // Output does not move the view.
        feed(&mut t, "x\r\n<C>more\r\n<D><A>$ ");
        assert_eq!(top(&t), "$ 0");
        for i in 1..5 {
            assert!(jump(&mut t, Direction::Right));
            assert_eq!(top(&t), format!("$ {i}"));
        }
        assert!(jump(&mut t, Direction::Right));
        assert_eq!(t.grid().display_offset(), 0);
        assert!(!jump(&mut t, Direction::Right));

        // From the middle of an output, the nearest prompt comes first.
        t.scroll_display(Scroll::Top);
        t.scroll_display(Scroll::Delta(-2));
        assert!(jump(&mut t, Direction::Left));
        assert_eq!(top(&t), "$ 0");
    }

    #[test]
    fn jumps_survive_reflow() {
        let mut input = String::new();
        for i in 0..9 {
            input += &format!("<A>$ {i}\r\n<C>{}\r\n<D>", "long output 汉字 ".repeat(i));
        }
        let mut t = term(33, 5, &(input + "<A>$ "));
        for columns in [11, 70, 4, 33] {
            t.resize(TermSize::new(columns, 5));
            t.scroll_display(Scroll::Bottom);
            let mut seen = vec![];
            while jump(&mut t, Direction::Left) {
                seen.push(top(&t));
            }
            // Those that fit on the screen are not above it.
            let expected: Vec<_> = (0..9).rev().map(|i| format!("$ {i}")).collect();
            assert_eq!(seen, expected[9 - seen.len()..], "{columns} columns");
            assert!(seen.len() >= 6);
        }
    }

    #[test]
    fn jumps_move_the_copy_mode_cursor() {
        let mut t = term(
            20,
            4,
            "<A>$ a\r\n<C>1\r\n2\r\n3\r\n<D><A>$ b\r\n<C>4\r\n<D><A>$ ",
        );
        t.toggle_vi_mode();
        assert!(jump(&mut t, Direction::Left));
        // It fits on the screen, but the cursor still goes there.
        assert_eq!(t.vi_mode_cursor.point, Point::new(Line(1), Column(0)));
        t.selection = Some(Selection::new(
            SelectionType::Simple,
            t.vi_mode_cursor.point,
            Side::Left,
        ));
        t.selection.as_mut().unwrap().include_all();
        assert!(jump(&mut t, Direction::Left));
        assert_eq!(t.selection_to_string().unwrap(), "$ a\n1\n2\n3\n$");
        assert!(jump(&mut t, Direction::Right));
        assert!(jump(&mut t, Direction::Right));
        assert_eq!(t.vi_mode_cursor.point.line, Line(3));
        assert!(!jump(&mut t, Direction::Right));
    }

    #[test]
    fn prompt_after_a_full_line() {
        // The prompt follows output that ends exactly at the edge.
        let mut t = term(5, 2, "<A>$ a\r\n<C>12345<D><A>$ b\r\n<C>x\r\ny\r\n<D><A>$ ");
        assert!(jump(&mut t, Direction::Left));
        assert_eq!(top(&t), "$ b");
        assert!(jump(&mut t, Direction::Left));
        assert_eq!(top(&t), "$ a");
        assert!(jump(&mut t, Direction::Right));
        assert_eq!(top(&t), "$ b");
        let mut t = term(5, 4, "<A>$ a\r\n<C>12345<D><A>$ b");
        assert_eq!(output(&mut t), Ok("12345".into()));
    }

    #[test]
    fn selects_exactly_the_last_output() {
        for (input, expected) in [
            ("<A>$ a\r\n<C>one\r\ntwo\r\n<D><A>$ ", Ok("one\ntwo")),
            // Without a newline at the end, or with a shell that adds its own marker.
            ("<A>$ a\r\n<C>one<D><A>$ ", Ok("one")),
            ("<A>$ a\r\n<C>one<D>%\r\n<A>$ ", Ok("one")),
            // Without an end mark.
            ("<A>$ a\r\n<C>one<A>$ ", Ok("one")),
            // Trailing blank lines are left out, others are not.
            (
                "<A>$ a\r\n<C>\r\n1\r\n\r\n2\r\n\r\n<D><A>$ ",
                Ok("\n1\n\n2"),
            ),
            ("<A>$ a\r\n<C>汉字<D><A>$ ", Ok("汉字")),
            // Empty prompts are not commands, even if their end is reported.
            (
                "<A>$ a\r\n<C>1\r\n<D><A>$ \r\n<D><A>$ \r\n<D><A>$ x",
                Ok("1"),
            ),
            // The command is still running.
            ("<A>$ a\r\n<C>1\r\n<D><A>$ b\r\n<C>2\r\n3", Ok("2\n3")),
            ("<A>$ a\r\n<C>1\r\n<D><A>$ b\r\n<C>", Err(Output::Empty)),
            // The last command counts, even if it was silent.
            (
                "<A>$ a\r\n<C>1\r\n<D><A>$ b\r\n<C><D><A>$ ",
                Err(Output::Empty),
            ),
            ("<A>$ a\r\n<C>\r\n \r\n<D><A>$ ", Err(Output::Empty)),
            // Full-screen programs leave nothing behind.
            (
                "<A>$ vi\r\n<C>\x1b[?1049hxx\x1b[?1049l<D><A>$ ",
                Err(Output::Empty),
            ),
            ("<A>$ vi\r\n<C>\x1b[?1049hxx", Err(Output::Missing)),
            ("", Err(Output::Missing)),
            ("$ a\r\n1\r\n$ ", Err(Output::Missing)),
            ("<A>$ a\r\n1\r\n<A>$ ", Err(Output::Missing)),
        ] {
            let mut t = term(12, 8, input);
            assert_eq!(output(&mut t), expected.map(str::to_owned), "{input:?}");
        }
    }

    #[test]
    fn erased_output_is_not_mistaken_for_older_output() {
        let old = "<A>$ a\r\n<C>old\r\n<D><A>$ b\r\n<C>";
        for (input, expected) in [
            // `clear` erases its own start, along with everything else.
            ("\x1b[H\x1b[2J\x1b[3J<D><A>$ ", Err(Output::Missing)),
            ("\x1b[H\x1b[2J\x1b[3J", Err(Output::Missing)),
            // A program that redraws the screen in place.
            ("\x1b[H\x1b[Jnew\r\n", Err(Output::Missing)),
            ("\x1b[H\x1b[Jnew\r\n<D><A>$ ", Err(Output::Missing)),
            // This moves the screen to the history, so nothing is lost.
            ("new\x1b[H\x1b[2J<D><A>$ ", Ok("new")),
            ("\x1bc<D><A>$ ", Err(Output::Missing)),
        ] {
            let mut t = term(12, 8, old);
            feed(&mut t, input);
            assert_eq!(output(&mut t), expected.map(str::to_owned), "{input:?}");
        }
        // The start scrolled out of a full history.
        let mut t = term(12, 3, "");
        t.set_options(Config {
            scrolling_history: 5,
            ..Config::default()
        });
        feed(&mut t, &format!("{old}{}<D><A>$ ", "x\r\n".repeat(20)));
        assert_eq!(output(&mut t), Err(Output::Missing));
    }

    #[test]
    fn output_survives_reflow_and_scrolls_into_view() {
        let line = "0123456789 汉字 ".repeat(9);
        let line = line.trim_end();
        let mut t = term(31, 6, &format!("<A>$ a\r\n<C>{line}\r\n{line}<D><A>$ b"));
        for columns in [7, 90, 2, 31] {
            t.resize(TermSize::new(columns, 6));
            let text = output(&mut t).unwrap();
            assert_eq!(text, format!("{line}\n{line}"), "{columns} columns");
            let start = t.selection.as_ref().unwrap().to_range(&t).unwrap().start;
            let row = start.line.0 + t.grid().display_offset() as i32;
            assert!((0..6).contains(&row), "start is in row {row}");
        }
    }
}
