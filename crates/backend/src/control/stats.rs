//! `multi-term stats` prints the token counts. It reads the logs of the agents
//! itself, so it also works without a session.
use crate::usage::{self, Group, Limit, Local, Period, Progress, Report, Share, short};
use anyhow::{Result, bail};
use serde_json::json;

#[derive(Debug, Default, PartialEq)]
pub struct Options {
    pub period: Period,
    pub group: Group,
    pub json: bool,
}

/// Lines of a list before the rest becomes one.
const MOST: usize = 12;

pub fn period(name: &str) -> Result<Period> {
    Ok(match name {
        "today" => Period::Today,
        "week" => Period::Week,
        "month" => Period::Month,
        "all" => Period::All,
        other => bail!("Choose today, week, month or all instead of {other}"),
    })
}

pub fn group(name: &str) -> Result<Group> {
    Ok(match name {
        "agent" => Group::Agent,
        "model" => Group::Model,
        "project" => Group::Project,
        other => bail!("Choose agent, model or project instead of {other}"),
    })
}

pub fn text(options: &Options) -> Result<String> {
    let report = usage::scan(&Progress::default())?;
    let now = usage::now();
    let since = report.start(options.period, now, &Local);
    let shares = report.shares(since, options.group);
    Ok(if options.json {
        document(&report, &shares, now)
    } else {
        table(&report.limits, options, shares, now)
    })
}

fn document(report: &Report, shares: &[Share], now: i64) -> String {
    let shares = shares.iter().map(|share| {
        json!({
            "name": share.name,
            "agent": share.agent,
            "input": share.sum.input,
            "cached": share.sum.cached,
            "output": share.sum.output,
            "total": share.sum.total(),
            "responses": share.sum.responses,
            "recorded_cost_usd": share.sum.cost as f64 / 1e6,
        })
    });
    let limits = report.limits.iter().filter(|limit| limit.resets > now);
    let limits: Vec<_> = limits.collect();
    json!({"usage": shares.collect::<Vec<_>>(), "limits": limits}).to_string()
}

fn table(limits: &[Limit], options: &Options, mut shares: Vec<Share>, now: i64) -> String {
    let mut total = usage::Sum::default();
    for share in &shares {
        total += share.sum;
    }
    if shares.len() > MOST {
        let mut rest = usage::Sum::default();
        for share in shares.drain(MOST - 1..) {
            rest += share.sum;
        }
        shares.push(Share {
            key: u32::MAX,
            name: "Others".into(),
            agent: None,
            sum: rest,
        });
    }
    let title = options.group.label();
    let names = shares.iter().map(|share| share.name.chars().count());
    let width = names.chain([title.len()]).max().unwrap_or(0);
    let line = |name: &str, sum: &usage::Sum| {
        format!(
            "{name:<width$}  {:>7}  {:>7}  {:>7}  {:>7}\n",
            short(sum.input),
            short(sum.cached),
            short(sum.output),
            short(sum.total())
        )
    };
    let period = options.period.label();
    let mut text = format!("{period}\n\n");
    if shares.is_empty() {
        text += "No tokens used\n";
    } else {
        text += &format!(
            "{title:<width$}  {:>7}  {:>7}  {:>7}  {:>7}\n",
            "Input", "Cached", "Output", "Total"
        );
        for share in &shares {
            text += &line(&share.name, &share.sum);
        }
        if shares.len() > 1 {
            text += &line("Total", &total);
        }
    }
    let known = limits.iter().filter(|limit| limit.resets > now);
    let known: Vec<_> = known.collect();
    if !known.is_empty() {
        text += "\nPlan limits\n";
        for limit in known {
            text += &format!(
                "{:<12} {:<12} {:>4.0}% used, resets in {}\n",
                limit.agent.label(),
                limit.name,
                limit.percent,
                usage::remaining(limit.resets - now)
            );
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Provider;

    #[test]
    fn a_long_list_ends_with_the_rest() {
        let shares = (1..=20).map(|i| Share {
            key: i,
            name: format!("model-{i}"),
            agent: None,
            sum: usage::Sum {
                input: 1000,
                ..Default::default()
            },
        });
        let limit = |resets| Limit {
            agent: Provider::Claude,
            name: "Week".into(),
            percent: 97.2,
            resets,
            seen: 0,
        };
        let options = Options::default();
        let text = table(&[limit(5), limit(7300)], &options, shares.collect(), 100);
        assert_eq!(text.matches("model-").count(), MOST - 1);
        let sums = |name: &str| {
            let line = text.lines().find(|line| line.starts_with(name)).unwrap();
            line.split_whitespace().last().unwrap().to_owned()
        };
        assert_eq!((sums("Others"), sums("Total")), ("9K".into(), "20K".into()));
        assert_eq!(text.matches("% used").count(), 1);
        assert!(text.contains("97% used, resets in 2h"), "{text}");
        assert!(table(&[], &options, vec![], 0).contains("No tokens used"));
    }
}
