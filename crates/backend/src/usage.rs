//! How many tokens the agents on this computer have used. Every CLI keeps its
//! own log of what a provider charged for, so nothing here is an estimate.
//! No part of this knows about windows, and nothing leaves the computer.
mod limits;
mod read;
mod store;

pub use limits::Limit;
pub use store::{Progress, scan};

use crate::agents::Provider;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ops::{AddAssign, Range},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

/// Tokens of one or more responses. No two of the first three overlap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sum {
    /// Read for the first time, including what was written to a cache.
    pub input: u64,
    /// Read again from a cache, usually for a tenth of the price.
    pub cached: u64,
    /// Including what the model thought.
    pub output: u64,
    pub responses: u64,
    /// Millionths of a dollar, for the CLIs that write it down.
    pub cost: u64,
}

impl Sum {
    pub fn total(&self) -> u64 {
        self.input + self.cached + self.output
    }
}

impl AddAssign for Sum {
    fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.cached += other.cached;
        self.output += other.output;
        self.responses += other.responses;
        self.cost += other.cost;
    }
}

/// Everything one model did for one project within an hour.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// Since 1970, in UTC.
    pub hour: u32,
    pub agent: Provider,
    pub model: u32,
    pub project: u32,
    pub sum: Sum,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub models: Vec<String>,
    /// Working directories.
    pub projects: Vec<String>,
    pub rows: Vec<Row>,
    /// How much of a subscription is used up, as far as its CLI knows.
    pub limits: Vec<Limit>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Period {
    Today,
    #[default]
    Week,
    Month,
    All,
}

impl Period {
    pub const EVERY: [Self; 4] = [Self::Today, Self::Week, Self::Month, Self::All];

    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::All => "All",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Group {
    #[default]
    Agent,
    Model,
    Project,
}

impl Group {
    pub const EVERY: [Self; 3] = [Self::Agent, Self::Model, Self::Project];

    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "Agents",
            Self::Model => "Models",
            Self::Project => "Projects",
        }
    }
}

/// One line of a list. Several models can come from the same agent and one
/// project can have several.
#[derive(Clone, Debug, PartialEq)]
pub struct Share {
    pub key: u32,
    pub name: String,
    pub agent: Option<Provider>,
    pub sum: Sum,
}

/// The time that one column of a chart stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// Seconds since 1970.
    pub time: Range<i64>,
    pub sum: Sum,
    /// The part that belongs to the selected line of the list.
    pub part: Sum,
}

const HOUR: i64 = 3600;
/// More columns than this are weeks instead of days.
const MAX_DAYS: usize = 45;

impl Report {
    fn key(row: &Row, group: Group) -> u32 {
        match group {
            Group::Agent => row.agent as u32,
            Group::Model => row.model,
            Group::Project => row.project,
        }
    }

    /// Most used first.
    pub fn shares(&self, since: i64, group: Group) -> Vec<Share> {
        let mut shares: HashMap<u32, Share> = HashMap::new();
        for row in self.since(since) {
            let key = Self::key(row, group);
            let share = shares.entry(key).or_insert_with(|| Share {
                key,
                name: match group {
                    Group::Agent => row.agent.label().into(),
                    Group::Model => self.model(row.model),
                    Group::Project => self.project(row.project),
                },
                agent: Some(row.agent),
                sum: Sum::default(),
            });
            share.agent = share.agent.filter(|agent| *agent == row.agent);
            share.sum += row.sum;
        }
        let mut shares: Vec<_> = shares.into_values().collect();
        shares.sort_by(|a, b| (b.sum.total(), &a.name).cmp(&(a.sum.total(), &b.name)));
        shares
    }

    fn since(&self, time: i64) -> impl Iterator<Item = &Row> {
        self.rows
            .iter()
            .filter(move |row| i64::from(row.hour) * HOUR >= time)
    }

    fn model(&self, index: u32) -> String {
        let name = self.models.get(index as usize);
        let name = name.filter(|name| !name.is_empty());
        name.cloned().unwrap_or_else(|| "Unknown".into())
    }

    fn project(&self, index: u32) -> String {
        let path = self.projects.get(index as usize);
        path.filter(|path| !path.is_empty()).map_or_else(
            || "Unknown".into(),
            |path| crate::terminal::short_path(Path::new(path)),
        )
    }

    /// Hours of the day, days or weeks, without a gap where nothing happened.
    pub fn columns(
        &self,
        period: Period,
        now: i64,
        zone: &impl Zone,
        part: Option<(Group, u32)>,
    ) -> Vec<Column> {
        let mut starts = period_starts(period, now, zone, self.first());
        starts.push(end_of(period, &starts, now, zone));
        let mut columns: Vec<_> = starts
            .windows(2)
            .map(|pair| Column {
                time: pair[0]..pair[1],
                sum: Sum::default(),
                part: Sum::default(),
            })
            .collect();
        for row in self.since(starts[0]) {
            let time = i64::from(row.hour) * HOUR;
            let at = starts.partition_point(|&start| start <= time);
            let Some(column) = columns.get_mut(at.wrapping_sub(1)) else {
                continue;
            };
            column.sum += row.sum;
            if part.is_none_or(|(group, key)| Self::key(row, group) == key) {
                column.part += row.sum;
            }
        }
        columns
    }

    fn first(&self) -> Option<i64> {
        let hours = self.rows.iter().map(|row| i64::from(row.hour) * HOUR);
        hours.min()
    }

    /// When a period begins.
    pub fn start(&self, period: Period, now: i64, zone: &impl Zone) -> i64 {
        period_starts(period, now, zone, self.first())[0]
    }
}

/// Where the days of this computer begin. Tests use a fixed offset.
pub trait Zone {
    /// Midnight before `time`, moved by a number of days.
    fn midnight(&self, time: i64, days: i32) -> i64;
}

pub struct Local;

impl Zone for Local {
    fn midnight(&self, time: i64, days: i32) -> i64 {
        // SAFETY: both functions only use the structure that is passed to them.
        unsafe {
            let mut day: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&time, &mut day).is_null() {
                return time - time.rem_euclid(24 * HOUR) + i64::from(days) * 24 * HOUR;
            }
            (day.tm_hour, day.tm_min, day.tm_sec) = (0, 0, 0);
            day.tm_mday += days;
            // The clock may have changed since. Midnight is what counts.
            day.tm_isdst = -1;
            libc::mktime(&mut day)
        }
    }
}

fn period_starts(period: Period, now: i64, zone: &impl Zone, first: Option<i64>) -> Vec<i64> {
    let days = |count: i32, step: i32| {
        let back = (0..count).rev();
        back.map(|i| zone.midnight(now, -i * step)).collect()
    };
    match period {
        Period::Today => {
            let start = zone.midnight(now, 0);
            // 23 or 25 hours on two days of the year.
            let hours = (zone.midnight(now, 1) - start) / HOUR;
            (0..hours).map(|hour| start + hour * HOUR).collect()
        }
        Period::Week => days(7, 1),
        Period::Month => days(30, 1),
        Period::All => {
            let age = (now - first.unwrap_or(now)).max(0);
            let count = (age / (24 * HOUR)) as usize + 2;
            if count <= MAX_DAYS {
                days(count.max(7) as i32, 1)
            } else {
                days(count.div_ceil(7) as i32 + 1, 7)
            }
        }
    }
}

fn end_of(period: Period, starts: &[i64], now: i64, zone: &impl Zone) -> i64 {
    match period {
        Period::Today => starts[starts.len() - 1] + HOUR,
        // The last week or day includes the rest of today.
        _ => zone.midnight(now, 1),
    }
}

pub fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |time| time.as_secs() as i64)
}

/// A time as a calendar and a clock on this computer show it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    month: usize,
    day: i32,
    weekday: usize,
    hour: i32,
}

impl Moment {
    pub fn at(time: i64) -> Self {
        // SAFETY: the function only uses the structure that is passed to it,
        // and all of its fields are numbers or an unused pointer.
        let t = unsafe {
            let mut t: libc::tm = std::mem::zeroed();
            libc::localtime_r(&time, &mut t);
            t
        };
        Self {
            month: t.tm_mon as usize % 12,
            day: t.tm_mday,
            weekday: t.tm_wday as usize % 7,
            hour: t.tm_hour,
        }
    }

    fn date(self) -> String {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        format!("{} {}", MONTHS[self.month], self.day)
    }

    fn name(self) -> &'static str {
        ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][self.weekday]
    }

    /// Below a column of a chart.
    pub fn label(self, period: Period) -> String {
        match period {
            Period::Today => format!("{:02}:00", self.hour),
            Period::Week => self.name().into(),
            _ => self.date(),
        }
    }

    pub fn title(self, period: Period) -> String {
        match period {
            Period::Today => self.label(period),
            _ => format!("{}, {}", self.name(), self.date()),
        }
    }
}

/// How long until a limit starts over.
pub fn remaining(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    match (minutes / 1440, minutes / 60 % 24, minutes % 60) {
        (0, 0, minutes) => format!("{minutes}m"),
        (0, hours, 0) => format!("{hours}h"),
        (0, hours, minutes) => format!("{hours}h {minutes}m"),
        (days, 0, _) => format!("{days}d"),
        (days, hours, _) => format!("{days}d {hours}h"),
    }
}

/// Three digits are enough to compare two amounts.
pub fn short(tokens: u64) -> String {
    let (value, unit) = match tokens {
        0..1_000 => return tokens.to_string(),
        1_000..999_500 => (tokens as f64 / 1e3, "K"),
        999_500..999_500_000 => (tokens as f64 / 1e6, "M"),
        _ => (tokens as f64 / 1e9, "B"),
    };
    let digits = match value {
        ..9.995 => 2,
        ..99.95 => 1,
        _ => 0,
    };
    let text = format!("{value:.digits$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    format!("{text}{unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two hours ahead of UTC.
    struct East;

    impl Zone for East {
        fn midnight(&self, time: i64, days: i32) -> i64 {
            let local = time + 2 * HOUR;
            local - local.rem_euclid(24 * HOUR) - 2 * HOUR + i64::from(days) * 24 * HOUR
        }
    }

    fn row(hour: i64, agent: Provider, model: u32, project: u32, input: u64) -> Row {
        Row {
            hour: hour as u32,
            agent,
            model,
            project,
            sum: Sum {
                input,
                responses: 1,
                ..Sum::default()
            },
        }
    }

    fn report(rows: Vec<Row>) -> Report {
        Report {
            models: vec!["opus".into(), "luna".into()],
            projects: vec!["/src/a".into(), "/src/b".into(), String::new()],
            rows,
            limits: vec![],
        }
    }

    #[test]
    fn a_day_begins_at_local_midnight_and_every_token_has_one_column() {
        // Noon in UTC on some day.
        let noon = 20_000 * 24 + 12;
        let now = noon * HOUR + 600;
        let report = report(vec![
            row(noon, Provider::Claude, 0, 0, 5),
            // 23:00 local time yesterday, and midnight.
            row(noon - 15, Provider::Claude, 0, 0, 70),
            row(noon - 14, Provider::Codex, 1, 1, 100),
            row(noon - 24 * 8, Provider::Codex, 1, 2, 3000),
        ]);
        let sums = |period| -> Vec<u64> {
            let columns = report.columns(period, now, &East, None);
            assert!(columns.windows(2).all(|c| c[0].time.end == c[1].time.start));
            columns.iter().map(|c| c.sum.input).collect()
        };
        let today = sums(Period::Today);
        assert_eq!((today.len(), today[0], today[14]), (24, 100, 5));
        assert_eq!(sums(Period::Week), [0, 0, 0, 0, 0, 70, 105]);
        assert_eq!(sums(Period::Month).iter().sum::<u64>(), 3175);
        assert_eq!(sums(Period::All).iter().sum::<u64>(), 3175);
        let codex = Some((Group::Agent, Provider::Codex as u32));
        let columns = report.columns(Period::Week, now, &East, codex);
        assert_eq!((columns[6].sum.input, columns[6].part.input), (105, 100));
    }

    #[test]
    fn a_long_history_becomes_weeks_that_end_today() {
        let now = 20_000 * 24 * HOUR + 5 * HOUR;
        let first = now / HOUR - 24 * 300;
        let report = report(vec![row(first, Provider::Pi, 0, 0, 9)]);
        let columns = report.columns(Period::All, now, &East, None);
        assert!((40..50).contains(&columns.len()), "{}", columns.len());
        assert_eq!(columns[0].sum.input + columns[1].sum.input, 9);
        assert_eq!(columns.last().unwrap().time.end, East.midnight(now, 1));
        let empty = Report::default().columns(Period::All, now, &East, None);
        assert_eq!(empty.len(), 7);
    }

    #[test]
    fn shares_are_sorted_and_name_an_agent_only_if_it_is_the_only_one() {
        let report = report(vec![
            row(10, Provider::Claude, 0, 0, 5),
            row(11, Provider::Codex, 1, 0, 7),
            row(11, Provider::Codex, 1, 1, 30),
            row(2, Provider::Pi, 1, 2, 999),
        ]);
        let shares = report.shares(5 * HOUR, Group::Project);
        let names: Vec<_> = shares.iter().map(|s| (&*s.name, s.sum.input)).collect();
        assert_eq!(names, [("/src/b", 30), ("/src/a", 12)]);
        assert_eq!(shares[0].agent, Some(Provider::Codex));
        assert_eq!(shares[1].agent, None);
        assert_eq!(report.shares(0, Group::Project)[0].name, "Unknown");
        assert_eq!(report.shares(5 * HOUR, Group::Model)[1].name, "opus");
    }

    #[test]
    fn the_clock_of_this_computer_has_whole_days() {
        let now = 1_798_747_143;
        let day = Local.midnight(now, 1) - Local.midnight(now, 0);
        assert!((23 * HOUR..=25 * HOUR).contains(&day));
        assert!((0..25 * HOUR).contains(&(now - Local.midnight(now, 0))));
    }

    #[test]
    fn a_moment_has_the_words_of_its_period() {
        let moment = Moment {
            month: 11,
            day: 3,
            weekday: 4,
            hour: 7,
        };
        assert_eq!(moment.label(Period::Today), "07:00");
        assert_eq!(moment.label(Period::Week), "Thu");
        assert_eq!(moment.title(Period::Month), "Thu, Dec 3");
        let midnight = Moment::at(Local.midnight(now(), 0));
        assert_eq!(midnight.hour, 0);
    }

    #[test]
    fn the_time_that_is_left_has_two_units_at_most() {
        for (seconds, text) in [
            (-5, "0m"),
            (59 * 60, "59m"),
            (3600, "1h"),
            (3 * 3600 + 25 * 60, "3h 25m"),
            (2 * 86_400 + 60, "2d"),
            (86_400 + 5 * 3600, "1d 5h"),
        ] {
            assert_eq!(remaining(seconds), text);
        }
    }

    #[test]
    fn amounts_keep_three_digits() {
        for (tokens, text) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1K"),
            (1_234, "1.23K"),
            (45_678, "45.7K"),
            (999_499, "999K"),
            (999_500, "1M"),
            (12_000_000, "12M"),
            (100_000, "100K"),
            (3_456_000_000, "3.46B"),
        ] {
            assert_eq!(short(tokens), text);
        }
    }
}
