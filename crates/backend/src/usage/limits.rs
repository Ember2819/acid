//! How much of a plan is left. Both CLIs write down what they last heard.
use super::read::{Limits, seconds};
use crate::agents::Provider;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{env, fs, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub agent: Provider,
    pub name: String,
    /// From 0 to 100.
    pub percent: f32,
    /// Seconds since 1970.
    pub resets: i64,
    pub seen: i64,
}

fn duration(minutes: u64) -> String {
    match minutes {
        10_080 => "Week".into(),
        1_440 => "Day".into(),
        m if m % 1_440 == 0 => format!("{} days", m / 1_440),
        m if m % 60 == 0 => format!("{} hours", m / 60),
        m => format!("{m} minutes"),
    }
}

pub(super) fn codex(known: &Limits) -> impl Iterator<Item = Limit> {
    known
        .windows
        .iter()
        .map(|&(minutes, percent, resets)| Limit {
            agent: Provider::Codex,
            name: duration(minutes),
            percent,
            resets,
            seen: known.time,
        })
}

pub(super) fn claude() -> Vec<Limit> {
    let home = env::home_dir().unwrap_or_default();
    let file = env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|path| !path.is_empty())
        .map_or(home, PathBuf::from)
        .join(".claude.json");
    let config = fs::read(file)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok());
    config
        .map(|config: Value| claude_limits(&config))
        .unwrap_or_default()
}

fn claude_limits(config: &Value) -> Vec<Limit> {
    let known = &config["cachedUsageUtilization"];
    let seen = known["fetchedAtMs"].as_i64().unwrap_or(0) / 1000;
    let windows = known["utilization"].as_object();
    let windows = windows.into_iter().flatten().filter_map(|(key, value)| {
        let name = match key.as_str() {
            "five_hour" => "5 hours".to_owned(),
            "seven_day" => "Week".to_owned(),
            // One that counts a single model.
            key => {
                let model = key.strip_prefix("seven_day_")?.replace('_', " ");
                format!("Week, {model} only")
            }
        };
        let percent = value["utilization_precise"].as_f64();
        Some(Limit {
            agent: Provider::Claude,
            name,
            percent: percent.or_else(|| value["utilization"].as_f64())? as f32,
            resets: seconds(value["resets_at"].as_str()?)?,
            seen,
        })
    });
    let mut limits: Vec<_> = windows.collect();
    // The short one first, whatever the order in the file.
    limits.sort_by_key(|limit| (limit.name != "5 hours", limit.name.len()));
    limits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_of_a_plan_have_names_and_unknown_ones_are_left_out() {
        let config = serde_json::json!({"cachedUsageUtilization": {
            "fetchedAtMs": 9000,
            "utilization": {
                "seven_day": {"utilization": 98, "utilization_precise": 97.2,
                    "resets_at": "1970-01-02T00:00:00+00:00"},
                "five_hour": {"utilization": 62, "resets_at": "1970-01-01T01:00:00+00:00"},
                "seven_day_opus": null,
                "limits": [{"percent": 1}],
                "extra_usage": {"utilization": null},
                "seven_day_breakdown": {"rows": []},
            },
        }});
        let limits = claude_limits(&config);
        let short: Vec<_> = limits
            .iter()
            .map(|l| (&*l.name, l.percent, l.resets, l.seen))
            .collect();
        assert_eq!(
            short,
            [("5 hours", 62., 3600, 9), ("Week", 97.2, 86_400, 9)]
        );
        assert!(claude_limits(&Value::Null).is_empty());
        let codex: Vec<_> = codex(&Limits {
            time: 1,
            windows: vec![(300, 5., 2), (10_080, 33., 3)],
        })
        .collect();
        assert_eq!((&*codex[0].name, &*codex[1].name), ("5 hours", "Week"));
        assert_eq!(duration(4_320), "3 days");
    }
}
