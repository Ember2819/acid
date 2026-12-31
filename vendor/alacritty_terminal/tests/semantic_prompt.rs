//! Semantic prompt marks have to stay with the text they were reported at.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Processor, SemanticPrompt};

use SemanticPrompt::*;

const A: &str = "\x1b]133;A\x07";
const C: &str = "\x1b]133;C\x07";
const D: &str = "\x1b]133;D;0\x07";

fn term(columns: usize, lines: usize, history: usize) -> Term<VoidListener> {
    let config = Config { scrolling_history: history, ..Config::default() };
    Term::new(config, &TermSize::new(columns, lines), VoidListener)
}

fn feed(term: &mut Term<VoidListener>, input: &str) {
    Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
        .advance(term, input.as_bytes());
}

/// All marks from top to bottom, each with the text from there to the end of its row.
fn marks(term: &Term<VoidListener>) -> Vec<(SemanticPrompt, i32, usize, String)> {
    let mut found = Vec::new();
    for line in term.topmost_line().0..=term.bottommost_line().0 {
        let row = &term.grid()[Line(line)];
        for kind in [OutputStart, OutputEnd, PromptStart] {
            if let Some(column) = row.marks().get(kind) {
                let text: String = (column.0..term.columns())
                    .map(|column| &row[Column(column)])
                    .filter(|cell| {
                        !cell.flags.intersects(
                            Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER,
                        )
                    })
                    .map(|cell| cell.c)
                    .collect();
                found.push((kind, line, column.0, text.trim_end().to_owned()));
            }
        }
    }
    found
}

/// The same without positions.
fn texts(term: &Term<VoidListener>) -> Vec<(SemanticPrompt, String)> {
    marks(term).into_iter().map(|(kind, _, _, text)| (kind, text)).collect()
}

#[test]
fn marks_are_recorded_at_the_cursor() {
    let mut term = term(20, 6, 100);
    feed(&mut term, &format!("{A}$ ls\r\n{C}one\r\ntwo{D}{A}$ "));
    assert_eq!(marks(&term), [
        (PromptStart, 0, 0, "$ ls".into()),
        (OutputStart, 1, 0, "one".into()),
        (OutputEnd, 2, 3, "$".into()),
        (PromptStart, 2, 3, "$".into()),
    ]);
}

#[test]
fn only_primary_prompts_and_known_marks_count() {
    let mut term = term(20, 6, 100);
    for ignored in ["A;k=s", "P;k=c", "P;k=r", "A;aid=1;k=s", "B", "I", "L", "Z", "", "AA", "a"] {
        feed(&mut term, &format!("\x1b]133;{ignored}\x07"));
    }
    feed(&mut term, "\x1b]133\x07\x1b]1337;A\x07\x1b]13;A\x07");
    assert_eq!(marks(&term), []);
    for prompt in ["A", "N", "P", "P;k=i", "A;click_events=1", "A;redraw=last;cl=line;aid=42"] {
        feed(&mut term, &format!("\x1bc\x1b]133;{prompt}\x1b\\"));
        assert_eq!(marks(&term), [(PromptStart, 0, 0, "".into())], "{prompt}");
    }
}

#[test]
fn end_requires_a_start() {
    let mut term = term(20, 6, 100);
    feed(&mut term, &format!("{A}$ \r\n{D}{A}$ \r\n{D}{A}$ "));
    assert!(marks(&term).iter().all(|(kind, ..)| *kind == PromptStart));
    assert!(!term.command_running());

    // Without an end, the next prompt is the end.
    feed(&mut term, &format!("x\r\n{C}out\r\n"));
    assert!(term.command_running());
    feed(&mut term, &format!("{A}$ "));
    assert!(!term.command_running());
    assert_eq!(marks(&term)[3..], [
        (OutputStart, 3, 0, "out".into()),
        (OutputEnd, 4, 0, "$".into()),
        (PromptStart, 4, 0, "$".into()),
    ]);

    // A reset forgets the command together with its start.
    feed(&mut term, &format!("x\r\n{C}out\x1bc{D}"));
    assert_eq!(marks(&term), []);
}

#[test]
fn split_and_synchronized_input() {
    let input = format!("{A}$ ls\r\n{C}\x1b[?2026hone\r\ntwo\r\n{D}{A}$ \x1b[?2026l");
    let mut whole = term(20, 6, 100);
    feed(&mut whole, &input);
    assert_eq!(marks(&whole).len(), 4);

    let mut split = term(20, 6, 100);
    let mut parser = Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new();
    for byte in input.as_bytes() {
        parser.advance(&mut split, &[*byte]);
    }
    assert_eq!(marks(&split), marks(&whole));
}

#[test]
fn marks_scroll_into_history_and_out_of_it() {
    let mut term = term(10, 3, 4);
    for i in 0..20 {
        feed(&mut term, &format!("{A}$ {i}\r\n"));
        for (_, _, _, text) in marks(&term) {
            assert!(text.starts_with('$'), "mark on {text:?}");
        }
        assert_eq!(marks(&term).len(), (i + 1).min(6));
    }
}

#[test]
fn scrolling_regions_move_marks_with_their_rows() {
    let screen = format!("top\r\n{A}$ a\r\n{A}$ b\r\n{A}$ c\r\nlow");
    for (name, sequence, expected) in [
        ("scroll up", "\x1b[2;4r\x1b[S", &["$ b", "$ c"][..]),
        ("scroll down", "\x1b[2;4r\x1b[T", &["$ a", "$ b"]),
        ("linefeed", "\x1b[2;4r\x1b[4H\n", &["$ b", "$ c"]),
        ("reverse index", "\x1b[2;4r\x1b[2H\x1bM", &["$ a", "$ b"]),
        ("insert line", "\x1b[3H\x1b[L", &["$ a", "$ b", "$ c"]),
        ("delete line", "\x1b[3H\x1b[M", &["$ a", "$ c"]),
        ("clear region", "\x1b[2;4r\x1b[9S", &[]),
        // Rows pushed out of a region at the top go to the history.
        ("top region", "\x1b[1;4r\x1b[2S", &["$ a", "$ b", "$ c"]),
    ] {
        // Without history, rows are moved by different code.
        for history in [0, 100] {
            let mut term = term(10, 6, history);
            feed(&mut term, &screen);
            feed(&mut term, sequence);
            let found: Vec<_> = texts(&term).into_iter().map(|(_, text)| text).collect();
            let lost = usize::from(history == 0 && name == "top region");
            assert_eq!(found, expected[lost..], "{name} with {history} lines of history");
        }
    }
}

#[test]
fn erasing_rows_and_history_drops_marks() {
    let setup = |input: &str| {
        let mut term = term(10, 3, 100);
        for i in 0..5 {
            feed(&mut term, &format!("{A}$ {i}\r\n"));
        }
        feed(&mut term, input);
        texts(&term).into_iter().map(|(_, text)| text).collect::<Vec<_>>()
    };
    // The bottom line is empty, so three of the prompts are in the history.
    assert_eq!(setup(""), ["$ 0", "$ 1", "$ 2", "$ 3", "$ 4"]);
    assert_eq!(setup("\x1b[3J"), ["$ 3", "$ 4"]);
    // This moves the screen to the history.
    assert_eq!(setup("\x1b[H\x1b[2J"), ["$ 0", "$ 1", "$ 2", "$ 3", "$ 4"]);
    assert_eq!(setup("\x1b[H\x1b[2J\x1b[3J"), [""; 0]);
    assert_eq!(setup("\x1bc"), [""; 0]);
    assert_eq!(setup("\x1b[1J"), ["$ 0", "$ 1", "$ 2"]);
    // The row of the cursor keeps its mark, since shells clear the screen after setting it.
    assert_eq!(setup("\x1b[H\x1b[J"), ["$ 0", "$ 1", "$ 2", ""]);
    // Reused rows start without marks.
    assert_eq!(setup("\x1b[3J\x1b[2J\x1b[3J\n\n\n\n\n\n\n\n"), [""; 0]);
}

#[test]
fn alternate_screen_is_separate() {
    let mut term = term(10, 4, 100);
    feed(&mut term, &format!("{A}$ vi\r\n{C}\x1b[?1049h\x1b[2J\x1b[H{D}{A}x{C}"));
    assert_eq!(marks(&term), []);
    term.resize(TermSize::new(3, 4));
    term.resize(TermSize::new(10, 4));
    feed(&mut term, "\x1b[?1049l");
    assert!(term.command_running());
    assert_eq!(texts(&term), [(PromptStart, "$ vi".into()), (OutputStart, "".into())]);
    feed(&mut term, &format!("{D}{A}$ "));
    assert_eq!(term.command_running(), false);
    assert_eq!(texts(&term).len(), 4);
}

#[test]
fn resize_height_keeps_marks_on_their_text() {
    let mut term = term(10, 6, 100);
    for i in 0..9 {
        feed(&mut term, &format!("{A}$ {i}\r\n"));
    }
    let before = texts(&term);
    for lines in [2, 9, 1, 30, 6] {
        term.resize(TermSize::new(10, lines));
        assert_eq!(texts(&term), before, "{lines} lines");
    }
}

/// The logical lines of the grid, with each mark written into the text.
fn annotated(term: &Term<VoidListener>) -> String {
    let mut text = String::new();
    for line in term.topmost_line().0..=term.bottommost_line().0 {
        let row = &term.grid()[Line(line)];
        for column in 0..=term.columns() {
            for (kind, name) in [(OutputStart, 'C'), (OutputEnd, 'D'), (PromptStart, 'A')] {
                if row.marks().get(kind) == Some(Column(column)) {
                    text.push(name);
                }
            }
            if column == term.columns() {
                break;
            }
            let cell = &row[Column(column)];
            if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                text.push(cell.c);
            }
        }
        if !row[term.last_column()].flags.contains(Flags::WRAPLINE) {
            let len = text.trim_end_matches(' ').len();
            text.truncate(len);
            text.push('\n');
        }
    }
    text.trim_end().to_owned()
}

#[test]
fn reflow_keeps_marks_at_their_character() {
    // Every mark in the middle, at the start and at the end of wrapped lines, next to wide
    // characters, and at the point where the cursor was about to wrap.
    for size in [7, 10, 12] {
        for text in ["abcdefghijklmnopqrstuvwxyz", "ab汉字cd汉字汉字efgh汉i", "汉字汉字汉字汉字汉字汉"]
        {
            let chars: Vec<char> = text.chars().collect();
            for at in 0..=chars.len() {
                let (head, tail) = chars.split_at(at);
                let (head, tail): (String, String) =
                    (head.iter().collect(), tail.iter().collect());
                let mut term = term(size, 5, 200);
                let line = format!("before\r\n{C}{head}{D}{A}{tail}\r\nafter\r\n");
                feed(&mut term, &line);
                let expected = format!("before\nC{head}DA{tail}\nafter");
                assert_eq!(annotated(&term), expected, "before resizing");
                for columns in [size - 1, 5, 3, 2, 4, 9, 40, 6, 11, 80, 2, size] {
                    term.resize(TermSize::new(columns, 5));
                    assert_eq!(annotated(&term), expected, "{size} to {columns}, mark {at}");
                }
            }
        }
    }
}

#[test]
fn reflow_keeps_marks_at_a_cursor_after_blanks() {
    // The cursor wraps along with blanks that nothing else would keep.
    for (columns, at) in [(10, 6), (10, 9), (7, 5)] {
        let mut term = term(columns, 4, 100);
        feed(&mut term, &format!("{C}abc\x1b[{}G{D}{A}", at + 1));
        for next in [4, 3, 30, 2, columns] {
            term.resize(TermSize::new(next, 4));
        }
        let expected = [(OutputStart, 0), (OutputEnd, at), (PromptStart, at)];
        let found: Vec<_> = marks(&term).into_iter().map(|(kind, _, col, _)| (kind, col)).collect();
        assert_eq!(found, expected);
    }

    // The blank line is dropped when it no longer holds more than the cursor.
    let mut term = term(10, 4, 100);
    feed(&mut term, &format!("x\r\nabc\x1b[7G{A}"));
    term.resize(TermSize::new(4, 4));
    assert_eq!(marks(&term), [(PromptStart, 1, 2, "".into())]);
    term.resize(TermSize::new(6, 4));
    assert_eq!(marks(&term), [(PromptStart, 1, 6, "".into())]);
}

#[test]
fn marks_never_exceed_the_line() {
    let mut term = term(10, 4, 100);
    feed(&mut term, &format!("abc\x1b[8G{A}\r\nnext"));
    term.resize(TermSize::new(5, 4));
    assert_eq!(marks(&term), [(PromptStart, 0, 5, "".into())]);
}

#[test]
fn reflow_random_sessions() {
    // xorshift, since tests should not need a dependency.
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n) as usize
    };
    for _ in 0..80 {
        let mut term = term(2 + random(30), 1 + random(12), 2000);
        let mut expected = String::new();
        for i in 0..random(25) {
            let word = |n: usize| "ab汉cd".chars().cycle().skip(i % 5).take(n).collect::<String>();
            let (prompt, output, rest) = (word(1 + random(30)), word(random(70)), word(random(9)));
            feed(&mut term, &format!("{A}{prompt}\r\n{C}{output}\r\n{rest}{D}\r\n"));
            expected += &format!("A{prompt}\nC{output}\n{rest}D\n");
        }
        for _ in 0..12 {
            assert_eq!(annotated(&term), expected.trim_end());
            term.resize(TermSize::new(2 + random(50), 1 + random(20)));
        }
        assert_eq!(annotated(&term), expected.trim_end());
    }
}
