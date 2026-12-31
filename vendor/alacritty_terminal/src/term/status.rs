//! Program Status Protocol (OSC 7501), revision 0.4.
//!
//! A program reports what it is doing. The terminal keeps the latest record for the program and
//! for each part of it that has an `id`. The specification is at
//! <https://www.superlogical.com/rex/docs/build/program-status>.
use base64::Engine;
use base64::alphabet;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};

/// The whole sequence is limited to 4096 bytes, including `ESC ] 7501 ;` and a two-byte end.
const MAX_REPORT: usize = 4096 - 9;
const MAX_KEY: usize = 16;
const MAX_MESSAGE: (usize, usize) = (2732, 2048);
const MAX_TITLE: (usize, usize) = (256, 192);
const MAX_APP: usize = 32;
const MAX_ID: usize = 128;
const MAX_SEGMENT: usize = 32;
const MAX_DEPTH: usize = 8;
const MAX_RECORDS: usize = 64;

/// The answer to `OSC 7501 ; ?`, without the introducer and terminator.
pub(super) const SUPPORT: &str =
    "7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth";

const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum State {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

/// What a blocked program needs from the user.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Need {
    Permission,
    Question,
    Auth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Empty for the program as a whole. A `/` separates a parent from its child.
    pub id: String,
    pub state: State,
    pub need: Option<Need>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub message: Option<String>,
}

enum Report {
    Set(Record),
    Clear(String),
}

/// The latest reports of the programs in one terminal.
#[derive(Debug, Default, Clone)]
pub struct ProgramStatus {
    /// Least recently updated first.
    records: Vec<Record>,
    revision: u64,
    turns: u64,
}

impl ProgramStatus {
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// Changes with every accepted report and each removal of a record.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// How often the program as a whole has begun to work. Reports can arrive so close together
    /// that nobody else sees it working.
    pub fn turns(&self) -> u64 {
        self.turns
    }

    /// The record of the program as a whole.
    pub fn root(&self) -> Option<&Record> {
        self.records.iter().find(|r| r.id.is_empty())
    }

    /// Returns whether the report was valid.
    pub(super) fn report(&mut self, data: &[u8]) -> bool {
        match parse(data) {
            None => return false,
            Some(Report::Clear(id)) => self.records.retain(|r| !within(&r.id, &id)),
            Some(Report::Set(record)) => {
                let begins = record.id.is_empty()
                    && record.state == State::Working
                    && self.root().is_none_or(|r| r.state != State::Working);
                self.turns += u64::from(begins);
                self.records.retain(|r| r.id != record.id);
                if self.records.len() == MAX_RECORDS {
                    self.records.remove(0);
                }
                self.records.push(record);
            }
        }
        self.revision += 1;
        true
    }

    /// The program ended or its shell shows a prompt again. Results outlive it.
    pub fn end_program(&mut self) -> bool {
        self.retain(|r| matches!(r.state, State::Done | State::Error))
    }

    pub(super) fn reset(&mut self) -> bool {
        self.retain(|_| false)
    }

    fn retain(&mut self, keep: impl FnMut(&Record) -> bool) -> bool {
        let before = self.records.len();
        self.records.retain(keep);
        let changed = self.records.len() != before;
        self.revision += u64::from(changed);
        changed
    }
}

/// Whether `id` is `parent` or lies beneath it. Everything lies beneath the root.
fn within(id: &str, parent: &str) -> bool {
    parent.is_empty()
        || id
            .strip_prefix(parent)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Checks every pair before the caller touches a stored record.
fn parse(data: &[u8]) -> Option<Report> {
    if data.len() > MAX_REPORT {
        return None;
    }
    let mut state = None;
    let mut record = Record {
        id: String::new(),
        state: State::Idle,
        need: None,
        progress: None,
        app: None,
        title: None,
        message: None,
    };
    let mut valid_id = true;
    for pair in data.split(|b| *b == b':') {
        // A pair without a value or with a foreign byte does not spoil the others.
        let Some(split) = pair.iter().position(|b| *b == b'=') else {
            continue;
        };
        let (key, value) = (pair[..split].trim_ascii(), pair[split + 1..].trim_ascii());
        if key.len() > MAX_KEY {
            return None;
        }
        if key.is_empty()
            || !key.iter().all(u8::is_ascii_lowercase)
            || !value
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(b))
        {
            valid_id &= key != b"id";
            continue;
        }
        let value = std::str::from_utf8(value).ok()?;
        match key {
            b"state" => state = Some(value),
            b"id" => {
                if value.len() > MAX_ID {
                    return None;
                }
                valid_id = value.split('/').count() <= MAX_DEPTH
                    && value
                        .split('/')
                        .all(|s| !s.is_empty() && s.len() <= MAX_SEGMENT);
                record.id = value.into();
            }
            b"kind" => {
                record.need = match value {
                    "permission" => Some(Need::Permission),
                    "question" => Some(Need::Question),
                    "auth" => Some(Need::Auth),
                    _ => None,
                };
            }
            b"progress" => record.progress = value.parse().ok().filter(|n| *n <= 100),
            b"app" => {
                if value.len() > MAX_APP {
                    return None;
                }
                let valid = |b: u8| b.is_ascii_alphanumeric() || b"_.+-".contains(&b);
                record.app = (!value.is_empty() && value.bytes().all(valid)).then(|| value.into());
            }
            b"title" => record.title = text(value, MAX_TITLE)?,
            b"msg" => record.message = text(value, MAX_MESSAGE)?,
            _ => (),
        }
    }
    // A report with a bad id must not overwrite the record of the whole program.
    if !valid_id {
        return None;
    }
    record.state = match state? {
        "idle" => State::Idle,
        "working" => State::Working,
        "done" => State::Done,
        "blocked" => State::Blocked,
        "error" => State::Error,
        "clear" => return Some(Report::Clear(record.id)),
        _ => return None,
    };
    if record.state != State::Blocked {
        record.need = None;
    }
    Some(Report::Set(record))
}

/// The outer `None` discards the report. An empty text is the same as an absent one.
fn text(encoded: &str, (max_encoded, max_decoded): (usize, usize)) -> Option<Option<String>> {
    if encoded.len() > max_encoded {
        return None;
    }
    let text = String::from_utf8(BASE64.decode(encoded).ok()?).ok()?;
    if text.len() > max_decoded || text.chars().any(char::is_control) {
        return None;
    }
    // Direction overrides and invisible characters could disguise the text around them.
    let text: String = text
        .chars()
        .filter(|c| {
            !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
        .collect();
    Some((!text.trim().is_empty()).then_some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(reports: &[&str]) -> ProgramStatus {
        let mut status = ProgramStatus::default();
        for report in reports {
            status.report(report.as_bytes());
        }
        status
    }

    #[test]
    fn a_turn_counts_even_if_it_is_over_at_once() {
        let mut s = ProgramStatus::default();
        for report in [
            "state=idle",
            "state=working",
            "state=working:msg=YQ",
            "state=done",
        ] {
            assert!(s.report(report.as_bytes()));
        }
        assert_eq!((s.turns(), s.root().unwrap().state), (1, State::Done));
        s.report(b"id=tests:state=working");
        assert_eq!(s.turns(), 1);
        s.report(b"state=working");
        assert_eq!(s.turns(), 2);
    }

    #[test]
    fn a_report_replaces_its_whole_record() {
        let s =
            status(&["state=blocked:app=claude-code:kind=permission:msg=dHJ1c3QgdGhpcyBmb2xkZXI="]);
        let root = s.root().unwrap();
        assert_eq!(
            (root.state, root.need),
            (State::Blocked, Some(Need::Permission))
        );
        assert_eq!(root.message.as_deref(), Some("trust this folder"));
        let s = status(&["state=working:msg=aGk:progress=40", "state=working"]);
        assert_eq!(s.root().unwrap().message, None);
        assert_eq!(s.root().unwrap().progress, None);
        assert_eq!((s.records().len(), s.revision()), (1, 2));
    }

    #[test]
    fn unknown_and_malformed_parts_are_ignored() {
        let root = |r: &str| status(&[r]).root().cloned();
        let record = root(" state = done : color=red : = : novalue : app=bad app :x y=1").unwrap();
        assert_eq!((record.state, record.app), (State::Done, None));
        assert_eq!(root("state=done:state=idle").unwrap().state, State::Idle);
        assert_eq!(root("state=working:kind=permission").unwrap().need, None);
        assert_eq!(root("state=blocked:kind=other").unwrap().need, None);
        assert_eq!(root("state=working:progress=101").unwrap().progress, None);
        for report in [
            "",
            "app=x",
            "state=paused",
            "state=done:msg=!!!",
            "state=done:msg=Cg==",
            "state=done:msg=%%%:msg=A",
            "state=done:msg=/w==",
        ] {
            let kept = root(report);
            // A foreign byte only spoils its own pair.
            assert!(kept.is_none() || report == "state=done:msg=!!!", "{report}");
        }
        assert!(root(&format!("state=done:msg={}", "A".repeat(2736))).is_none());
        assert!(root(&format!("state=done:{}=1", "k".repeat(17))).is_none());
    }

    #[test]
    fn a_bad_id_never_reaches_the_root() {
        for id in [
            "",
            "/a",
            "a/",
            "a//b",
            "a b",
            &"x".repeat(33),
            &["a"; 9].join("/"),
        ] {
            let s = status(&["state=working", &format!("state=done:id={id}")]);
            assert_eq!(s.root().unwrap().state, State::Working, "{id:?}");
            assert_eq!(s.records().len(), 1, "{id:?}");
        }
    }

    #[test]
    fn clear_covers_everything_beneath_an_id() {
        let all = [
            "state=idle",
            "state=working:id=build",
            "state=blocked:id=build/test",
            "state=working:id=builder",
        ];
        let ids = |clear: &str| -> Vec<String> {
            let mut s = status(&all);
            s.report(clear.as_bytes());
            s.records().iter().map(|r| r.id.clone()).collect()
        };
        assert_eq!(ids("state=clear:id=build"), ["", "builder"]);
        assert_eq!(ids("state=clear"), [""; 0]);
    }

    #[test]
    fn only_results_outlive_the_program() {
        let mut s = status(&[
            "state=working",
            "state=done:id=a",
            "state=blocked:id=b",
            "state=error:id=c",
            "state=idle:id=d",
        ]);
        assert!(s.end_program());
        let left: Vec<_> = s.records().iter().map(|r| r.id.as_str()).collect();
        assert_eq!(left, ["a", "c"]);
        assert!(!s.end_program());
        assert!(s.reset() && s.records().is_empty());
    }

    #[test]
    fn the_least_recently_updated_record_makes_room() {
        let mut s = ProgramStatus::default();
        for i in 0..MAX_RECORDS {
            s.report(format!("state=working:id=w{i}").as_bytes());
        }
        s.report(b"state=done:id=w0");
        s.report(b"state=idle");
        assert_eq!(s.records().len(), MAX_RECORDS);
        assert!(s.records().iter().any(|r| r.id == "w0"));
        assert!(s.records().iter().all(|r| r.id != "w1"));
    }
}
