//! The command status has to be right or unknown, whatever is written to the terminal.

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{CommandStatus, Config, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

const ALT: &str = "\x1b[?1049h";
const PRIMARY: &str = "\x1b[?1049l";
const RESET: &str = "\x1bc";

struct Shell {
    term: Term<VoidListener>,
    parser: Processor<StdSyncHandler>,
}

impl Shell {
    fn new() -> Self {
        let term = Term::new(Config::default(), &TermSize::new(20, 5), VoidListener);
        Self { term, parser: Processor::new() }
    }

    /// Write text in which `<...>` stands for a mark.
    fn feed(&mut self, input: &str) -> CommandStatus {
        let input = input.replace('<', "\x1b]133;").replace('>', "\x07");
        self.parser.advance(&mut self.term, input.as_bytes());
        let status = self.term.command_status();
        assert_eq!(status.running, self.term.command_running());
        status
    }
}

/// Status after some input to a new terminal.
fn after(input: &str) -> CommandStatus {
    Shell::new().feed(input)
}

fn running(started: u64, finished: u64, exit_code: Option<i32>) -> CommandStatus {
    CommandStatus { started, finished, exit_code, running: true }
}

/// The last command finished.
fn done(number: u64, exit_code: Option<i32>) -> CommandStatus {
    CommandStatus { started: number, finished: number, exit_code, running: false }
}

#[test]
fn follows_commands() {
    let mut shell = Shell::new();
    assert_eq!(shell.feed("<A>$ <B>"), CommandStatus::default());
    assert_eq!(shell.feed("make\r\n<C>out"), running(1, 0, None));
    assert_eq!(shell.feed("<D;2>"), done(1, Some(2)));
    assert_eq!(shell.feed("<A>$ <B>"), done(1, Some(2)));
    // The last result remains while the next command is running.
    assert_eq!(shell.feed("true\r\n<C>"), running(2, 1, Some(2)));
    assert_eq!(shell.feed("<D;0><A>$ <B>"), done(2, Some(0)));
}

#[test]
fn shells_without_marks() {
    for input in ["$ ls\r\nout\r\n$ ", "\x1b]0;title\x07$ ", "\x1b]7;file:///\x07$ "] {
        assert_eq!(after(&format!("{input}{ALT}x{PRIMARY}{RESET}")), CommandStatus::default());
    }
}

#[test]
fn unmatched_ends() {
    // Bash at startup, after empty lines and Ctrl+C at the prompt.
    assert_eq!(after("<D;0><A>$ <B>\r\n<D;0><A>$ <B>^C\r\n<D;130><A>$ "), CommandStatus::default());
    // They neither count nor replace the last result.
    assert_eq!(after("<C><D;1><A>$ <B>\r\n<D;0><A>$ <B>\r\n<D><A>$ "), done(1, Some(1)));
}

#[test]
fn interrupted_and_suspended() {
    assert_eq!(after("<A>$ <B>sleep 9\r\n<C>^C<D;130><A>$ "), done(1, Some(130)));
    assert_eq!(after("<A>$ <B>sleep 9\r\n<C>^Z<D;148><A>$ "), done(1, Some(148)));
}

#[test]
fn missing_and_invalid_codes() {
    for end in ["<D>", "<D;>", "<D;x>", "<D;aid=1>", "<D;99999999999>", "<A>", "<P;k=i>"] {
        // Not the code of the command before.
        assert_eq!(after(&format!("<C><D;3><C>{end}")), done(2, None), "{end}");
    }
    // The end was reported after all, but no longer belongs to anything.
    assert_eq!(after("<C><A><D;3>"), done(1, None));
}

#[test]
fn malformed_and_other_marks() {
    for ignored in ["<>", "<DD;0>", "<d;0>", "<Z>", "<B>", "<A;k=s>", "<P;k=r>", "\x1b]133\x07"] {
        assert_eq!(after(&format!("{ignored}<C>{ignored}")), running(1, 0, None), "{ignored}");
    }
}

#[test]
fn duplicate_marks() {
    // As sent by two integrations at once. The first end is the one that counts.
    assert_eq!(after("<C><C>"), running(1, 0, None));
    assert_eq!(after("<C><C>out<D;1><D;0><A><A>$ "), done(1, Some(1)));
}

#[test]
fn changed_prompt() {
    // The prompt lost its marks, the hooks still work.
    assert_eq!(after("<A>$ <C><D;1>new$ <C><D;2>new$ "), done(2, Some(2)));
    // The hooks were removed, the prompt still has marks.
    assert_eq!(after("<C><D;1><A>$ <C>out<A>$ "), done(2, None));
    // Only the start is gone, so the last known result remains.
    assert_eq!(after("<C><D;1><A>$ out<D;0><A>$ "), done(1, Some(1)));
}

#[test]
fn full_screen_applications() {
    let mut shell = Shell::new();
    assert_eq!(shell.feed(&format!("<A>$ <B>vi\r\n<C>{ALT}text")), running(1, 0, None));
    assert_eq!(shell.feed(&format!("{PRIMARY}<D;1><A>$ ")), done(1, Some(1)));
    // Suspended, resumed by another command, and left.
    assert_eq!(shell.feed(&format!("vi\r\n<C>{ALT}{PRIMARY}<D;148><A>$ ")), done(2, Some(148)));
    assert_eq!(shell.feed(&format!("fg\r\n<C>{ALT}{PRIMARY}<D;0><A>$ ")), done(3, Some(0)));
}

#[test]
fn marks_on_the_alternate_screen() {
    // A shell inside of an application does not end the application.
    let mut shell = Shell::new();
    let inner = "<D;0><A>$ <C>out<D;5><A>$ ";
    assert_eq!(shell.feed(&format!("<C>{ALT}{inner}")), running(1, 0, None));
    assert_eq!(shell.feed(PRIMARY), running(1, 0, None));
    // This could belong to the application, or to `tput rmcup` after the application was killed.
    assert_eq!(shell.feed("<D;0><A>$ "), done(1, None));
    // The next command is not affected.
    assert_eq!(shell.feed("<C><D;4><A>$ "), done(2, Some(4)));

    // Without a command, nothing starts.
    assert_eq!(after(&format!("{ALT}{inner}<C>{PRIMARY}<D;0><A>$ ")), CommandStatus::default());
    assert_eq!(after(&format!("{ALT}{inner}{PRIMARY}<C><D;6>")), done(1, Some(6)));
}

#[test]
fn nested_shells() {
    // Without marks, the inner shell is a command like any other.
    assert_eq!(after("<A>$ sh\r\n<C># false\r\n# exit\r\n<D;1><A>$ "), done(1, Some(1)));

    // With marks, its first prompt ends the command that started it.
    let mut shell = Shell::new();
    assert_eq!(shell.feed("<A>$ zsh\r\n<C><A>% "), done(1, None));
    assert_eq!(shell.feed("false\r\n<C><D;1><A>% "), done(2, Some(1)));
    assert_eq!(shell.feed("exit 4\r\n<C>"), running(3, 2, Some(1)));
    assert_eq!(shell.feed("<D;4><A>$ "), done(3, Some(4)));
    // Left with Ctrl+D, so there is no command to end.
    assert_eq!(shell.feed("zsh\r\n<C><A>% <D;1><A>$ "), done(4, None));
}

#[test]
fn reset_forgets_the_running_command() {
    let mut shell = Shell::new();
    shell.feed("<C><D;1><A>$ ");
    let reset = CommandStatus { started: 2, finished: 1, exit_code: Some(1), running: false };
    assert_eq!(shell.feed(&format!("reset\r\n<C>{RESET}")), reset);
    assert_eq!(shell.feed("<D;0><A>$ "), reset);
    // Numbers continue, so that they can still be compared with older ones.
    assert_eq!(shell.feed("<C>"), running(3, 1, Some(1)));
    assert_eq!(shell.feed("<D;0>"), done(3, Some(0)));

    // After an application died on the alternate screen.
    let mut shell = Shell::new();
    let killed = format!("<C>{ALT}<D;137><A>$ reset\r\n<C>{RESET}<D;0><A>$ ");
    assert_eq!(shell.feed(&killed), CommandStatus { started: 1, ..Default::default() });
    assert_eq!(shell.feed("<C><D;7>"), done(2, Some(7)));
}

#[test]
fn many_commands_between_two_looks() {
    let mut shell = Shell::new();
    let seen = shell.feed("<A>$ <C><D;0><A>$ ");
    let now = shell.feed(&"<C>out\r\n<D;9><A>$ ".repeat(5));
    assert_eq!(now.finished - seen.finished, 5);
    assert_eq!(now, done(6, Some(9)));
    // One command ended and another one started, so it looks the same apart from the numbers.
    let seen = shell.feed("<C>");
    let now = shell.feed("<D;9><A>$ <C>");
    assert_eq!((seen.running, seen.exit_code), (now.running, now.exit_code));
    assert!(now.finished > seen.finished && now.started > seen.started);
}

#[test]
fn split_and_synchronized_input() {
    let input = "\x1b[?2026h<C>out<D;12><A>$ \x1b[?2026l<C>";
    assert_eq!(after(input), running(2, 1, Some(12)));
    let input = input.replace('<', "\x1b]133;").replace('>', "\x1b\\");
    let mut shell = Shell::new();
    for byte in input.as_bytes() {
        shell.parser.advance(&mut shell.term, &[*byte]);
    }
    assert_eq!(shell.term.command_status(), running(2, 1, Some(12)));
}

#[test]
fn numbers_never_decrease() {
    // xorshift, since tests should not need a dependency.
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut shell = Shell::new();
    let mut last = CommandStatus::default();
    let pieces = ["<A>", "<B>", "<C>", "<D>", "<D;1>", "<D;x>", ALT, PRIMARY, RESET, "x\r\n"];
    for _ in 0..20_000 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let now = shell.feed(pieces[(state % pieces.len() as u64) as usize]);
        assert!(now.started - last.started <= 1 && now.finished >= last.finished);
        assert!(now.finished <= now.started);
        // A number always stands for the same result.
        assert!(now.finished != last.finished || now.exit_code == last.exit_code);
        assert!(!now.running || now.finished < now.started);
        last = now;
    }
    assert!(last.finished > 100);
}
