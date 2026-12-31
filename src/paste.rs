//! Pastes arrive when the program that owns the clipboard sends them, which may take seconds or
//! never happen. Meanwhile every pane stays usable, and whatever is typed into the pane that
//! waits is held back, so that it still follows the text it was typed after.
use std::{collections::VecDeque, path::PathBuf, time::Duration};

use gpui::{ClipboardItem, ClipboardReadError, Context, Task};
use smol::future;

use crate::{input::clean_paste, layout::Id, workspace::Workspace};

/// After this long, say what the pane is waiting for and offer to cancel it.
const NOTICE: Duration = Duration::from_millis(500);

pub type Read = Task<Result<Option<ClipboardItem>, ClipboardReadError>>;

/// A paste belongs to an interactive job as well as to its terminal.
/// Keep that information until the last earlier transfer has finished.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PasteTarget {
    pub group: Option<u32>,
    pub full_screen: bool,
    pub silent_line: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    target: PasteTarget,
    sequence: u64,
    selection: Selection,
}

impl Ticket {
    pub fn message(self) -> &'static str {
        if self.selection == Selection::Files {
            "Waiting for file paths"
        } else {
            "Waiting for clipboard"
        }
    }
}

/// The platform normally hands us one owned UTF-8 string. Take that
/// allocation with us, including when the clipboard is many megabytes.
fn text_from(mut item: ClipboardItem) -> Option<String> {
    match item.entries.as_mut_slice() {
        [gpui::ClipboardEntry::String(text)] => {
            (!text.text.is_empty()).then(|| std::mem::take(&mut text.text))
        }
        [gpui::ClipboardEntry::ExternalPaths(files)] => shell_words(files.paths()),
        _ => item.text(),
    }
}

/// A path becomes a single shell word. Backslash quoting outside strings
/// works for Bash, Zsh and Fish, including quotes and literal backslashes.
/// Never turn a newline or other control character in a filename into a key.
fn shell_words(paths: &[PathBuf]) -> Option<String> {
    let mut words = String::new();
    for path in paths {
        let name = path.to_str()?;
        if !path.is_absolute() || name.chars().any(char::is_control) {
            return None;
        }
        for c in name.chars() {
            if c.is_whitespace()
                || (c.is_ascii() && !c.is_alphanumeric() && !"/._-+,:@%".contains(c))
            {
                words.push('\\');
            }
            words.push(c);
        }
        words.push(' ');
    }
    (!words.is_empty()).then_some(words)
}

/// Receive and clean off-thread. A stalled transfer should announce itself
/// once without the need to poll the clipboard or keep animating the window.
pub async fn receive(
    read: Read,
    clean: fn(String) -> String,
    cx: &mut gpui::AsyncApp,
    slow: impl FnOnce(&mut gpui::AsyncApp),
) -> Result<String, ClipboardReadError> {
    let mut text = cx.background_executor().spawn(async move {
        let text = read
            .await?
            .and_then(text_from)
            .ok_or(ClipboardReadError::UnsupportedContent)?;
        Ok(clean(text))
    });
    let timer = cx.background_executor().timer(NOTICE);
    let quick = future::or(async { Some((&mut text).await) }, async {
        timer.await;
        None
    })
    .await;
    if let Some(result) = quick {
        result
    } else {
        slow(cx);
        text.await
    }
}

pub const MAX_PENDING: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Clipboard,
    Primary,
    Files,
}

#[derive(Debug, PartialEq)]
pub enum Input {
    /// Text for the program, cleaned but not yet encoded for its current mode.
    Paste(String, PasteTarget),
    /// Keys. They may depend on the paste before them: Return after a command's missing
    /// argument must not run the command without it.
    Typed(Vec<u8>),
    /// Key releases, mouse and focus reports, which a program needs either way.
    Report(Vec<u8>),
}

enum Item<T> {
    Waiting {
        ticket: Ticket,
        slow: bool,
        _read: T,
    },
    Ready(Input),
}

/// One terminal's input since its oldest unfinished paste. `T` keeps a paste's read going.
pub struct Queue<T> {
    items: VecDeque<Item<T>>,
    next: u64,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
            next: 0,
        }
    }
}

impl<T> Queue<T> {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Discard pending transfers and the input queued behind them. Keep the
    /// sequence counter so a late response cannot match a new paste.
    pub fn cancel_all(&mut self) {
        self.items.clear();
    }

    /// Don't start an unlimited number of parallel transfers if an owner stalls.
    pub fn full(&self) -> bool {
        self.items
            .iter()
            .filter(|item| matches!(item, Item::Waiting { .. } | Item::Ready(Input::Paste(..))))
            .take(MAX_PENDING)
            .count()
            == MAX_PENDING
    }

    pub fn wait(
        &mut self,
        selection: Selection,
        target: PasteTarget,
        start: impl FnOnce(Ticket) -> T,
    ) -> Ticket {
        let ticket = Ticket {
            target,
            sequence: self.next,
            selection,
        };
        self.next += 1;
        self.items.push_back(Item::Waiting {
            ticket,
            slow: false,
            _read: start(ticket),
        });
        ticket
    }

    /// Hold input back behind the pastes that are waiting.
    pub fn push(&mut self, input: Input) {
        self.items.push_back(Item::Ready(input));
    }

    fn position(&self, wanted: Ticket) -> Option<usize> {
        self.items
            .iter()
            .position(|i| matches!(i, Item::Waiting { ticket, .. } if *ticket == wanted))
    }

    pub fn set_slow(&mut self, ticket: Ticket) {
        if let Some(i) = self.position(ticket)
            && let Item::Waiting { slow, .. } = &mut self.items[i]
        {
            *slow = true;
        }
    }

    /// The oldest paste, if the user has been told that it is slow.
    pub fn slow(&self) -> Option<Ticket> {
        match self.items.front() {
            Some(Item::Waiting { ticket, slow, .. }) if *slow => Some(*ticket),
            _ => None,
        }
    }

    /// A paste arrived. Returns the input that can now be sent.
    pub fn finish(&mut self, ticket: Ticket, text: String) -> Vec<Input> {
        if let Some(i) = self.position(ticket) {
            self.items[i] = Item::Ready(Input::Paste(text, ticket.target));
        }
        self.release()
    }

    /// A paste will never arrive. Forget what was typed or pasted after it. Returns the input that
    /// can now be sent, and whether anything was forgotten.
    pub fn fail(&mut self, ticket: Ticket) -> (Vec<Input>, bool) {
        let mut lost = false;
        if let Some(i) = self.position(ticket) {
            let later = self.items.split_off(i);
            for item in later.into_iter().skip(1) {
                match item {
                    Item::Ready(Input::Report(_)) => self.items.push_back(item),
                    _ => lost = true,
                }
            }
        }
        (self.release(), lost)
    }

    fn release(&mut self) -> Vec<Input> {
        let mut ready = vec![];
        while let Some(Item::Ready(_)) = self.items.front() {
            if let Some(Item::Ready(input)) = self.items.pop_front() {
                ready.push(input);
            }
        }
        ready
    }
}

impl Workspace {
    /// Pin a paste to the terminal that requested it, even if focus moves.
    /// An unassigned primary selection lets Shift+Insert behave as a key.
    pub fn paste(&mut self, id: Id, selection: Selection, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.terms.get_mut(&id) else {
            return true;
        };
        if !t.accepts_paste() {
            return true;
        }
        if t.paste_queue_full() {
            t.paste_error = Some("Too many pending pastes");
            cx.notify();
            return true;
        }
        let read = match selection {
            Selection::Primary => {
                let read = cx.global::<gpui_platform_linux::Desktop>().primary();
                if read.is_ready() {
                    match smol::block_on(read) {
                        Ok(None) => return false,
                        result => Task::ready(result),
                    }
                } else {
                    read
                }
            }
            Selection::Clipboard => cx.read_from_clipboard_async(),
            // Reserve the position in the input queue at release time.
            Selection::Files => match self.remote.files.take() {
                Some(files) => Task::ready(Ok(Some(ClipboardItem {
                    entries: vec![gpui::ClipboardEntry::ExternalPaths(files)],
                }))),
                None => cx.global::<gpui_platform_linux::Desktop>().dropped_files(),
            },
        };
        t.wait_for_paste(selection, |ticket| {
            cx.spawn(async move |desk, cx| {
                let result = receive(read, clean_paste, cx, |cx| {
                    let _ = desk.update(cx, |desk, cx| {
                        if let Some(t) = desk.terms.get_mut(&id) {
                            t.set_paste_slow(ticket);
                            cx.notify();
                        }
                    });
                })
                .await;
                let _ = desk.update(cx, |desk, cx| {
                    let Some(t) = desk.terms.get_mut(&id) else {
                        return;
                    };
                    match result {
                        Ok(text) => t.finish_paste(ticket, text),
                        Err(error) => {
                            let lost = t.fail_paste(ticket);
                            t.paste_error = Some(failure(selection, error, lost));
                        }
                    }
                    cx.notify();
                });
            })
        });
        cx.notify();
        true
    }
}

fn failure(selection: Selection, error: ClipboardReadError, discarded: bool) -> &'static str {
    if discarded {
        return "Paste failed. Later keys discarded";
    }
    if selection == Selection::Files {
        return match error {
            ClipboardReadError::UnsupportedContent => "Drop needs local file paths",
            _ => "File paths unavailable",
        };
    }
    match error {
        ClipboardReadError::UnsupportedContent => "Cannot paste this content",
        _ => "Clipboard unavailable",
    }
}

#[cfg(test)]
mod tests {
    use super::{Input::*, *};
    use std::rc::Rc;

    fn typed(s: &str) -> Input {
        Typed(s.into())
    }

    fn waiting(queue: &mut Queue<Rc<()>>, read: &Rc<()>) -> Ticket {
        queue.wait(Selection::Clipboard, PasteTarget::default(), |_| {
            read.clone()
        })
    }

    #[test]
    fn an_input_reset_retires_pending_pastes_and_their_later_keys() {
        let (mut queue, read) = (Queue::default(), Rc::new(()));
        let stale = waiting(&mut queue, &read);
        queue.push(typed("\r"));
        queue.cancel_all();
        assert!(queue.is_empty());
        assert_eq!(Rc::strong_count(&read), 1);
        let next = waiting(&mut queue, &read);
        assert_ne!(stale, next);
        assert_eq!(queue.finish(stale, "old".into()), []);
        assert_eq!(
            queue.finish(next, "new".into()),
            [Paste("new".into(), PasteTarget::default())]
        );
    }

    #[test]
    fn input_follows_the_paste_it_was_typed_after() {
        let (mut queue, read) = (Queue::default(), Rc::new(()));
        let first = waiting(&mut queue, &read);
        queue.push(typed("a"));
        let second = waiting(&mut queue, &read);
        queue.push(typed("b"));
        queue.push(Paste("own".into(), PasteTarget::default()));
        // The later paste arrives first.
        assert_eq!(queue.finish(second, "two".into()), []);
        assert!(!queue.is_empty());
        assert_eq!(
            queue.finish(first, "one".into()),
            [
                Paste("one".into(), PasteTarget::default()),
                typed("a"),
                Paste("two".into(), PasteTarget::default()),
                typed("b"),
                Paste("own".into(), PasteTarget::default())
            ]
        );
        assert!(queue.is_empty());
        assert_eq!(Rc::strong_count(&read), 1);
    }

    #[test]
    fn a_paste_waiting_for_an_earlier_transfer_remembers_its_own_program() {
        let mut queue = Queue::default();
        let prompt = PasteTarget::default();
        let job = PasteTarget {
            group: Some(42),
            full_screen: true,
            silent_line: false,
        };
        let first = queue.wait(Selection::Primary, prompt, |_| ());
        let second = queue.wait(Selection::Clipboard, job, |_| ());
        queue.push(typed("\r"));
        assert_eq!(queue.finish(second, "second".into()), []);
        assert_eq!(
            queue.finish(first, "first".into()),
            [
                Paste("first".into(), prompt),
                Paste("second".into(), job),
                typed("\r")
            ]
        );
    }

    #[test]
    fn nothing_typed_after_a_failed_paste_runs() {
        let (mut queue, read) = (Queue::default(), Rc::new(()));
        let first = waiting(&mut queue, &read);
        queue.push(typed("kept"));
        let failed = waiting(&mut queue, &read);
        queue.push(typed("\r"));
        queue.push(Report("release".into()));
        let later = waiting(&mut queue, &read);
        assert_eq!(queue.fail(failed), (vec![], true));
        // The later read was cancelled. Even if it had just finished, its text is not wanted.
        assert_eq!(Rc::strong_count(&read), 2);
        assert_eq!(queue.finish(later, "late".into()), []);
        assert_eq!(
            queue.finish(first, "one".into()),
            [
                Paste("one".into(), PasteTarget::default()),
                typed("kept"),
                Report("release".into())
            ]
        );
        assert!(queue.is_empty());
    }

    #[test]
    fn a_slow_owner_cannot_hold_unlimited_concurrent_pastes() {
        let (mut queue, read) = (Queue::default(), Rc::new(()));
        let first = waiting(&mut queue, &read);
        for _ in 1..MAX_PENDING {
            assert!(!queue.full());
            let next = waiting(&mut queue, &read);
            assert!(queue.finish(next, "more".into()).is_empty());
        }
        assert!(queue.full());
        assert_eq!(queue.fail(first), (vec![], true));
        assert!(queue.is_empty());
    }

    #[test]
    fn only_an_announced_paste_is_slow() {
        let (mut queue, read) = (Queue::default(), Rc::new(()));
        let ticket = waiting(&mut queue, &read);
        assert_eq!(queue.slow(), None);
        queue.set_slow(ticket);
        assert_eq!(queue.slow(), Some(ticket));
        assert_eq!(queue.fail(ticket), (vec![], false));
        assert_eq!(queue.slow(), None);
        queue.set_slow(ticket);
        assert!(queue.is_empty());
    }

    #[test]
    fn slow_drop_and_clipboard_identify_the_front_transfer() {
        let mut queue = Queue::default();
        let files = queue.wait(Selection::Files, PasteTarget::default(), |_| ());
        let text = queue.wait(Selection::Clipboard, PasteTarget::default(), |_| ());
        queue.set_slow(text);
        queue.set_slow(files);
        assert_eq!(queue.slow().unwrap().message(), "Waiting for file paths");
        queue.finish(files, "/tmp/file ".into());
        assert_eq!(queue.slow().unwrap().message(), "Waiting for clipboard");
    }

    #[test]
    fn quote_each_word_without_appending_an_enter() {
        let paths = [
            "/home/dev/lib.rs",
            "/tmp/two words",
            "/tmp/x & y; $(example) 'a'*.txt",
            "/tmp/昼の 🌙.png",
            r#"/tmp/\"backslash\""#,
        ]
        .map(PathBuf::from);
        let words = shell_words(&paths).unwrap();
        assert_eq!(
            words,
            r#"/home/dev/lib.rs /tmp/two\ words /tmp/x\ \&\ y\;\ \$\(example\)\ \'a\'\*.txt /tmp/昼の\ 🌙.png /tmp/\\\"backslash\\\" "#
        );
        assert!(!words.contains(['\n', '\r']));
    }

    #[test]
    fn rejecting_a_file_never_pastes_a_partial_argument_list() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        for invalid in [
            "relative".into(),
            "/tmp/a\nb".into(),
            "/tmp/\t".into(),
            PathBuf::from(OsStr::from_bytes(b"/tmp/\xff")),
        ] {
            assert_eq!(shell_words(&["/tmp/first".into(), invalid]), None);
        }
        assert_eq!(shell_words(&[]), None);
    }
}
