//! Pastes arrive when the program that owns the clipboard sends them, which may take seconds or
//! never happen. Meanwhile every pane stays usable, and whatever is typed into the pane that
//! waits is held back, so that it still follows the text it was typed after.
use std::collections::VecDeque;

/// A paste belongs to an interactive job as well as to its terminal.
/// Keep that information until the last earlier transfer has finished.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PasteTarget {
    pub group: Option<u32>,
    pub full_screen: bool,
    pub silent_line: bool,
    /// Which paste this is, for a program in another process.
    pub sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    target: PasteTarget,
    sequence: u64,
    selection: Selection,
}

impl Ticket {
    pub fn sequence(self) -> u64 {
        self.sequence
    }

    pub fn message(self) -> &'static str {
        if self.selection == Selection::Files {
            "Waiting for file paths"
        } else {
            "Waiting for clipboard"
        }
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
            target: PasteTarget {
                sequence: self.next,
                ..target
            },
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

#[cfg(test)]
mod tests {
    use super::{Input::*, *};
    use std::rc::Rc;

    fn typed(s: &str) -> Input {
        Typed(s.into())
    }

    fn target(sequence: u64) -> PasteTarget {
        PasteTarget {
            sequence,
            ..PasteTarget::default()
        }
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
            [Paste("new".into(), target(1))]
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
                Paste("two".into(), target(1)),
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
            sequence: 1,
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
}
