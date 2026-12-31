//! Interrupted command recovery must respect the PTY's actual foreground job.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{CursorShape, Processor, SemanticPrompt, StdSyncHandler};

const PROGRAM: &[u8] =
    b"saved\r\n\x1b]133;C\x07\x1b[?1049h\x1b[?1002;1004;2031h\x1b[?25l\x1b[=3;1uprivate";
const ENDED: &[u8] = b"\x1b]133;D;255\x07";
const PROMPT: &[u8] = b"\x1b[?2004h";

struct Listener {
    owner: Rc<Cell<Option<bool>>>,
    title: Rc<RefCell<Option<String>>>,
}

impl EventListener for Listener {
    fn shell_in_foreground(&self) -> Option<bool> {
        self.owner.get()
    }

    fn send_event(&self, event: Event) {
        match event {
            Event::Title(title) => *self.title.borrow_mut() = Some(title),
            Event::ResetTitle => *self.title.borrow_mut() = None,
            _ => (),
        }
    }
}

struct Session {
    owner: Rc<Cell<Option<bool>>>,
    title: Rc<RefCell<Option<String>>>,
    term: Term<Listener>,
    parser: Processor<StdSyncHandler>,
}

impl Session {
    fn new() -> Self {
        Self::with_program(PROGRAM)
    }

    fn with_program(program: &[u8]) -> Self {
        let owner = Rc::new(Cell::new(Some(false)));
        let title = Rc::new(RefCell::new(None));
        let size = TermSize::new(30, 5);
        let config = Config { kitty_keyboard: true, ..Config::default() };
        let listener = Listener { owner: owner.clone(), title: title.clone() };
        let term = Term::new(config, &size, listener);
        let mut session = Self { owner, title, term, parser: Processor::new() };
        session.write(program);
        session
    }

    fn write(&mut self, data: &[u8]) {
        self.feed(data);
        self.term.finish_pty_read();
    }

    fn feed(&mut self, data: &[u8]) {
        self.parser.advance(&mut self.term, data);
    }

    fn line(&self, row: i32) -> String {
        (0..30)
            .map(|x| self.term.grid()[Line(row)][Column(x)].c)
            .collect::<String>()
            .trim_end()
            .to_string()
    }
}

#[test]
fn inner_shell_or_unknown_owner_cannot_close_the_editor() {
    for owner in [Some(false), None] {
        let mut s = Session::new();
        s.owner.set(owner);
        s.write(ENDED);
        s.write(PROMPT);
        assert!(s.term.mode().contains(TermMode::ALT_SCREEN | TermMode::REPORT_EVENT_TYPES));
        assert!(s.term.command_running());
        assert!(s.line(1).contains("private"));
    }
}

#[test]
fn outer_shell_failure_keeps_history_status_and_basic_input() {
    let mut s = Session::new();
    s.owner.set(Some(true));
    s.write(ENDED);
    assert_eq!(*s.term.mode(), TermMode::default());
    assert_eq!(s.term.command_status().exit_code, Some(255));
    assert_eq!(s.line(0), "saved");
    assert_eq!(s.line(1), "");
    // The dead keyboard protocol must not come back on the next swap.
    s.write(b"\x1b[?1049h");
    assert!(!s.term.mode().intersects(TermMode::KITTY_KEYBOARD_PROTOCOL));
}

#[test]
fn retain_only_the_new_shell_prompt_after_a_cleared_line() {
    let mut s = Session::new();
    s.write(b"\r\x1b[Jprivate");
    s.owner.set(Some(true));
    s.write(PROMPT);
    assert_eq!(s.line(0), "saved");
    assert_eq!(s.line(1), "");

    let mut s = Session::new();
    s.owner.set(Some(true));
    s.write(b"\r\x1b[Jproject\r\n$ \x1b[K");
    s.write(PROMPT);
    s.write(b"echo");
    assert_eq!(*s.term.mode(), TermMode::default() | TermMode::BRACKETED_PASTE);
    assert_eq!(s.line(0), "saved");
    assert_eq!(s.line(1), "project");
    assert_eq!(s.line(2), "$ echo");
}

#[test]
fn normal_screen_exit_in_the_same_burst_wins_over_both_hints() {
    for hint in [PROMPT, ENDED] {
        let mut s = Session::new();
        s.owner.set(Some(true));
        s.feed(hint);
        s.feed(b"PRIVATE-SCREEN\r\n");
        assert!(s.term.mode().contains(TermMode::ALT_SCREEN));
        s.write(b"\x1b[?1049lready");
        assert!(!s.term.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(s.line(0), "saved");
        assert_eq!(s.line(1), "ready");
        assert_eq!(s.line(2), "");
    }
}

#[test]
fn another_job_taking_the_terminal_cancels_pending_recovery() {
    let mut s = Session::new();
    s.owner.set(Some(true));
    s.feed(PROMPT);
    s.owner.set(Some(false));
    s.write(b"another job");
    assert!(s.term.mode().contains(TermMode::ALT_SCREEN));
    s.write(b"\x1b[?1049l");
    assert_eq!(s.line(1), "");
}

#[test]
fn new_prompt_stays_on_the_primary_screen_across_read_boundaries() {
    for prompt in [b"\x1b[?2004hproject\r\n$ ".as_slice(), b"\r\x1b[Jproject\r\n$ \x1b[?2004h"] {
        for split in 0..=prompt.len() {
            let mut s = Session::new();
            s.owner.set(Some(true));
            s.write(&prompt[..split]);
            s.write(&prompt[split..]);
            s.write(b"cmd");
            assert!(!s.term.mode().contains(TermMode::ALT_SCREEN));
            assert_eq!(s.line(0), "saved");
            assert_eq!(s.line(1), "project", "split at {split}");
            assert_eq!(s.line(2), "$ cmd", "split at {split}");
        }
    }
}

#[test]
fn manual_reset_preserves_paste_protection_and_history() {
    let mut s = Session::new();
    s.write(PROMPT);
    s.term.reset_input();
    assert_eq!(*s.term.mode(), TermMode::default() | TermMode::BRACKETED_PASTE);
    assert_eq!(s.line(0), "saved");
    assert_eq!(s.line(1), "");
    assert!(!s.term.command_running());
}

#[test]
fn late_frame_is_discarded_before_readline_or_a_confirmed_exit() {
    for ending in [b"\x1b[?2004h".as_slice(), b"\x1b]133;D;137\x07\x1b[?2004h"] {
        let mut s = Session::new();
        s.owner.set(Some(true));
        s.feed(b"\x1b[H\x1b[JPRIVATE\r\nFRAME");
        s.feed(ending);
        s.write(b"$ ");
        assert_eq!(s.line(0), "saved");
        assert_eq!(s.line(1), "$");
        assert_eq!(s.line(2), "");
    }
}

#[test]
fn multiline_prompt_at_the_bottom_ignores_the_old_scroll_region() {
    let mut s = Session::new();
    s.write(b"\x1b[1;3r\x1b[5;1Hstatus");
    s.owner.set(Some(true));
    s.write(b"\r\x1b[J\x1b]133;A\x07project\r\n$ \x1b[K\x1b[?2004h");
    assert_eq!(s.line(0), "saved");
    assert_eq!(s.line(1), "project");
    assert_eq!(s.line(2), "$");
    assert_eq!(s.term.grid()[Line(1)].marks().get(SemanticPrompt::PromptStart), Some(Column(0)));
}

#[test]
fn output_marks_and_shell_modes_survive_each_read_boundary() {
    use alacritty_terminal::term::cell::Flags;

    let prompt = b"\x1b]133;D;255\x07\x1b[?2004h\x1b]133;A\x07\x1b[=5u\x1b[?1h\x1b=\x1b[6 q\x1b[1m$ \x1b]133;B\x07";
    for i in 0..=prompt.len() {
        let mut s = Session::new();
        s.owner.set(Some(true));
        s.write(&prompt[..i]);
        s.write(&prompt[i..]);
        s.write(b"x");
        assert_eq!(s.line(1), "$ x", "split at {i}");
        let row = &s.term.grid()[Line(1)];
        for kind in
            [SemanticPrompt::OutputStart, SemanticPrompt::OutputEnd, SemanticPrompt::PromptStart]
        {
            assert_eq!(row.marks().get(kind), Some(Column(0)), "{kind:?} at {i}");
        }
        assert!(row[Column(2)].flags.contains(Flags::BOLD));
        assert_eq!(s.term.cursor_style().shape, CursorShape::Beam);
        assert!(s.term.mode().contains(
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::APP_CURSOR | TermMode::APP_KEYPAD
        ));
        assert_eq!(s.term.command_status().exit_code, Some(255));
    }
}

#[test]
fn status_came_from_the_outer_shell_even_after_inner_marks() {
    let mut s = Session::new();
    s.write(b"\x1b]133;A\x07\x1b]133;C\x07\x1b]133;D;0\x07");
    s.owner.set(Some(true));
    s.write(b"\x1b]133;D;1\x07\x1b[?2004h$ ");
    assert!(!s.term.command_running());
    assert_eq!(s.term.command_status().exit_code, Some(1));
}

#[test]
fn confirmed_exit_survives_a_typed_ahead_command() {
    let mut s = Session::with_program(b"saved\r\n\x1b]133;C\x07\x1b[?1049hprivate");
    s.owner.set(Some(true));
    s.feed(ENDED);
    s.write(b"\x1b[?2004h$ ls\r\n\x1b[?2004l\x1b]133;C\x07out\r\n\x1b]133;D;0\x07\x1b[?2004h$ ");
    assert_eq!([s.line(0), s.line(1), s.line(2), s.line(3)], ["saved", "$ ls", "out", "$"]);
    assert!(!s.term.command_running());
}

#[test]
fn a_second_full_screen_job_cannot_publish_its_screen() {
    let mut s = Session::new();
    s.owner.set(Some(true));
    s.feed(b"\x1b]133;D;255\x07\x1b[?2004h$ vi\r\n\x1b[?2004l\x1b]133;C\x07");
    s.owner.set(Some(false));
    s.write(b"\x1b[?1049h\x1b[?1000h\x1b[HSECRET");
    s.owner.set(Some(true));
    s.write(b"\x1b]133;D;137\x07\x1b[?2004h$ ");
    assert_eq!(s.line(0), "saved");
    assert_eq!(s.line(1), "$");
    assert!(!s.term.mode().contains(TermMode::ALT_SCREEN));
}

#[cfg(target_os = "linux")]
#[test]
fn a_stopped_job_can_resume_on_its_screen() {
    let mut s = Session::new();
    s.owner.set(Some(true));
    s.write(b"\x1b]133;D;148\x07\x1b[?2004h$ ");
    assert!(s.term.mode().contains(TermMode::ALT_SCREEN));
    s.owner.set(Some(false));
    s.write(b"\x1b[Hresumed");
    assert_eq!(s.line(0), "resumed");
    s.write(b"\x1b[?1049l");
    assert_eq!(s.line(0), "saved");
}

#[test]
fn title_stack_returns_to_the_shell_unless_the_prompt_set_its_own() {
    let startup = b"\x1b]2;outer\x07\x1b[22;0t\x1b]2;project\x07\x1b]133;C\x07\x1b[?1049h\x1b[22;0;0t\x1b]2;editor\x07";
    for changed in [false, true] {
        let mut s = Session::with_program(startup);
        assert_eq!(s.title.borrow().as_deref(), Some("editor"));
        s.owner.set(Some(true));
        s.feed(ENDED);
        if changed {
            s.feed(b"\x1b]2;another\x07");
        }
        s.write(PROMPT);
        assert_eq!(s.title.borrow().as_deref(), Some(if changed { "another" } else { "project" }));
        s.write(b"\x1b[23;0t");
        assert_eq!(s.title.borrow().as_deref(), Some("outer"));
    }
}

#[test]
fn a_crlf_before_an_editor_erase_is_not_a_prompt() {
    let mut s = Session::new();
    s.owner.set(Some(true));
    s.write(b"\r\n\x1b[JPRIVATE\x1b[?2004h$ ");
    assert_eq!(s.line(1), "$");
}

#[test]
fn a_typed_ahead_job_can_already_be_gone_when_its_screen_is_read() {
    let mut s = Session::new();
    s.owner.set(Some(true));
    s.feed(b"\x1b]133;D;137\x07\x1b[?2004h$ vi\r\n\x1b[?2004l\x1b]133;C\x07");
    s.write(b"\x1b[?1049h\x1b[?1000h\x1b[HSECRET\x1b]133;D;137\x07\x1b[?2004h$ ");
    assert_eq!(s.line(0), "saved");
    assert_eq!(s.line(1), "$");
    assert!(!s.term.mode().contains(TermMode::ALT_SCREEN));
}
