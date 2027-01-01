//! Messages between agents in the same session.
//!
//! This decides who gets a message and who is waiting for one. It never touches
//! a terminal: the workspace asks for the letters of an agent that is ready for
//! its next prompt, and an agent can also fetch them or wait for them.
use crate::{
    control::{Answer, Fault, Message, Reply},
    layout::Id,
};
use async_channel::Sender;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Enough for a burst from a full team. An agent that never reads its mail
/// must not collect it without end.
const MAX_UNREAD: usize = 32;
const MAX_LOG: usize = 64;
const MAX_TASKS: usize = 48;
/// A title is a label on a card, not the task itself.
const MAX_TITLE: usize = 72;

#[derive(Clone, Debug, PartialEq)]
pub struct Letter {
    /// `None` if nobody can be answered, as for a notice from Acid.
    pub from: Option<Id>,
    pub sender: String,
    pub to: Id,
    pub text: String,
    /// A few words for the task this letter hands out.
    pub title: Option<String>,
    /// Typed by the user, so the agent gets it as an ordinary prompt.
    pub user: bool,
}

impl Letter {
    fn message(self) -> Message {
        Message {
            from: self.sender,
            text: self.text,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    /// Not read yet.
    Sent,
    Working,
    Reported,
    /// The turn ended without a word to whoever gave the task.
    Silent,
    Failed,
}

impl Stage {
    pub fn open(self) -> bool {
        matches!(self, Self::Sent | Self::Working)
    }

    /// How it went, for the user.
    pub fn ended(self) -> Option<&'static str> {
        match self {
            Self::Sent | Self::Working => None,
            Self::Reported => Some("Reported"),
            Self::Silent => Some("No report"),
            Self::Failed => Some("Failed"),
        }
    }
}

/// Something one agent gave another to do. It stays after its end, so that the
/// map can show what everyone has done.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub worker: Id,
    pub asker: Id,
    pub title: String,
    pub stage: Stage,
    #[serde(with = "crate::remote::moment")]
    since: Instant,
    #[serde(with = "crate::remote::moment_or_none")]
    ended: Option<Instant>,
    /// The agent has read every message about it, so the next pause is its end.
    read: bool,
    /// It has written back. The rest of its turn may still belong to the task.
    answered: bool,
}

impl Task {
    fn end(&mut self, stage: Stage) {
        self.stage = stage;
        self.ended = Some(Instant::now());
    }

    /// How long it took, or has taken so far.
    pub fn time(&self) -> Duration {
        let end = self.ended.unwrap_or_else(Instant::now);
        end.saturating_duration_since(self.since)
    }
}

/// The first line of a message, if whoever sent it did not give a title.
fn title(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = line
        .unwrap_or_default()
        .trim_start_matches(['#', '*', '-', ' ']);
    let line = line.trim_end_matches(['*', ':', '.', ' ']);
    // The end of the first sentence, unless that is an abbreviation or a file name.
    let line = match line.find(". ") {
        Some(end) if end > 12 => &line[..end],
        _ => line,
    };
    shorten(line)
}

fn shorten(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some((end, _)) = words.char_indices().nth(MAX_TITLE) else {
        return words;
    };
    let cut = words[..end].rfind(' ').filter(|&i| i > end / 2);
    format!(
        "{}…",
        words[..cut.unwrap_or(end)].trim_end_matches([',', ';'])
    )
}

struct Waiter {
    id: Id,
    /// Any sender, or the one that was asked.
    from: Option<Id>,
    respond: Sender<Answer>,
    deadline: Instant,
}

/// One line of the conversation shown in the team map.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    /// `None` for the user.
    pub from: Option<Id>,
    pub to: Id,
    pub text: String,
    #[serde(with = "crate::remote::moment")]
    pub at: Instant,
}

#[derive(Default)]
pub struct Mail {
    unread: Vec<Letter>,
    waiters: Vec<Waiter>,
    tasks: Vec<Task>,
    log: Vec<Entry>,
    /// Counts from the other side of a session.
    shown: Option<Shown>,
}

/// What a window in another process shows of the mail.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Shown {
    /// The recipient of each unread letter.
    unread: Vec<Id>,
    waiting: Vec<(Id, Id)>,
    tasks: Vec<Task>,
    log: Vec<Entry>,
}

#[derive(Debug, PartialEq)]
pub enum Posted {
    /// A waiting command took the message.
    Received,
    Queued,
}

impl Mail {
    pub fn shown(&self) -> Shown {
        let waiting = |w: &Waiter| Some((w.id, self.waiting(w.id)?));
        Shown {
            unread: self.unread.iter().map(|letter| letter.to).collect(),
            waiting: self.waiters.iter().filter_map(waiting).collect(),
            tasks: self.tasks.clone(),
            log: self.log.clone(),
        }
    }

    pub fn show(&mut self, mut shown: Shown) {
        self.tasks = std::mem::take(&mut shown.tasks);
        self.log = std::mem::take(&mut shown.log);
        self.shown = Some(shown);
    }

    /// Managed workers exchange structured reports in the runner. Keep the
    /// same visible history without enqueueing a second interactive delivery.
    pub(crate) fn record(&mut self, from: Option<Id>, to: Id, text: String) {
        if self.log.len() == MAX_LOG {
            self.log.remove(0);
        }
        self.log.push(Entry {
            from,
            to,
            text,
            at: Instant::now(),
        });
    }

    pub fn log(&self) -> &[Entry] {
        &self.log
    }

    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    /// What an agent works on, or else what it did last.
    pub fn task(&self, worker: Id) -> Option<&Task> {
        let own = || self.tasks.iter().rev().filter(|t| t.worker == worker);
        own().find(|t| t.stage.open()).or_else(|| own().next())
    }

    pub fn unread(&self, id: Id) -> usize {
        if let Some(shown) = &self.shown {
            return shown.unread.iter().filter(|to| **to == id).count();
        }
        self.unread.iter().filter(|l| l.to == id).count()
    }

    /// Agents with undelivered messages, in the order of their oldest one.
    pub fn recipients(&self) -> Vec<Id> {
        let mut ids = vec![];
        for letter in &self.unread {
            if !ids.contains(&letter.to) {
                ids.push(letter.to);
            }
        }
        ids
    }

    /// The agent this one is waiting for, or itself if any message will do.
    pub fn waiting(&self, id: Id) -> Option<Id> {
        if let Some(shown) = &self.shown {
            let waiter = shown.waiting.iter().find(|(own, _)| *own == id);
            return waiter.map(|(_, from)| *from);
        }
        let waiter = self
            .waiters
            .iter()
            .find(|w| w.id == id && !w.respond.is_closed())?;
        Some(waiter.from.unwrap_or(id))
    }

    /// Whether anything depends on time passing or on a terminal's state.
    pub fn pending(&self) -> bool {
        !self.unread.is_empty()
            || !self.waiters.is_empty()
            || self.tasks.iter().any(|t| t.stage.open())
    }

    pub fn check_room(&self, to: Id) -> Result<(), Fault> {
        if self.unread(to) >= MAX_UNREAD {
            return Err(Fault::refused(format!(
                "{MAX_UNREAD} messages are already waiting there. Let the agent catch up first."
            )));
        }
        Ok(())
    }

    /// `task` expects an answer, so a silent end of the turn is worth a notice.
    pub fn post(&mut self, letter: Letter, task: bool) -> Result<Posted, Fault> {
        let to = letter.to;
        if letter.from.is_some() || letter.user {
            self.check_room(to)?;
        }
        if let Some(from) = letter.from {
            self.answer(from, to);
            if task {
                self.assign(to, from, &letter);
            }
        }
        if letter.from.is_some() || letter.user {
            self.record(letter.from, to, letter.text.clone());
        }
        let sender = letter.from;
        let notice = sender.is_none() && !letter.user;
        self.unread.push(letter);
        // The waiter may have given up since. Then the message stays unread.
        while let Some(i) = self
            .waiters
            .iter()
            .position(|w| w.id == to && (w.from.is_none() || w.from == sender || notice))
        {
            let waiter = self.waiters.remove(i);
            if waiter.respond.is_closed() {
                continue;
            }
            let from = waiter.from;
            let letters = self.take_from(to, from);
            if self.answer_waiter(to, waiter.respond, letters) {
                return Ok(Posted::Received);
            }
        }
        Ok(Posted::Queued)
    }

    /// Writing back settles a task, whatever it says. A task that came after the
    /// agent last looked is another one.
    fn answer(&mut self, worker: Id, asker: Id) {
        let unread = self.has_from(worker, asker);
        for task in &mut self.tasks {
            let own = (task.worker, task.asker) == (worker, asker) && task.stage.open();
            if own && (task.read || !unread) {
                task.read = true;
                task.answered = true;
            }
        }
    }

    /// Without a title, more words about a task that is still open belong to it.
    fn assign(&mut self, worker: Id, asker: Id, letter: &Letter) {
        let given = letter.title.as_deref().map(shorten);
        let given = given.filter(|title| !title.is_empty());
        let open = self
            .tasks
            .iter_mut()
            .rev()
            .find(|t| (t.worker, t.asker) == (worker, asker) && t.stage.open() && !t.answered);
        if let Some(task) = open
            && given.as_ref().is_none_or(|title| *title == task.title)
        {
            task.read = false;
            return;
        }
        if self.tasks.len() == MAX_TASKS {
            let old = self.tasks.iter().position(|t| !t.stage.open());
            self.tasks.remove(old.unwrap_or(0));
        }
        self.tasks.push(Task {
            worker,
            asker,
            title: given.unwrap_or_else(|| title(&letter.text)),
            stage: Stage::Sent,
            since: Instant::now(),
            ended: None,
            read: false,
            answered: false,
        });
    }

    /// Everything unread, to hand over at once. This counts as delivered.
    /// Words of the user go first and alone, or they would look like a part of
    /// the messages around them.
    pub fn take(&mut self, id: Id) -> Vec<Letter> {
        if self.unread.iter().any(|l| l.to == id && l.user) {
            return self.split(|l| l.to == id && l.user);
        }
        self.take_from(id, None)
    }

    /// Notices are for whoever listens, also while waiting for one sender.
    fn take_from(&mut self, id: Id, from: Option<Id>) -> Vec<Letter> {
        let notice = |l: &Letter| l.from.is_none() && !l.user;
        self.split(|l| l.to == id && (from.is_none() || l.from == from || notice(l)))
    }

    fn split(&mut self, wanted: impl Fn(&Letter) -> bool) -> Vec<Letter> {
        let letters = std::mem::take(&mut self.unread).into_iter();
        let (taken, rest) = letters.partition(wanted);
        self.unread = rest;
        taken
    }

    /// These could not be handed over, so they are still the oldest.
    pub fn put_back(&mut self, letters: Vec<Letter>) {
        self.unread.splice(..0, letters);
    }

    pub fn has_from(&self, id: Id, sender: Id) -> bool {
        let mut unread = self.unread.iter();
        unread.any(|l| l.to == id && l.from == Some(sender))
    }

    pub fn inbox(&mut self, id: Id) -> Reply {
        let letters = self.take(id);
        // Whoever asks for messages is in the middle of a turn.
        self.turn_begins(id);
        messages(letters)
    }

    // The reader can go away after we check the channel but before try_send.
    fn answer_waiter(&mut self, id: Id, respond: Sender<Answer>, letters: Vec<Letter>) -> bool {
        if respond.try_send(Ok(messages(letters.clone()))).is_err() {
            self.put_back(letters);
            return false;
        }
        self.turn_begins(id);
        true
    }

    /// Answers at once if there is something to read.
    pub fn wait(&mut self, id: Id, from: Option<Id>, deadline: Instant, respond: Sender<Answer>) {
        let letters = self.take_from(id, from);
        if !letters.is_empty() {
            self.answer_waiter(id, respond, letters);
            return;
        }
        self.waiters.push(Waiter {
            id,
            from,
            respond,
            deadline,
        });
    }

    /// Whether `to` waits, directly or through others, for `from` to write.
    pub fn would_deadlock(&self, from: Id, to: Id) -> bool {
        let mut at = to;
        for _ in 0..=self.waiters.len() {
            match self.waiting(at) {
                Some(next) if next == from => return true,
                Some(next) if next != at => at = next,
                _ => return false,
            }
        }
        true
    }

    /// Ends waits whose time is up, and forgets those whose command is gone.
    pub fn expire(&mut self, now: Instant) {
        self.waiters.retain(|w| {
            if now >= w.deadline {
                let _ = w.respond.try_send(Err(Fault::timeout(
                    "No message yet. Whatever arrives later will be delivered as usual.",
                )));
                return false;
            }
            !w.respond.is_closed()
        });
    }

    /// The agent works on every message it has received so far.
    pub fn turn_begins(&mut self, id: Id) {
        // It may still be busy with something from before the message.
        if self.unread(id) == 0 {
            for task in self.tasks.iter_mut() {
                if task.worker == id && task.stage.open() {
                    task.read = true;
                    task.stage = Stage::Working;
                }
            }
        }
    }

    /// Returns whoever should hear that it has stopped without writing back.
    /// An agent can also fail before it begins, such as without a login.
    pub fn turn_ends(&mut self, id: Id, failed: bool) -> Vec<Id> {
        let unread = self.unread(id);
        let mut silent = vec![];
        for task in &mut self.tasks {
            if task.worker != id || !task.stage.open() || !(task.read || failed && unread == 0) {
                continue;
            }
            if task.answered {
                task.end(Stage::Reported);
                continue;
            }
            task.end(if failed { Stage::Failed } else { Stage::Silent });
            if !silent.contains(&task.asker) {
                silent.push(task.asker);
            }
        }
        silent
    }

    /// The agent is gone. Returns whoever gave it something to do.
    pub fn leave(&mut self, id: Id) -> Vec<Id> {
        let mut askers: Vec<Id> = vec![];
        let undelivered = self.unread.iter().filter(|l| l.to == id);
        let open = |t: &&Task| t.worker == id && t.stage.open() && !t.answered;
        let tasks = self.tasks.iter().filter(open);
        for asker in tasks
            .map(|t| t.asker)
            .chain(undelivered.filter_map(|l| l.from))
        {
            if asker != id && !askers.contains(&asker) {
                askers.push(asker);
            }
        }
        self.unread.retain(|l| l.to != id);
        self.tasks.retain(|t| t.asker != id);
        for task in &mut self.tasks {
            if task.worker == id && task.stage.open() {
                task.end(if task.answered {
                    Stage::Reported
                } else {
                    Stage::Failed
                });
            }
        }
        self.waiters.retain(|w| w.id != id);
        askers
    }

    /// The terminal closed, so its name can no longer be looked up.
    pub fn forget(&mut self, id: Id) {
        self.log.retain(|e| e.from != Some(id) && e.to != id);
        self.tasks.retain(|t| t.worker != id);
    }
}

fn messages(letters: Vec<Letter>) -> Reply {
    Reply::Messages {
        messages: letters.into_iter().map(Letter::message).collect(),
    }
}

/// The prompt an agent receives. Its first words say that this is not the user.
pub fn prompt(letters: &[Letter], hint: &str) -> String {
    let mut text = String::new();
    for letter in letters {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        if letter.user {
            text.push_str(letter.text.trim_end());
            continue;
        }
        let who = match letter.from {
            Some(_) => " (another agent, not the user)",
            None => "",
        };
        text.push_str(&format!("Message from {}{who}:\n", letter.sender));
        text.push_str(letter.text.trim_end());
    }
    if letters.iter().any(|l| l.from.is_some()) {
        text.push_str("\n\n");
        text.push_str(hint);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_channel::{Receiver, bounded};

    const BOSS: Id = 1;
    const ANN: Id = 2;
    const BOB: Id = 3;

    fn letter(from: Id, to: Id, text: &str) -> Letter {
        Letter {
            from: Some(from),
            sender: format!("Agent {from}"),
            to,
            text: text.into(),
            title: None,
            user: false,
        }
    }

    fn wait(mail: &mut Mail, id: Id, from: Option<Id>) -> Receiver<Answer> {
        let (tx, rx) = bounded(1);
        mail.wait(id, from, Instant::now() + Duration::from_secs(60), tx);
        rx
    }

    fn texts(rx: &Receiver<Answer>) -> Option<Vec<String>> {
        match rx.try_recv().ok()?.unwrap() {
            Reply::Messages { messages } => Some(messages.into_iter().map(|m| m.text).collect()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn letters_keep_their_order_and_reach_only_their_recipient() {
        let mut mail = Mail::default();
        for (to, text) in [(BOB, "a"), (ANN, "b"), (BOB, "c")] {
            assert_eq!(
                mail.post(letter(BOSS, to, text), false).unwrap(),
                Posted::Queued
            );
        }
        assert_eq!(mail.recipients(), [BOB, ANN]);
        let bob: Vec<_> = mail.take(BOB).into_iter().map(|l| l.text).collect();
        assert_eq!(bob, ["a", "c"]);
        assert_eq!((mail.unread(BOB), mail.unread(ANN)), (0, 1));
    }

    #[test]
    fn a_question_gets_the_next_message_of_the_agent_it_was_for() {
        let mut mail = Mail::default();
        let rx = wait(&mut mail, BOSS, Some(ANN));
        assert_eq!(
            mail.post(letter(BOB, BOSS, "other"), false).unwrap(),
            Posted::Queued
        );
        assert_eq!(texts(&rx), None);
        assert_eq!(
            mail.post(letter(ANN, BOSS, "answer"), false).unwrap(),
            Posted::Received
        );
        assert_eq!(texts(&rx).unwrap(), ["answer"]);
        assert_eq!(mail.unread(BOSS), 1);
        // Without a sender, anything unread is an answer right away.
        assert_eq!(texts(&wait(&mut mail, BOSS, None)).unwrap(), ["other"]);
    }

    #[test]
    fn a_cancelled_wait_leaves_the_message_for_later() {
        let mut mail = Mail::default();
        drop(wait(&mut mail, BOSS, None));
        assert_eq!(mail.waiting(BOSS), None);
        assert_eq!(
            mail.post(letter(ANN, BOSS, "kept"), false).unwrap(),
            Posted::Queued
        );
        let (closed, rx) = bounded(1);
        drop(rx);
        mail.wait(BOSS, None, Instant::now(), closed);
        assert_eq!(texts(&wait(&mut mail, BOSS, None)).unwrap(), ["kept"]);
        mail.expire(Instant::now());
        let (tx, rx) = bounded(1);
        mail.wait(ANN, None, Instant::now(), tx);
        mail.expire(Instant::now());
        assert_eq!(
            rx.try_recv().unwrap().unwrap_err().code,
            Fault::timeout("").code
        );
    }

    #[test]
    fn agents_cannot_all_wait_for_each_other() {
        let mut mail = Mail::default();
        let _ann = wait(&mut mail, ANN, Some(BOB));
        assert!(mail.would_deadlock(BOB, ANN));
        assert!(!mail.would_deadlock(BOSS, ANN));
        let _bob = wait(&mut mail, BOB, Some(BOSS));
        assert!(mail.would_deadlock(BOSS, ANN));
        // Someone who listens to everyone can still be asked.
        let _boss = wait(&mut mail, BOSS, None);
        assert!(!mail.would_deadlock(ANN, BOSS));
    }

    #[test]
    fn a_silent_end_of_a_task_is_reported_once() {
        let mut mail = Mail::default();
        mail.post(letter(BOSS, ANN, "do this"), true).unwrap();
        // Still busy with an earlier prompt, then ready for this one.
        mail.turn_begins(ANN);
        assert!(mail.turn_ends(ANN, false).is_empty());
        mail.take(ANN);
        mail.turn_begins(ANN);
        assert_eq!(mail.turn_ends(ANN, false), [BOSS]);
        mail.turn_begins(ANN);
        assert!(mail.turn_ends(ANN, false).is_empty());
        assert!(!mail.pending());
    }

    #[test]
    fn an_agent_can_fail_before_its_turn_or_read_a_task_during_one() {
        let mut mail = Mail::default();
        mail.post(letter(BOSS, ANN, "do this"), true).unwrap();
        // This error was there before the message.
        assert!(mail.turn_ends(ANN, true).is_empty());
        mail.take(ANN);
        assert!(mail.turn_ends(ANN, false).is_empty());
        assert_eq!(mail.turn_ends(ANN, true), [BOSS]);

        mail.post(letter(BOSS, ANN, "and this"), true).unwrap();
        mail.inbox(ANN);
        assert_eq!(mail.turn_ends(ANN, false), [BOSS]);
    }

    #[test]
    fn writing_back_settles_a_task() {
        let mut mail = Mail::default();
        mail.post(letter(BOSS, ANN, "do this"), true).unwrap();
        mail.take(ANN);
        mail.turn_begins(ANN);
        mail.post(letter(ANN, BOB, "a question"), false).unwrap();
        mail.post(letter(ANN, BOSS, "done"), false).unwrap();
        assert!(mail.turn_ends(ANN, false).is_empty());
    }

    fn task(title: Option<&str>, text: &str) -> Letter {
        Letter {
            title: title.map(str::to_owned),
            ..letter(BOSS, ANN, text)
        }
    }

    fn board(mail: &Mail) -> Vec<(&str, Stage)> {
        let tasks = mail.tasks().iter();
        tasks.map(|t| (t.title.as_str(), t.stage)).collect()
    }

    #[test]
    fn a_task_keeps_its_title_until_it_ends() {
        let mut mail = Mail::default();
        mail.post(task(Some("Fix the parser"), "Long brief"), true)
            .unwrap();
        assert_eq!(board(&mail), [("Fix the parser", Stage::Sent)]);
        mail.take(ANN);
        mail.turn_begins(ANN);
        assert_eq!(board(&mail), [("Fix the parser", Stage::Working)]);
        // More about the same task arrives while it is in progress.
        mail.post(task(None, "Keep the old API"), true).unwrap();
        assert!(mail.turn_ends(ANN, false).is_empty());
        assert_eq!(board(&mail), [("Fix the parser", Stage::Working)]);
        mail.take(ANN);
        mail.turn_begins(ANN);
        mail.post(letter(ANN, BOSS, "Fixed"), false).unwrap();
        assert_eq!(mail.task(ANN).unwrap().stage, Stage::Working);
        assert!(mail.turn_ends(ANN, false).is_empty());
        assert_eq!(board(&mail), [("Fix the parser", Stage::Reported)]);
        assert!(!mail.pending() || mail.unread(BOSS) == 1);

        mail.post(task(None, "Now write the docs"), true).unwrap();
        assert_eq!(mail.task(ANN).unwrap().title, "Now write the docs");
        assert_eq!(mail.leave(ANN), [BOSS]);
        assert_eq!(mail.task(ANN).unwrap().stage, Stage::Failed);
        mail.leave(BOSS);
        assert!(board(&mail).is_empty());
    }

    #[test]
    fn a_report_does_not_settle_a_task_that_was_not_read_yet() {
        let mut mail = Mail::default();
        mail.post(task(Some("One"), "first"), true).unwrap();
        mail.take(ANN);
        mail.turn_begins(ANN);
        mail.post(task(Some("Two"), "second"), true).unwrap();
        mail.post(letter(ANN, BOSS, "one is done"), false).unwrap();
        assert!(mail.turn_ends(ANN, false).is_empty());
        assert_eq!(
            board(&mail),
            [("One", Stage::Reported), ("Two", Stage::Sent)]
        );
        mail.take(ANN);
        mail.turn_begins(ANN);
        assert_eq!(mail.turn_ends(ANN, false), [BOSS]);
        assert_eq!(board(&mail)[1], ("Two", Stage::Silent));
    }

    #[test]
    fn a_title_comes_from_the_first_words_of_a_task() {
        assert_eq!(title("\n## Fix the parser:\n\nIt drops"), "Fix the parser");
        assert_eq!(
            title("Fix the parser in src/a.rs. It drops the last row."),
            "Fix the parser in src/a.rs"
        );
        let long = title(&"word ".repeat(40));
        assert!(long.ends_with("word…") && long.chars().count() <= MAX_TITLE + 1);
        assert_eq!(title(&"é".repeat(100)).chars().count(), MAX_TITLE + 1);
    }

    #[test]
    fn words_of_the_user_arrive_alone_and_before_the_rest() {
        let mut mail = Mail::default();
        mail.post(letter(ANN, BOSS, "report"), false).unwrap();
        let words = Letter {
            from: None,
            sender: "The user".into(),
            user: true,
            ..letter(ANN, BOSS, "stop that\n")
        };
        // They do not answer a question to someone else.
        let rx = wait(&mut mail, BOSS, Some(BOB));
        assert_eq!(mail.post(words, false).unwrap(), Posted::Queued);
        assert_eq!(texts(&rx), None);
        let first = mail.take(BOSS);
        assert_eq!(prompt(&first, "Reply with x."), "stop that");
        assert_eq!(mail.take(BOSS).len(), 1);
        assert_eq!(mail.log().last().unwrap().from, None);
    }

    #[test]
    fn leaving_tells_everyone_who_expected_something() {
        let mut mail = Mail::default();
        mail.post(letter(BOSS, ANN, "task"), true).unwrap();
        mail.take(ANN);
        mail.post(letter(BOB, ANN, "unread"), false).unwrap();
        let rx = wait(&mut mail, ANN, None);
        assert!(texts(&rx).is_some());
        mail.post(letter(BOB, ANN, "unread"), false).unwrap();
        assert_eq!(mail.leave(ANN), [BOSS, BOB]);
        assert!(!mail.pending());
        mail.forget(ANN);
        assert!(mail.log().is_empty());
    }

    #[test]
    fn a_notice_also_ends_the_wait_for_one_agent() {
        let mut mail = Mail::default();
        let rx = wait(&mut mail, BOSS, Some(ANN));
        let notice = Letter {
            from: None,
            sender: "Acid".into(),
            to: BOSS,
            text: "gone".into(),
            title: None,
            user: false,
        };
        assert_eq!(mail.post(notice, false).unwrap(), Posted::Received);
        assert_eq!(texts(&rx).unwrap(), ["gone"]);
        assert!(mail.log().is_empty());
    }

    #[test]
    fn unread_mail_is_bounded() {
        let mut mail = Mail::default();
        for _ in 0..MAX_UNREAD {
            mail.post(letter(BOSS, ANN, "x"), false).unwrap();
        }
        assert!(mail.post(letter(BOSS, ANN, "x"), false).is_err());
        assert!(mail.post(letter(BOSS, BOB, "x"), false).is_ok());
    }

    #[test]
    fn a_prompt_names_the_sender_before_anything_else() {
        let text = prompt(
            &[letter(1, 2, "one\n"), letter(3, 2, "two")],
            "Reply with x.",
        );
        assert_eq!(
            text,
            "Message from Agent 1 (another agent, not the user):\none\n\n\
             Message from Agent 3 (another agent, not the user):\ntwo\n\nReply with x."
        );
    }
}
