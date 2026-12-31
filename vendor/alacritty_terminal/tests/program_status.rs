//! Reports arrive in the middle of ordinary output and never outlive the program they describe.

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Need, State, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<String>>>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        if matches!(event, Event::ProgramStatus | Event::PtyWrite(_)) {
            self.0.lock().unwrap().push(format!("{event:?}"));
        }
    }
}

struct Program {
    term: Term<Events>,
    parser: Processor<StdSyncHandler>,
    events: Events,
}

impl Program {
    fn new() -> Self {
        let events = Events::default();
        let term = Term::new(Config::default(), &TermSize::new(20, 5), events.clone());
        Self {
            term,
            parser: Processor::new(),
            events,
        }
    }

    fn feed(&mut self, output: &str) -> Vec<String> {
        self.parser.advance(&mut self.term, output.as_bytes());
        std::mem::take(&mut self.events.0.lock().unwrap())
    }

    fn state(&self) -> Option<State> {
        self.term.program_status().root().map(|r| r.state)
    }
}

#[test]
fn support_is_confirmed_with_the_terminator_of_the_query() {
    let mut p = Program::new();
    let lists = "states=idle,working,done,blocked,error:kinds=permission,question,auth";
    assert_eq!(
        p.feed("\x1b]7501;?\x07"),
        [format!("PtyWrite(\x1b]7501;?:{lists}\x07)")]
    );
    assert_eq!(
        p.feed("\x1b]7501;?\x1b\\"),
        [format!("PtyWrite(\x1b]7501;?:{lists}\x1b\\)")]
    );
    assert_eq!(p.state(), None);
}

#[test]
fn reports_notify_once_and_leave_the_screen_alone() {
    let mut p = Program::new();
    assert_eq!(
        p.feed("a\x1b]7501;state=blocked:kind=permission:app=codex\x1b\\b"),
        ["ProgramStatus"]
    );
    let root = p.term.program_status().root().unwrap();
    assert_eq!(
        (root.state, root.need),
        (State::Blocked, Some(Need::Permission))
    );
    assert_eq!(root.app.as_deref(), Some("codex"));
    assert_eq!(p.term.grid().cursor.point.column.0, 2);
    assert!(
        p.feed("\x1b]7501;state=what\x07\x1b]7501\x07\x1b]7501;state=done;x\x07")
            .is_empty()
    );
    assert_eq!(p.state(), Some(State::Blocked));
}

#[test]
fn a_prompt_or_reset_ends_what_the_program_was_doing() {
    let mut p = Program::new();
    p.feed("\x1b]7501;state=working\x07");
    // A shell inside a full-screen program does not speak for the program itself.
    p.feed("\x1b[?1049h\x1b]133;A\x07");
    assert_eq!(p.state(), Some(State::Working));
    assert_eq!(p.feed("\x1b[?1049l\x1b]133;A\x07"), ["ProgramStatus"]);
    assert_eq!(p.state(), None);
    p.feed("\x1b]7501;state=done\x07\x1b]133;A\x07");
    assert_eq!(p.state(), Some(State::Done));
    p.feed("\x1b[!p");
    assert_eq!(p.state(), Some(State::Done));
    assert_eq!(p.feed("\x1bc"), ["ProgramStatus"]);
    assert_eq!(p.state(), None);
    assert!(p.feed("\x1bc\x1b]133;A\x07").is_empty());
}
