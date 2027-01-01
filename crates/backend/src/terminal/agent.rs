//! What a program reports about itself with OSC 7501, and prompts that are
//! typed for it. Typing is only safe when the program waits for a prompt and
//! the user has not begun one.
use super::*;
use crate::agents::Provider;
use alacritty_terminal::term::{Need, State};

/// Agents redraw their input after a paste. Return must not be part of it.
pub const SETTLE: Duration = Duration::from_millis(180);
/// Someone who just typed probably continues.
const QUIET: Duration = Duration::from_secs(3);
/// An agent that received a prompt says within this time that it works on it.
const EXPECT: Duration = Duration::from_secs(20);
/// An agent that does not report its state has probably finished after this.
const STILL: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Program {
    revision: u64,
    /// How many turns it has begun.
    turns: u64,
    pub state: Option<State>,
    pub need: Option<Need>,
    /// A few words about the current work or question.
    pub message: String,
}

impl Program {
    /// Finished or waiting for the first prompt. An error ends a turn, too.
    pub fn resting(&self) -> bool {
        matches!(self.state, Some(State::Idle | State::Done | State::Error))
    }

    pub fn working(&self) -> bool {
        self.state == Some(State::Working)
    }

    pub fn blocked(&self) -> bool {
        self.state == Some(State::Blocked)
    }

    pub fn label(&self) -> &'static str {
        match self.state {
            None => "",
            Some(State::Idle) => "Ready",
            Some(State::Working) => "Working",
            Some(State::Done) => "Done",
            Some(State::Error) => "Failed",
            Some(State::Blocked) => match self.need {
                Some(Need::Permission) => "Needs permission",
                Some(Need::Question) => "Has a question",
                Some(Need::Auth) => "Needs sign-in",
                None => "Needs you",
            },
        }
    }
}

/// How much of an unsent prompt the user has typed. The text is never kept.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Draft {
    len: usize,
    /// Ctrl+U only clears one line.
    lines: usize,
}

impl Draft {
    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn paste(&mut self) {
        self.len += 1;
    }

    /// Returns whether this sent the prompt or cleared it on purpose.
    pub fn type_bytes(&mut self, bytes: &[u8]) -> bool {
        let mut ended = false;
        let mut rest = bytes;
        while let Some((&byte, tail)) = rest.split_first() {
            rest = tail;
            match byte {
                0x1b => rest = self.escape(tail, &mut ended),
                b'\r' | 3 | 4 => {
                    *self = Self::default();
                    ended = true;
                }
                b'\n' => self.newline(),
                21 if self.lines == 0 => *self = Self::default(),
                8 | 23 | 127 => self.len = self.len.saturating_sub(1),
                // Completion, history, paste, undo and an external editor can all add text.
                b'\t' | 7 | 14 | 16 | 18 | 22 | 25 | 31 => self.len = self.len.max(1),
                // Count each character once.
                0..0x20 | 0x80..0xc0 => {}
                _ => self.len += 1,
            }
        }
        ended
    }

    fn newline(&mut self) {
        self.len += 1;
        self.lines += 1;
    }

    /// Consumes the rest of an escape sequence.
    fn escape<'a>(&mut self, bytes: &'a [u8], ended: &mut bool) -> &'a [u8] {
        let (body, last, rest) = match bytes {
            [b'\r' | b'\n', rest @ ..] => {
                self.newline();
                return rest;
            }
            [127 | 8, rest @ ..] => {
                self.len = self.len.saturating_sub(1);
                return rest;
            }
            [b'O', last, rest @ ..] => (&[][..], *last, rest),
            [b'[', rest @ ..] => match rest.iter().position(|b| (0x40..0x7f).contains(b)) {
                Some(end) => (&rest[..end], rest[end], &rest[end + 1..]),
                None => return &[],
            },
            // Alt with a letter moves by words. Escape alone sends nothing else.
            [byte, rest @ ..] if *byte >= 0x20 => return rest,
            _ => return bytes,
        };
        let mut fields = body.split(|b| *b == b';');
        let number = |field: Option<&[u8]>, i: usize| -> Option<u32> {
            std::str::from_utf8(field?.split(|b| *b == b':').nth(i)?)
                .ok()?
                .parse()
                .ok()
        };
        let key = number(fields.next(), 0).unwrap_or(1);
        let modifiers = fields.next();
        let text = fields.next().filter(|text| !text.is_empty());
        // Caps Lock and Num Lock are held as well, but change nothing here.
        let held = number(modifiers, 0).unwrap_or(1).saturating_sub(1) & 0x3f;
        // A released key does nothing.
        if number(modifiers, 1) == Some(3) {
            return rest;
        }
        let control = held & 4 != 0;
        let (last, key) = match (last, key) {
            // An older form of the same keys.
            (b'~', 27) => (b'u', number(text, 0).unwrap_or(0)),
            (b'u', _) if let Some(text) = text => {
                self.len += text.split(|b| *b == b':').count();
                return rest;
            }
            other => other,
        };
        match (last, key) {
            // The last prompt comes back.
            (b'A', _) => self.len = self.len.max(1),
            (b'u', 13 | 57414) if held == 0 => {
                *self = Self::default();
                *ended = true;
            }
            (b'u', 13 | 57414) => self.newline(),
            (b'u', 99 | 100) if control => {
                *self = Self::default();
                *ended = true;
            }
            (b'u', 106) if control => self.newline(),
            (b'u', 117) if control && self.lines == 0 => *self = Self::default(),
            (b'u', 127) | (b'~', 3) => self.len = self.len.saturating_sub(1),
            (b'u', 9 | 103 | 110 | 112 | 114 | 118 | 121) if control || key == 9 && held == 0 => {
                self.len = self.len.max(1);
            }
            // Text of a layout that only sends key codes.
            (b'u', 32..=126 | 160..=57343) if held & !1 == 0 => self.len += 1,
            _ => {}
        }
        rest
    }
}

/// A prompt that was typed and has not been noticed yet.
pub(super) struct Typed {
    at: Instant,
    revision: u64,
    keys: u64,
    /// How often a short text was on the screen before.
    seen: usize,
}

/// Agents abbreviate long text to a note like [Pasted text #1 +12 lines].
const ABBREVIATED: &str = "Pasted";

/// Text with this many letters is not on the screen by chance.
const UNIQUE: usize = 24;

/// How often a screen shows the end of a text. Agents wrap it and draw a frame
/// around it, so only its letters count.
fn sightings(screen: &str, text: &str) -> usize {
    let squeeze = |s: &str| -> String { s.chars().filter(|c| c.is_alphanumeric()).collect() };
    let text = squeeze(text);
    let screen = squeeze(screen);
    let tail = text.char_indices().rev().nth(UNIQUE - 1);
    let tail = tail.map_or(0, |(i, _)| i);
    let whole = match &text[tail..] {
        "" => 0,
        tail => screen.matches(tail).count(),
    };
    whole + screen.matches(ABBREVIATED).count()
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Hold {
    /// The program is busy, asks something or does not report its state.
    Program,
    /// The user has an unsent prompt.
    Draft,
}

impl Terminal {
    /// Read the latest report. Returns whether anything visible changed.
    pub fn refresh_program(&mut self) -> bool {
        // Whoever has the process also reads its reports.
        if self.remote.is_some() {
            return false;
        }
        let program = {
            let term = self.term.lock();
            let status = term.program_status();
            if status.revision() == self.program.revision {
                return false;
            }
            let blocked = status.records().iter().find(|r| r.state == State::Blocked);
            let record = blocked.or(status.root());
            if self.cli.is_none() {
                self.cli = status
                    .root()
                    .and_then(|r| r.app.as_deref())
                    .and_then(Provider::from_app);
            }
            Program {
                revision: status.revision(),
                turns: status.turns(),
                state: record.map(|r| r.state),
                need: record.and_then(|r| r.need),
                message: record
                    .and_then(|r| r.message.as_deref())
                    .map(clean_label)
                    .unwrap_or_default(),
            }
        };
        let focused = self.term.lock().is_focused;
        self.activity.report(program.state, focused);
        self.turns_begun |= program.turns != self.program.turns;
        let visible = |p: &Program| (p.state, p.need, p.message.clone());
        let changed = visible(&program) != visible(&self.program);
        self.program = program;
        changed
    }

    /// The state of an agent that has no other way to tell. A word that is not
    /// part of the protocol changes nothing.
    pub fn report(&self, state: &str, need: Option<&str>) {
        let kind = need.map(|n| format!(":kind={n}")).unwrap_or_default();
        let body = format!("state={state}{kind}");
        let mut parser: alacritty_terminal::vte::ansi::Processor = Default::default();
        let sane = |c: char| c.is_ascii_lowercase() || matches!(c, '=' | ':');
        if body.chars().all(sane) {
            let sequence = format!("\x1b]7501;{body}\x07");
            parser.advance(&mut *self.term.lock(), sequence.as_bytes());
        }
    }

    /// Nothing on the screen has moved for a while. Agents animate their work.
    pub fn quiet(&self) -> bool {
        match &self.remote {
            Some(remote) => remote.facts.quiet,
            None => self.last_output.elapsed() >= STILL,
        }
    }

    /// The shell is back, so whatever ran before can no longer be asked.
    pub(super) fn end_program(&mut self) {
        self.left |= self.cli.take().is_some();
        self.launched_cli = None;
        self.conversation = None;
        self.worker_folder = None;
        self.starting_after = None;
        self.typed = None;
        self.draft = Draft::default();
        self.term.lock().end_program();
        let term = self.term.lock();
        self.program = Program {
            revision: term.program_status().revision(),
            turns: term.program_status().turns(),
            ..Program::default()
        };
        drop(term);
        self.activity.report(None, true);
    }

    /// Keys pressed by the user, for the difference between a prompt that was
    /// typed for the agent and one that it already takes care of.
    pub(super) fn note_input(&mut self, bytes: &[u8]) {
        self.keys += 1;
        self.last_key = Some(Instant::now());
        self.sent_by_user |= self.draft.type_bytes(bytes);
    }

    /// Whether an agent has ended since the last call.
    pub fn take_left(&mut self) -> bool {
        std::mem::take(&mut self.left)
    }

    /// Whether the user has sent something since the last call.
    pub fn take_sent(&mut self) -> bool {
        std::mem::take(&mut self.sent_by_user)
    }

    /// Whether the agent has begun a turn since the last call, even if that is
    /// already over.
    pub fn take_begun(&mut self) -> bool {
        std::mem::take(&mut self.turns_begun)
    }

    /// Counts reports. The user's keys count for a program without any.
    fn change_count(&self) -> u64 {
        match self.program.state {
            Some(_) => self.program.revision,
            None => self.keys,
        }
    }

    /// A prompt is on its way that the program has not reacted to.
    pub fn expecting(&self) -> bool {
        if let Some(remote) = &self.remote {
            return remote.facts.expecting;
        }
        self.typed
            .as_ref()
            .is_some_and(|t| t.revision == self.change_count() && t.at.elapsed() < EXPECT)
    }

    /// Whether text would become the next prompt of an agent, and only that.
    pub fn ready_for_prompt(&self) -> Result<(), Hold> {
        if let Some(remote) = &self.remote {
            return remote.facts.ready;
        }
        let program = self.master.is_some()
            && self.pending_cli.is_none()
            && self.starting_after.is_none()
            && self.cli.is_some()
            && (self.program.resting() || self.program.state.is_none() && self.quiet())
            && !self.refuses()
            && !self.expecting()
            && self.mode().contains(TermMode::BRACKETED_PASTE);
        if !program {
            return Err(Hold::Program);
        }
        let quiet = self.last_key.is_none_or(|at| at.elapsed() >= QUIET);
        if !self.draft.is_empty() || !quiet || self.copy.is_some() || !self.held.borrow().is_empty()
        {
            return Err(Hold::Draft);
        }
        Ok(())
    }

    /// Types a prompt without sending it. The view, the selection and the
    /// marks belong to the user and stay as they are.
    pub fn type_prompt(&mut self, text: String) {
        self.typed = Some(Typed {
            at: Instant::now(),
            revision: self.change_count(),
            keys: self.keys,
            seen: match text.chars().filter(|c| c.is_alphanumeric()).count() {
                0..UNIQUE => sightings(&self.text(None), &text),
                _ => 0,
            },
        });
        self.deliver_bytes(encode_paste(text, self.mode()));
    }

    /// Whether the text arrived in the input of the program. A dialog without
    /// a status could have swallowed it, and Return would then confirm that.
    pub fn shows_prompt(&self, text: &str) -> bool {
        // A short answer like "yes" may already be somewhere on the screen.
        let before = self.typed.as_ref().map_or(0, |typed| typed.seen);
        sightings(&self.text(None), text) > before
    }

    /// Presses Return, or once more if the agent has not noticed the first one.
    /// Returns whether the text is still on its way to the agent.
    pub fn submit_prompt(&mut self, again: bool) -> bool {
        self.refresh_program();
        let Some(typed) = &self.typed else {
            return true;
        };
        let noticed = typed.revision != self.change_count();
        // An agent without a status could ask for a permission by now.
        if again && (noticed || self.program.state.is_none()) {
            return true;
        }
        // The user went on from here and decides when to send it.
        if typed.keys != self.keys {
            return true;
        }
        if self.program.blocked() {
            return false;
        }
        self.deliver_bytes(b"\r".to_vec());
        true
    }

    /// Nothing more is typed until the program reports a change or the user
    /// presses a key there, such as the answer to a question.
    pub fn refuse_prompt(&mut self) {
        self.typed = None;
        self.refused = Some((self.program.revision, self.keys));
        // Whatever it shows instead is for the user, although it says nothing.
        let focused = self.term.lock().is_focused;
        self.activity.report(Some(State::Blocked), focused);
    }

    pub fn refuses(&self) -> bool {
        match &self.remote {
            Some(remote) => remote.facts.refuses,
            None => self.refused == Some((self.program.revision, self.keys)),
        }
    }

    /// End the current turn as the user would.
    pub fn interrupt(&mut self) {
        let escape = crate::keys::Keystroke::parse("escape").expect("a valid key");
        self.deliver_bytes(crate::input::key_event(
            &escape,
            None,
            self.mode(),
            false,
            false,
        ));
    }

    /// Input from another program, never mixed with the user's own.
    pub fn send_keys(&mut self, bytes: Vec<u8>) {
        self.deliver_bytes(bytes);
    }

    /// The live screen as text, or up to `lines` lines that end with it.
    pub fn text(&self, lines: Option<usize>) -> String {
        let term = self.term.lock();
        let end = term.bottommost_line();
        let start = match lines {
            None => Line(0),
            Some(_) => term.topmost_line(),
        };
        let text = term.bounds_to_string(
            Point::new(start, Column(0)),
            Point::new(end, term.last_column()),
        );
        let text = text.trim_end();
        let skip = lines.map_or(0, |n| text.lines().count().saturating_sub(n));
        let mut result = String::with_capacity(text.len());
        for line in text.lines().skip(skip) {
            result.push_str(line.trim_end());
            result.push('\n');
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(bytes: &[&[u8]]) -> (usize, bool) {
        let mut draft = Draft::default();
        let mut ended = false;
        for bytes in bytes {
            ended = draft.type_bytes(bytes);
        }
        (draft.len, ended)
    }

    #[test]
    fn a_draft_lasts_until_it_is_sent_or_erased() {
        assert_eq!(typed(&[b"h", b"i"]), (2, false));
        assert_eq!(typed(&[b"h", b"i", b"\r"]), (0, true));
        assert_eq!(typed(&["日本".as_bytes(), b"\x7f"]), (1, false));
        assert_eq!(typed(&[b"hi", b"\x03"]), (0, true));
        assert_eq!(typed(&[b"hi", b"\x15"]), (0, false));
        assert_eq!(typed(&[b"\x7f", b"\x7f", b"a"]), (1, false));
        // Ctrl+U leaves the lines above.
        assert_eq!(typed(&[b"a", b"\x1b\r", b"b", b"\x15"]).0, 3);
        assert_eq!(typed(&[b"a", b"\x1b[13;2u"]), (2, false));
    }

    #[test]
    fn keys_that_do_not_type_leave_an_empty_prompt_empty() {
        for key in [
            &b"\x1b"[..],
            b"\x1b[27u",
            b"\x1b[B",
            b"\x1b[C",
            b"\x1bOD",
            b"\x1b[Z",
            b"\x1bb",
            b"\x1b[1;5C",
            b"\x1b[5~",
            b"\x1b[97;1:3u",
            b"\x1b[13;1:3u",
            b"\x1b[57441;2u",
            b"\x0c",
            b"\x1b[111;5u",
        ] {
            assert_eq!(typed(&[key]), (0, false), "{key:?}");
            assert_eq!(typed(&[b"a", key]), (1, false), "{key:?}");
        }
        // These can bring back a former prompt or paste an image.
        for key in [
            &b"\x1b[A"[..],
            b"\x1bOA",
            b"\t",
            b"\x16",
            b"\x1b[118;5u",
            b"\x1b[9u",
        ] {
            assert_eq!(typed(&[key]).0, 1, "{key:?}");
        }
    }

    #[test]
    fn extended_keys_count_like_their_plain_forms() {
        assert_eq!(
            typed(&[b"\x1b[97u", b"\x1b[98;2u", b"\x1b[98;1:3u"]),
            (2, false)
        );
        assert_eq!(typed(&[b"ab", b"\x1b[127;1:2u"]), (1, false));
        assert_eq!(typed(&[b"ab", b"\x1b[13u"]), (0, true));
        assert_eq!(typed(&[b"ab", b"\x1b[99;5u"]), (0, true));
        assert_eq!(typed(&[b"ab", b"\x1b[117;5u"]), (0, false));
        assert_eq!(typed(&[b"ab", b"\x1b[106;5u"]), (3, false));
        // Locks count as modifiers, and text can come along or without a key.
        assert_eq!(typed(&[b"ab", b"\x1b[13;129u"]), (0, true));
        assert_eq!(typed(&[b"\x1b[97;1;97u", b"\x1b[0;;228:246u"]), (3, false));
        assert_eq!(typed(&[b"ab", b"\x1b[27;5;99~"]), (0, true));
        assert_eq!(typed(&[b"ab", b"\x1b[27;2;13~"]), (3, false));
    }
}
