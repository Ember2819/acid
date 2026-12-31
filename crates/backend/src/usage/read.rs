//! The logs of each CLI. All but one are files with a line of JSON per event.
//! Prompts and answers are in there, too. They are skipped, never kept.
use super::Sum;
use crate::agents::Provider;
use anyhow::Result;
use memchr::memmem;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    env, fs,
    io::{BufRead, BufReader, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// One response of a model.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Record {
    /// The same response can be in several files, as when a session is forked.
    pub id: u64,
    /// Seconds since 1970.
    pub time: i64,
    pub model: String,
    pub project: String,
    pub sum: Sum,
}

/// Agents that keep their sessions in files, and where.
pub(super) fn folders() -> Vec<(Provider, PathBuf)> {
    let home = env::home_dir().unwrap_or_default();
    let base = |variable: &str, folder: &str| {
        env::var_os(variable)
            .filter(|path| !path.is_empty())
            .map_or_else(|| home.join(folder), PathBuf::from)
    };
    let codex = base("CODEX_HOME", ".codex");
    vec![
        (
            Provider::Claude,
            base("CLAUDE_CONFIG_DIR", ".claude").join("projects"),
        ),
        (Provider::Codex, codex.join("sessions")),
        (Provider::Codex, codex.join("archived_sessions")),
        (
            Provider::Copilot,
            base("COPILOT_HOME", ".copilot").join("session-state"),
        ),
        (
            Provider::Pi,
            base("PI_CODING_AGENT_DIR", ".pi/agent").join("sessions"),
        ),
    ]
}

pub(super) fn opencode() -> PathBuf {
    let home = env::home_dir().unwrap_or_default();
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"))
        .join("opencode/opencode.db")
}

/// Every log below a folder.
pub(super) fn logs(folder: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        // Never follow a link, which could lead back up.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            logs(&path, found);
        } else if kind.is_file() && path.extension().is_some_and(|e| e == "jsonl") {
            found.push(path);
        }
    }
}

/// FNV-1a. Unlike the hash of a map, it stays the same in later versions.
pub(super) fn hash(parts: &[&str]) -> u64 {
    let bytes = parts.iter().flat_map(|part| part.bytes().chain([0]));
    bytes.fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    })
}

/// `2026-12-31T19:40:51.310Z` in seconds.
pub(super) fn seconds(text: &str) -> Option<i64> {
    let number = |range: Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let clock = number(11..13)? * 3600 + number(14..16)? * 60 + number(17..19)?;
    // Days since 1970, with years that begin in March.
    let (y, m) = (year - i64::from(month <= 2), (month + 9) % 12);
    let days = 365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400);
    let days = days + (153 * m + 2) / 5 + day - 1 - 719_468;
    let zone = match text
        .get(19..)?
        .trim_start_matches(|c: char| c == '.' || c.is_ascii_digit())
    {
        "" | "Z" => 0,
        offset => {
            let sign = if offset.starts_with('-') { -1 } else { 1 };
            let part = |range: Range<usize>| offset.get(range)?.parse::<i64>().ok();
            sign * (part(1..3)? * 3600 + part(4..6).unwrap_or(0) * 60)
        }
    };
    Some(days * 86_400 + clock - zone)
}

/// What Codex knows about its limits after a response.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Limits {
    pub time: i64,
    pub windows: Vec<(u64, f32, i64)>,
}

#[derive(Default)]
pub(super) struct Found {
    pub records: Vec<Record>,
    /// Where to continue once there is more.
    pub end: u64,
    /// The working directory at that place, and the model of the turn.
    pub project: String,
    pub model: String,
    pub limits: Option<Limits>,
}

/// Reads what was added to a log since `from`. `read` hears how far it is.
pub(super) fn log(
    agent: Provider,
    path: &Path,
    from: u64,
    (project, model): (String, String),
    mut read: impl FnMut(u64),
) -> Result<Found> {
    let mut file = fs::File::open(path)?;
    file.seek(SeekFrom::Start(from))?;
    let mut lines = BufReader::with_capacity(1 << 18, file);
    let mut found = Found {
        end: from,
        project,
        model,
        ..Found::default()
    };
    // Claude Code repeats a response for each of its parts, and the last one
    // has the final count.
    let mut open: Option<(u64, Record)> = None;
    let mut line = vec![];
    loop {
        line.clear();
        let length = lines.read_until(b'\n', &mut line)? as u64;
        // The rest of an unfinished line comes later.
        if line.last() != Some(&b'\n') {
            break;
        }
        let start = found.end;
        found.end += length;
        read(length);
        let Some(record) = event(agent, &line, &mut found) else {
            continue;
        };
        match &mut open {
            Some((_, last)) if last.id == record.id => *last = record,
            _ => {
                let last = open.replace((start, record));
                found.records.extend(last.map(|(_, record)| record));
            }
        }
    }
    if let Some((start, record)) = open {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |time| time.as_secs() as i64);
        if agent == Provider::Claude && now - record.time < 60 {
            // More parts of it may still follow.
            found.end = start;
        } else {
            found.records.push(record);
        }
    }
    Ok(found)
}

fn event(agent: Provider, line: &[u8], found: &mut Found) -> Option<Record> {
    let has = |text: &str| memmem::find(line, text.as_bytes()).is_some();
    let record = match agent {
        Provider::Claude if has("\"usage\"") => claude(line)?,
        Provider::Codex => {
            // The kind of an event comes before anything a model wrote.
            let head = &line[..line.len().min(160)];
            let kind = |text: &str| memmem::find(head, text.as_bytes()).is_some();
            if kind("\"token_usage_record\"") {
                codex(line, &found.project, &found.model)?
            } else {
                if kind("\"session_meta\"") || kind("\"turn_context\"") {
                    let event: Codex = serde_json::from_slice(line).ok()?;
                    if let Some(cwd) = event.payload.cwd {
                        found.project = cwd.into_owned();
                    }
                    if let Some(model) = event.payload.model {
                        found.model = model.into_owned();
                    }
                } else if kind("\"token_count\"") {
                    found.limits = codex_limits(line).or(found.limits.take());
                }
                return None;
            }
        }
        Provider::Copilot => copilot(line, &mut found.project)?,
        Provider::Pi => pi(line, &mut found.project)?,
        _ => return None,
    };
    (record.sum.total() > 0).then_some(record)
}

type Text<'a> = Option<Cow<'a, str>>;

fn name(text: Text) -> String {
    text.map(Cow::into_owned).unwrap_or_default()
}

fn claude(line: &[u8]) -> Option<Record> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Line<'a> {
        #[serde(borrow)]
        timestamp: Text<'a>,
        #[serde(borrow)]
        cwd: Text<'a>,
        #[serde(borrow)]
        request_id: Text<'a>,
        #[serde(borrow)]
        message: Option<Message<'a>>,
    }
    #[derive(Deserialize)]
    struct Message<'a> {
        #[serde(borrow)]
        id: Text<'a>,
        #[serde(borrow)]
        model: Text<'a>,
        usage: Option<Usage>,
    }
    #[derive(Deserialize)]
    struct Usage {
        input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
        cache_read_input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    }
    let line: Line = serde_json::from_slice(line).ok()?;
    let message = line.message?;
    let usage = message.usage?;
    let model = name(message.model);
    // Notes from the program itself.
    if model == "<synthetic>" {
        return None;
    }
    Some(Record {
        id: hash(&["claude", &message.id?, &name(line.request_id)]),
        time: seconds(&line.timestamp?)?,
        model,
        project: name(line.cwd),
        sum: Sum {
            input: usage.input_tokens.unwrap_or(0) + usage.cache_creation_input_tokens.unwrap_or(0),
            cached: usage.cache_read_input_tokens.unwrap_or(0),
            output: usage.output_tokens.unwrap_or(0),
            responses: 1,
            cost: 0,
        },
    })
}

#[derive(Deserialize)]
struct Codex<'a> {
    #[serde(borrow)]
    timestamp: Text<'a>,
    #[serde(borrow)]
    payload: Payload<'a>,
}

#[derive(Deserialize)]
struct Payload<'a> {
    #[serde(borrow)]
    cwd: Text<'a>,
    #[serde(borrow)]
    response_id: Text<'a>,
    #[serde(borrow)]
    model: Text<'a>,
    usage: Option<CodexUsage>,
    rate_limits: Option<Rates>,
}

#[derive(Deserialize)]
struct CodexUsage {
    /// With everything that came from a cache.
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cached_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

#[derive(Deserialize)]
struct Rates {
    limit_id: Option<String>,
    primary: Option<Window>,
    secondary: Option<Window>,
}

#[derive(Deserialize)]
struct Window {
    used_percent: f32,
    window_minutes: Option<u64>,
    resets_at: Option<i64>,
}

fn codex(line: &[u8], project: &str, model: &str) -> Option<Record> {
    let line: Codex = serde_json::from_slice(line).ok()?;
    let (payload, usage) = (line.payload.response_id?, line.payload.usage?);
    Some(Record {
        id: hash(&["codex", &payload]),
        time: seconds(&line.timestamp?)?,
        // Older versions only say it once for a turn.
        model: line.payload.model.map_or(model.to_owned(), Cow::into_owned),
        project: project.to_owned(),
        sum: Sum {
            input: usage.input_tokens.saturating_sub(usage.cached_input_tokens),
            cached: usage.cached_input_tokens,
            output: usage.output_tokens,
            responses: 1,
            cost: 0,
        },
    })
}

fn codex_limits(line: &[u8]) -> Option<Limits> {
    let line: Codex = serde_json::from_slice(line).ok()?;
    let rates = line.payload.rate_limits?;
    // Some models have a limit of their own.
    if rates.limit_id.is_some_and(|id| id != "codex") {
        return None;
    }
    let windows = [rates.primary, rates.secondary].into_iter().flatten();
    Some(Limits {
        time: seconds(&line.timestamp?)?,
        windows: windows
            .filter_map(|w| Some((w.window_minutes?, w.used_percent, w.resets_at?)))
            .collect(),
    })
}

fn copilot(line: &[u8], project: &mut String) -> Option<Record> {
    #[derive(Deserialize)]
    struct Line<'a> {
        #[serde(borrow, rename = "type")]
        kind: Cow<'a, str>,
        #[serde(borrow)]
        id: Text<'a>,
        #[serde(borrow)]
        timestamp: Text<'a>,
        #[serde(borrow)]
        data: Option<Data<'a>>,
    }
    #[derive(Deserialize)]
    struct Data<'a> {
        #[serde(borrow)]
        context: Option<Folder<'a>>,
        usage: Option<Usage>,
    }
    #[derive(Deserialize)]
    struct Folder<'a> {
        #[serde(borrow)]
        cwd: Text<'a>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Usage {
        model: Option<String>,
        /// With everything that came from or went to a cache.
        #[serde(default)]
        input_tokens: u64,
        #[serde(default)]
        output_tokens: u64,
        #[serde(default)]
        cache_read_tokens: u64,
    }
    let head = &line[..line.len().min(400)];
    let kind = |text: &str| memmem::find(head, text.as_bytes()).is_some();
    if !kind("session.usage_record") && !kind("session.start") && !kind("session.resume") {
        return None;
    }
    let line: Line = serde_json::from_slice(line).ok()?;
    let data = line.data?;
    if let Some(cwd) = data.context.and_then(|folder| folder.cwd) {
        *project = cwd.into_owned();
    }
    if line.kind != "session.usage_record" {
        return None;
    }
    let usage = data.usage?;
    Some(Record {
        id: hash(&["copilot", &line.id?]),
        time: seconds(&line.timestamp?)?,
        model: usage.model.unwrap_or_default(),
        project: project.clone(),
        sum: Sum {
            input: usage.input_tokens.saturating_sub(usage.cache_read_tokens),
            cached: usage.cache_read_tokens,
            output: usage.output_tokens,
            responses: 1,
            cost: 0,
        },
    })
}

fn pi(line: &[u8], project: &mut String) -> Option<Record> {
    #[derive(Deserialize)]
    struct Line<'a> {
        #[serde(borrow, rename = "type")]
        kind: Cow<'a, str>,
        #[serde(borrow)]
        id: Text<'a>,
        #[serde(borrow)]
        timestamp: Text<'a>,
        #[serde(borrow)]
        cwd: Text<'a>,
        #[serde(borrow)]
        model: Text<'a>,
        usage: Option<Usage>,
        #[serde(borrow)]
        message: Option<Message<'a>>,
    }
    #[derive(Deserialize)]
    struct Message<'a> {
        #[serde(borrow)]
        model: Text<'a>,
        usage: Option<Usage>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Usage {
        #[serde(default)]
        input: u64,
        #[serde(default)]
        output: u64,
        #[serde(default)]
        cache_read: u64,
        #[serde(default)]
        cache_write: u64,
        cost: Option<Cost>,
    }
    #[derive(Deserialize)]
    struct Cost {
        #[serde(default)]
        total: f64,
    }
    let line: Line = serde_json::from_slice(line).ok()?;
    if line.kind == "session" {
        *project = name(line.cwd);
        return None;
    }
    let (model, usage) = match line.message {
        Some(message) => (message.model, message.usage?),
        None => (line.model, line.usage?),
    };
    let (id, time) = (line.id?, line.timestamp?);
    Some(Record {
        // These are short, so the time is a part of it.
        id: hash(&["pi", &id, &time]),
        time: seconds(&time)?,
        model: name(model),
        project: project.clone(),
        sum: Sum {
            input: usage.input + usage.cache_write,
            cached: usage.cache_read,
            output: usage.output,
            responses: 1,
            cost: micros(usage.cost.map_or(0., |cost| cost.total)),
        },
    })
}

fn micros(dollars: f64) -> u64 {
    (dollars * 1e6).round().max(0.) as u64
}

/// OpenCode has a database. `since` is the time of the last change that has
/// been read. Returns the next one.
pub(super) fn database(path: &Path, since: i64) -> Result<(Vec<Record>, i64)> {
    use rusqlite::{Connection, OpenFlags};
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(std::time::Duration::from_millis(500))?;
    let table = |name: &str| {
        let query = "select 1 from sqlite_master where type = 'table' and name = ?1";
        db.prepare(query).and_then(|mut find| find.exists([name]))
    };
    let mut found = vec![];
    let mut last = since;
    // Version 2 moved everything into new tables.
    for (messages, sessions, answer, model) in [
        (
            "session_message",
            "session_v2",
            "m.type = 'assistant'",
            "$.model.id",
        ),
        (
            "message",
            "session",
            "json_extract(m.data, '$.role') = 'assistant'",
            "$.modelID",
        ),
    ] {
        if !table(messages)? || !table(sessions)? {
            continue;
        }
        let mut query = db.prepare(&format!(
            "select m.id, m.time_created, m.time_updated, s.directory,
                json_extract(m.data, '{model}'),
                json_extract(m.data, '$.tokens.input'),
                json_extract(m.data, '$.tokens.cache.write'),
                json_extract(m.data, '$.tokens.cache.read'),
                json_extract(m.data, '$.tokens.output'),
                json_extract(m.data, '$.tokens.reasoning'),
                json_extract(m.data, '$.cost')
            from {messages} m left join {sessions} s on s.id = m.session_id
            where m.time_updated >= ?1 and {answer}
                and json_extract(m.data, '$.time.completed') is not null"
        ))?;
        let mut rows = query.query([since])?;
        while let Some(row) = rows.next()? {
            let count = |i| -> rusqlite::Result<u64> {
                Ok(row.get::<_, Option<f64>>(i)?.unwrap_or(0.).max(0.) as u64)
            };
            let text = |i| -> rusqlite::Result<String> {
                Ok(row.get::<_, Option<String>>(i)?.unwrap_or_default())
            };
            last = last.max(row.get(2)?);
            let sum = Sum {
                input: count(5)? + count(6)?,
                cached: count(7)?,
                output: count(8)? + count(9)?,
                responses: 1,
                cost: micros(row.get::<_, Option<f64>>(10)?.unwrap_or(0.)),
            };
            if sum.total() > 0 {
                found.push(Record {
                    id: hash(&["opencode", &text(0)?]),
                    time: row.get::<_, i64>(1)? / 1000,
                    model: text(4)?,
                    project: text(3)?,
                    sum,
                });
            }
        }
    }
    Ok((found, last))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(agent: Provider, text: &str) -> Found {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), text).unwrap();
        log(agent, file.path(), 0, Default::default(), |_| ()).unwrap()
    }

    fn sum(input: u64, cached: u64, output: u64) -> Sum {
        Sum {
            input,
            cached,
            output,
            responses: 1,
            cost: 0,
        }
    }

    #[test]
    fn times_are_exact_across_leap_years_and_zones() {
        for (text, time) in [
            ("1970-01-01T00:00:00Z", 0),
            ("2026-12-31T19:40:51.310Z", 1_798_746_051),
            ("2028-02-29T23:59:59Z", 1_835_481_599),
            ("2026-12-31T21:40:51+02:00", 1_798_746_051),
            ("2026-12-31T14:10:51.5-05:30", 1_798_746_051),
        ] {
            assert_eq!(seconds(text), Some(time), "{text}");
        }
        assert_eq!(seconds("yesterday"), None);
        assert_eq!(seconds("2026-12-31"), None);
    }

    #[test]
    fn a_response_in_parts_counts_once_with_its_last_numbers() {
        let part = |id: &str, output: u32| {
            format!(
                r#"{{"type":"assistant","timestamp":"2026-01-02T03:04:05Z","cwd":"/src","requestId":"r","message":{{"id":"{id}","model":"opus","content":[{{"text":"\"usage\""}}],"usage":{{"input_tokens":2,"cache_creation_input_tokens":10,"cache_read_input_tokens":300,"output_tokens":{output},"service_tier":null}}}}}}"#
            ) + "\n"
        };
        let user = r#"{"type":"user","message":{"content":"what does \"usage\" mean"}}"#;
        let text = [&part("a", 1), &part("a", 7), user, "\n", &part("b", 4)].concat();
        let found = read(Provider::Claude, &text);
        let sums: Vec<_> = found.records.iter().map(|r| r.sum).collect();
        assert_eq!(sums, [sum(12, 300, 7), sum(12, 300, 4)]);
        assert_eq!(found.records[0].project, "/src");
        assert_eq!(found.end, text.len() as u64);
        // An unfinished line waits for the rest.
        let cut = read(Provider::Claude, &text[..text.len() - 5]);
        assert_eq!(cut.end, (text.len() - part("b", 4).len()) as u64);
        assert_eq!(cut.records.len(), 1);
    }

    #[test]
    fn a_response_that_may_still_grow_is_read_again() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let today = now.as_secs() as i64;
        // The clock of the log, from the number of days since 1970.
        let (days, rest) = (today / 86_400, today % 86_400);
        let date = (0..)
            .map(|i| (2020 + i / 372, 1 + i / 31 % 12, 1 + i % 31))
            .map(|(y, m, d)| format!("{y}-{m:02}-{d:02}"))
            .find(|date| seconds(&format!("{date}T00:00:00Z")) == Some(days * 86_400))
            .unwrap();
        let clock = format!("{:02}:{:02}:{:02}", rest / 3600, rest / 60 % 60, rest % 60);
        let text = format!(
            r#"{{"timestamp":"{date}T{clock}Z","message":{{"id":"a","model":"opus","usage":{{"input_tokens":2}}}}}}"#
        ) + "\n";
        let found = read(Provider::Claude, &text);
        assert_eq!((found.records.len(), found.end), (0, 0));
    }

    #[test]
    fn codex_counts_what_a_cache_had_only_once() {
        let text = r#"{"timestamp":"2026-01-02T03:04:05Z","type":"session_meta","payload":{"cwd":"/one"}}
{"timestamp":"2026-01-02T03:04:06Z","ordinal":3,"type":"token_usage_record","payload":{"response_id":"x","model":"luna","usage":{"input_tokens":100,"cached_input_tokens":80,"output_tokens":9,"reasoning_output_tokens":4}}}
{"timestamp":"2026-01-02T03:04:07Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"limit_id":"codex","primary":{"used_percent":33.0,"window_minutes":300,"resets_at":5},"secondary":null}}}
{"timestamp":"2026-01-02T03:04:07Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"limit_id":"codex_other","primary":{"used_percent":99.0,"window_minutes":300,"resets_at":5},"secondary":null}}}
{"timestamp":"2026-01-02T03:04:08Z","type":"turn_context","payload":{"cwd":"/two","model":"sol"}}
{"timestamp":"2026-01-02T03:04:09Z","ordinal":9,"type":"token_usage_record","payload":{"response_id":"y","usage":{"input_tokens":1}}}
"#;
        let found = read(Provider::Codex, text);
        assert_eq!(found.records.len(), 2);
        let record = &found.records[0];
        assert_eq!((record.sum, &*record.project), (sum(20, 80, 9), "/one"));
        let models: Vec<_> = found.records.iter().map(|r| &*r.model).collect();
        assert_eq!(models, ["luna", "sol"]);
        assert_eq!(found.project, "/two");
        assert_eq!(found.limits.unwrap().windows, [(300, 33., 5)]);
    }

    #[test]
    fn copilot_and_pi_report_their_folder_first() {
        let text = r#"{"type":"session.start","data":{"sessionId":"s","context":{"cwd":"/src"}},"id":"1","timestamp":"2026-01-02T03:04:05Z"}
{"type":"session.usage_record","data":{"usage":{"model":"luna","inputTokens":50,"outputTokens":6,"cacheReadTokens":20,"cacheWriteTokens":29}},"id":"2","timestamp":"2026-01-02T03:04:05Z"}
"#;
        let found = read(Provider::Copilot, text);
        assert_eq!(found.records.len(), 1);
        assert_eq!(found.records[0].sum, sum(30, 20, 6));
        assert_eq!(found.records[0].project, "/src");

        let text = r#"{"type":"session","version":3,"id":"u","timestamp":"2026-01-02T03:04:05Z","cwd":"/src"}
{"type":"message","id":"b2","timestamp":"2026-01-02T03:04:05Z","message":{"role":"assistant","model":"sonnet","usage":{"input":1,"output":2,"cacheRead":3,"cacheWrite":4,"totalTokens":10,"cost":{"total":0.015}}}}
{"type":"usage","id":"c3","timestamp":"2026-01-02T03:04:06Z","kind":"cache_warm","model":"sonnet","usage":{"input":0,"output":0,"cacheRead":5}}
{"type":"message","id":"d4","timestamp":"2026-01-02T03:04:06Z","message":{"role":"user","content":"hi"}}
"#;
        let found = read(Provider::Pi, text);
        let sums: Vec<_> = found.records.iter().map(|r| r.sum).collect();
        let first = Sum {
            cost: 15_000,
            ..sum(5, 3, 2)
        };
        assert_eq!(sums, [first, sum(0, 5, 0)]);
    }

    #[test]
    fn both_versions_of_the_opencode_database_can_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            r#"create table session_v2 (id text, directory text);
            create table session_message (id text, session_id text, type text,
                time_created integer, time_updated integer, data text);
            insert into session_v2 values ('s', '/src');
            insert into session_message values
                ('a', 's', 'assistant', 5000, 6000, '{"model":{"id":"flash"},"cost":0.5,
                    "time":{"completed":6000},
                    "tokens":{"input":7,"output":3,"reasoning":1,"cache":{"read":20,"write":2}}}'),
                ('b', 's', 'assistant', 7000, 7000, '{"model":{"id":"flash"},"time":{}}'),
                ('c', 's', 'user', 7000, 9000, '{"text":"hi"}');"#,
        )
        .unwrap();
        let (found, last) = database(&path, 0).unwrap();
        assert_eq!((found.len(), last), (1, 6000));
        let expected = Sum {
            cost: 500_000,
            ..sum(9, 20, 4)
        };
        assert_eq!((found[0].sum, found[0].time), (expected, 5));
        assert_eq!((&*found[0].model, &*found[0].project), ("flash", "/src"));
        assert!(database(&path, 6001).unwrap().0.is_empty());

        db.execute_batch(
            r#"drop table session_message; drop table session_v2;
            create table session (id text, directory text);
            create table message (id text, session_id text,
                time_created integer, time_updated integer, data text);
            insert into message values ('a', 's', 5000, 6000, '{"role":"assistant",
                "modelID":"flash","time":{"completed":6000},"tokens":{"input":7}}');"#,
        )
        .unwrap();
        assert_eq!(database(&path, 0).unwrap().0[0].sum, sum(7, 0, 0));
    }
}
