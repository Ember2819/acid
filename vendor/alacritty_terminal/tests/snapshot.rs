//! A copy made at any point has to stay equal to the original.
#![cfg(feature = "serde")]

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Snapshot};
use alacritty_terminal::vte::ansi::Processor;

#[derive(Clone)]
struct Quiet;

impl EventListener for Quiet {
    fn send_event(&self, _: Event) {}
}

struct Shape(usize, usize);

impl Dimensions for Shape {
    fn total_lines(&self) -> usize {
        self.0
    }

    fn screen_lines(&self) -> usize {
        self.0
    }

    fn columns(&self) -> usize {
        self.1
    }
}

fn config() -> Config {
    Config {
        scrolling_history: 40,
        kitty_keyboard: true,
        ..Config::default()
    }
}

fn terminal(lines: usize, columns: usize) -> Term<Quiet> {
    Term::new(config(), &Shape(lines, columns), Quiet)
}

fn copy(term: &Term<Quiet>) -> Term<Quiet> {
    let text = serde_json::to_string(&term.snapshot()).unwrap();
    let snapshot: Snapshot = serde_json::from_str(&text).unwrap();
    Term::restore(config(), &snapshot, Quiet)
}

/// Names what is different instead of printing two whole screens.
#[track_caller]
fn assert_same(a: &Term<Quiet>, b: &Term<Quiet>, when: &str) {
    if a.snapshot() == b.snapshot() {
        return;
    }
    let fields = |term: &Term<Quiet>| serde_json::to_value(term.snapshot()).unwrap();
    let (a, b) = (fields(a), fields(b));
    let mut found = String::new();
    for (name, value) in a.as_object().unwrap() {
        let (parts, others) = (value.as_object(), b[name].as_object());
        match (parts, others) {
            (Some(parts), Some(others)) => {
                for (part, value) in parts.iter().filter(|(part, v)| others[*part] != **v) {
                    found += &format!("{name}.{part}: {value} and {}\n", others[part]);
                }
            }
            _ if *value != b[name] => found += &format!("{name}: {value} and {}\n", b[name]),
            _ => {}
        }
    }
    panic!("{when}\n{found}");
}

/// Pieces that touch each part of the state.
const PIECES: &[&str] = &[
    "plain text ",
    "a line\r\n",
    "\r\n\r\n",
    "wide 漢字 ",
    "e\u{301} x\u{200d}",
    "\x1b[1;38;5;196mred\x1b[0m",
    "\x1b[48;2;10;20;30m blue \x1b[K",
    "\x1b[4:3m\x1b[58;5;3mcurly\x1b[m",
    // Links without an ID get one from a counter of the process.
    "\x1b]8;id=a;https://example.com\x07link\x1b]8;;\x07",
    "\x1b[?1049h",
    "\x1b[?1049l",
    "\x1b[2J\x1b[H",
    "\x1b[3J",
    "\x1b[2;6r",
    "\x1b[r",
    "\x1b[5;3H",
    "\x1bM\x1bM\x1bM",
    "\x1b[3L\x1b[2M",
    "\x1b[2@\x1b[3P",
    "\x1b7",
    "\x1b8",
    "\x1b(0lqqk\x1b(B",
    "\x0e\x1b)0xx\x0f",
    "\x1b[?25l",
    "\x1b[?25h",
    "\x1b[?7l",
    "\x1b[?7h",
    "\x1b[?6h",
    "\x1b[?6l",
    "\x1b[4h",
    "\x1b[4l",
    "\x1b[?2004h\x1b[?1006h\x1b[?1000h",
    "\x1b[?1000l",
    "\x1b[>1u",
    "\x1b[<u",
    "\x1b[3g\t\x1bH",
    "\t|",
    "\x1b[5 q",
    "\x1b]0;a title\x07\x1b[22t",
    "\x1b]0;another\x07",
    "\x1b[23t",
    "\x1b]4;1;#102030\x07\x1b]11;#ffffff\x07",
    "\x1b]104\x07",
    "\x1b]133;A\x07$ \x1b]133;B\x07",
    "\x1b]133;C\x07",
    "\x1b]133;D;3\x07",
    "0123456789012345678901234567890123456789",
    "\x1bc",
];

/// A small generator is enough, and gives the same cases every time.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }
}

#[test]
fn a_copy_parses_on_like_the_original() {
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    for case in 0..400 {
        let (lines, columns) = (2 + dice.roll(12), 4 + dice.roll(30));
        let mut term = terminal(lines, columns);
        let mut parser: Processor = Processor::new();
        for _ in 0..dice.roll(60) {
            // The most common piece fills the history.
            let piece = PIECES[dice.roll(PIECES.len() + 12).saturating_sub(12)];
            parser.advance(&mut term, piece.as_bytes());
        }
        assert!(parser.settled());
        let mut other = copy(&term);
        assert_same(&term, &other, &format!("case {case}, at once"));
        let mut second: Processor = Processor::new();
        let mut log = String::new();
        for step in 0..60 {
            if dice.roll(12) == 0 {
                let size = Shape(2 + dice.roll(12), 4 + dice.roll(30));
                log += &format!("<{}x{}>", size.0, size.1);
                let same = Shape(size.0, size.1);
                term.resize(size);
                other.resize(same);
            } else {
                let piece = PIECES[dice.roll(PIECES.len())];
                log += piece;
                parser.advance(&mut term, piece.as_bytes());
                second.advance(&mut other, piece.as_bytes());
            }
            assert_same(&term, &other, &format!("case {case}, step {step}: {log:?}"));
        }
    }
}

#[test]
fn a_parser_says_when_it_is_in_the_middle_of_something() {
    let mut term = terminal(5, 20);
    let mut parser: Processor = Processor::new();
    for (bytes, settled) in [
        (&b"text"[..], true),
        (b"\x1b[3", false),
        (b"1m", true),
        (b"\x1b]0;tit", false),
        (b"le\x07", true),
        (&"漢".as_bytes()[..2], false),
        (&"漢".as_bytes()[2..], true),
        (b"\x1b[?2026h", false),
        (b"held back", false),
        (b"\x1b[?2026l", true),
    ] {
        parser.advance(&mut term, bytes);
        assert_eq!(parser.settled(), settled, "{bytes:?}");
    }
}

#[test]
fn a_damaged_snapshot_is_harmless() {
    let mut term = terminal(5, 20);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, b"some text\r\nand more\x1b[2;4r\x1b[4;9H");
    let mut value = serde_json::to_value(term.snapshot()).unwrap();
    for (field, wrong) in [
        ("columns", serde_json::json!(0)),
        ("lines", serde_json::json!(1)),
        ("region", serde_json::json!([90, -4])),
        ("tabs", serde_json::json!([])),
        ("charset", serde_json::json!(99)),
    ] {
        value[field] = wrong;
        let snapshot: Snapshot = serde_json::from_value(value.clone()).unwrap();
        let mut term = Term::restore(Config::default(), &snapshot, Quiet);
        let mut parser: Processor = Processor::new();
        parser.advance(
            &mut term,
            "still \x1b[2J\x1b[H works\r\n\n\n\n\n漢".as_bytes(),
        );
    }
}
