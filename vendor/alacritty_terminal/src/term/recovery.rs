//! Interrupted full-screen jobs can strand both a screen and its input modes.
//! Only the original shell regaining the PTY can initiate automatic recovery.
//! Never commit it until the entire burst has been parsed, since an orderly
//! screen restore can still be queued behind an editor's last mode changes.

use std::mem;

use crate::term::cell::LineLength;

use super::{ansi, Cell, Dimensions, EventListener, Handler, Line, SemanticPrompt, Term, TermMode};

#[derive(Default)]
pub(super) struct Recovery {
    /// A program may never pop the titles it pushed before dying.
    title: Option<String>,
    title_depth: usize,
    /// A distinct foreground job opened the alternate screen.
    pub(super) job: bool,
    /// The job left input reporting on, seen once the shell was back.
    stranded: bool,
    /// The shell itself reported that a signal or lost connection ended it.
    confirmed: bool,
    /// Everything on the alternate screen was written by the shell, from the top.
    scratch: bool,
    /// Commit once the PTY is drained.
    pending: bool,
    exit: Option<i32>,
    /// The cursor got to its column with a carriage return, not by address.
    returned: bool,
}

impl Recovery {
    pub(super) fn enter(title: Option<String>, title_depth: usize) -> Self {
        Self { title, title_depth, ..Self::default() }
    }

    /// Full-screen programs address rows. A shell prompt only returns.
    pub(super) fn note_goto(&mut self, new_row: bool) {
        self.returned = false;
        if new_row && !self.pending && !self.confirmed {
            self.scratch = false;
        }
    }

    pub(super) fn note_return(&mut self) {
        self.returned = true;
    }

    pub(super) fn note_linefeed(&mut self) {
        self.returned = false;
    }

    /// Bracketed paste went off. That is no prompt, unless a status said so.
    pub(super) fn cancel(&mut self) {
        if !self.confirmed {
            self.pending = false;
            self.scratch = false;
        }
    }
}

impl<T> Term<T> {
    /// Leave interactive input modes without erasing the main screen or
    /// scrollback. Do not take away bracketed paste from a live prompt.
    pub fn reset_input(&mut self)
    where
        T: EventListener,
    {
        if self.mode.contains(TermMode::ALT_SCREEN) {
            self.leave_interrupted_screen();
        }
        self.inactive_keyboard_mode_stack.clear();
        self.reset_modes();
        self.command_status.running = false;
    }

    /// Changes whenever the terminal did something that depends on the processes behind it. A
    /// copy that only parses the same output needs a new snapshot then.
    pub fn recoveries(&self) -> u64 {
        self.recoveries
    }

    /// Whether to look for more output before `finish_pty_read`.
    pub fn recovery_pending(&self) -> bool {
        self.recovery.pending
    }

    fn reset_modes(&mut self) {
        self.keyboard_mode_stack.clear();
        self.mode &= TermMode::VI | TermMode::ALT_SCREEN | TermMode::BRACKETED_PASTE;
        self.mode.insert(TermMode::default());
        self.scroll_region = Line(0)..Line(self.screen_lines() as i32);
        self.active_charset = Default::default();
        self.grid.cursor.charsets = Default::default();
        self.grid.cursor.template = Cell::default();
        self.cursor_style = None;
        self.mark_fully_damaged();
    }

    /// The job is gone. Give the shell a clean alternate screen, so that all
    /// text and modes from here on are its own.
    fn start_scratch(&mut self) {
        self.recoveries += 1;
        self.reset_modes();
        self.grid.cursor = Default::default();
        self.grid.reset_region(..);
        self.recovery.scratch = true;
    }
}

impl<T: EventListener> Term<T> {
    /// The shell may set a new title with its prompt, either before or
    /// after enabling bracketed paste. That takes precedence over the old one.
    pub(super) fn note_title(&mut self, title: &Option<String>) {
        if self.recovery.pending
            || self.recovery.job && self.event_proxy.shell_in_foreground() == Some(true)
        {
            self.recovery.title.clone_from(title);
        }
    }

    fn leave_interrupted_screen(&mut self) {
        self.recoveries += 1;
        let title = self.recovery.title.take();
        self.title_stack.truncate(self.recovery.title_depth);
        self.swap_alt();
        if self.title != title {
            self.set_title(title);
        }
    }

    fn is_stranded(&mut self) -> bool {
        let reports = TermMode::MOUSE_MODE
            | TermMode::KITTY_KEYBOARD_PROTOCOL
            | TermMode::MODIFY_OTHER_KEYS_1
            | TermMode::MODIFY_OTHER_KEYS_2
            | TermMode::FOCUS_IN_OUT
            | TermMode::REPORT_COLOR_SCHEME;
        let recovery = &self.recovery;
        let stranded = recovery.confirmed
            || recovery.job && (recovery.stranded || self.mode.intersects(reports));
        if !stranded || self.event_proxy.shell_in_foreground() != Some(true) {
            return false;
        }
        self.recovery.stranded = true;
        true
    }

    /// A command typed ahead can open its screen before the shell's is gone.
    pub(super) fn note_job_screen(&mut self) {
        // The next program may have exited by the time we parse its
        // entry sequence. Its screen is never part of the shell prompt.
        if self.recovery.scratch {
            let title = self.recovery.title.take();
            self.recovery = Recovery::enter(title, self.recovery.title_depth);
            self.recovery.job = true;
        }
    }

    /// ZLE returns and erases to the end of the display before its prompt,
    /// and enables bracketed paste after it.
    pub(super) fn note_prompt_clear(&mut self, mode: &ansi::ClearMode) {
        if matches!(mode, ansi::ClearMode::Below)
            && mem::take(&mut self.recovery.returned)
            && self.grid.cursor.point.column == 0
            && !self.recovery.pending
            && !self.recovery.confirmed
            && self.is_stranded()
        {
            self.start_scratch();
        }
    }

    /// Returns whether the mark was kept.
    pub(super) fn note_job_exit(&mut self, mark: SemanticPrompt, code: Option<i32>) -> bool {
        if mark == SemanticPrompt::OutputEnd
            && self.command_status.running
            && !self.recovery.confirmed
            && self.event_proxy.shell_in_foreground() == Some(true)
        {
            self.recovery.exit = code;
            // A stopped job may resume and repaint its screen without
            // entering it again. Linux reports SIGSTOP through SIGTTOU
            // as 128 + 19..=22. Leave that screen in the job's hands.
            if cfg!(target_os = "linux") && matches!(code, Some(147..=150)) {
                self.recovery.job = false;
                self.recovery.cancel();
                return true;
            }
            if matches!(code, Some(128..=255)) {
                self.start_scratch();
                self.recovery.confirmed = true;
                self.recovery.pending = true;
                return true;
            }
        }
        if !self.recovery.scratch {
            return false;
        }
        let cursor = &self.grid.cursor;
        let column = cursor.point.column + usize::from(cursor.input_needs_wrap);
        let line = cursor.point.line;
        self.grid[line].marks.set(mark, column);
        true
    }

    /// Without shell integration, the line editor enabling bracketed paste
    /// is only a hint. Require both job control and stranded input reporting.
    pub(super) fn note_shell_paste(&mut self) {
        if !self.recovery.pending && self.is_stranded() {
            // Readline draws after enabling bracketed paste.
            if !self.recovery.scratch {
                self.start_scratch();
            }
            self.recovery.pending = true;
        }
    }

    /// Called by the PTY reader after draining the input and synchronized
    /// updates. A normal alternate-screen exit cancels this in `swap_alt`.
    pub fn finish_pty_read(&mut self) {
        if !mem::take(&mut self.recovery.pending)
            || self.event_proxy.shell_in_foreground() != Some(true)
        {
            return;
        }

        let exit = self.recovery.exit;
        let cursor = self.grid.cursor.clone();
        let keyboard = mem::take(&mut self.keyboard_mode_stack);
        self.leave_interrupted_screen();
        self.inactive_keyboard_mode_stack.clear();
        self.keyboard_mode_stack = keyboard;
        self.sync_keyboard_mode();
        self.grid.cursor.template = cursor.template;
        self.grid.cursor.charsets = cursor.charsets;

        // An idle prompt means that the command is over, whatever its status.
        if self.command_status.running {
            self.command_marks_ignored &= exit.is_none();
            self.semantic_prompt(SemanticPrompt::OutputEnd, exit);
        }

        // If no prompt has arrived yet, the next read will draw it directly
        // onto the primary screen.
        let end = cursor.point;
        let first = &self.inactive_grid[Line(0)];
        if end == Default::default() && first.line_length() == 0 && first.marks.is_empty() {
            return;
        }
        for row in 0..=end.line.0 {
            if row != 0 || self.grid.cursor.point.column != 0 {
                self.linefeed();
            }
            let line = self.grid.cursor.point.line;
            // The end of the output is marked where the prompt starts.
            let mut marks = self.grid[line].marks;
            mem::swap(&mut self.grid[line], &mut self.inactive_grid[Line(row)]);
            marks.append(self.grid[line].marks, 0);
            self.grid[line].marks = marks;
        }
        self.grid.cursor.point.column = end.column;
        self.grid.cursor.input_needs_wrap = cursor.input_needs_wrap;
    }
}
