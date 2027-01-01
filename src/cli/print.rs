//! Replies for people. `--json` prints them as they came.
use crate::control::Identity;
use serde_json::Value;
use std::fmt::Write;

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// Columns as wide as their longest cell.
pub fn table(rows: &[Vec<String>]) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let width = |i: usize| {
        let cells = rows.iter().filter_map(|row| row.get(i));
        cells.map(|cell| cell.chars().count()).max().unwrap_or(0)
    };
    let widths: Vec<_> = (0..columns).map(width).collect();
    let mut out = String::new();
    for row in rows {
        let mut line = String::new();
        for (cell, width) in row.iter().zip(&widths) {
            let _ = write!(line, "{cell:width$}  ");
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

pub fn sessions(found: &[Identity]) -> String {
    let rows: Vec<_> = found
        .iter()
        .map(|session| {
            let kind = if session.ephemeral { "ephemeral" } else { "" };
            vec![
                session.name.clone(),
                format!("pid {}", session.pid),
                kind.into(),
            ]
        })
        .collect();
    table(&rows)
}

pub fn session(reply: &Value) -> String {
    let mut rows = vec![];
    for tab in list(&reply["tabs"]) {
        for pane in list(&tab["panes"]) {
            let mut marks = vec![text(&pane["state"])];
            for mark in ["focused", "floating"] {
                if pane[mark] == true {
                    marks.push(mark.into());
                }
            }
            if !pane["exited"].is_null() {
                marks.push(format!("exited {}", pane["exited"]));
            }
            rows.push(vec![
                format!("tab {} {}", tab["position"], text(&tab["name"]))
                    .trim_end()
                    .into(),
                format!("pane {}", pane["id"]),
                text(&pane["kind"]),
                format!("{}x{}", pane["columns"], pane["rows"]),
                marks.join(","),
                text(&pane["title"]),
                text(&pane["directory"]),
            ]);
        }
    }
    let window = if reply["window"] == true {
        text(&reply["view"]["mode"])
    } else {
        "no window".into()
    };
    let name = text(&reply["name"]);
    format!("{name}, pid {}, {window}\n{}", reply["pid"], table(&rows))
}

/// One line for each field.
pub fn fields(reply: &Value) -> String {
    let rows: Vec<_> = reply
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| vec![key.replace('_', " "), text(value)])
        .collect();
    table(&rows)
}

/// Preferences as config.toml names them.
pub fn fields_as_written(reply: &Value) -> String {
    let rows: Vec<_> = reply
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| vec![key.clone(), text(value)])
        .collect();
    table(&rows)
}

pub fn lines(reply: &Value) -> String {
    list(reply).iter().map(|line| text(line) + "\n").collect()
}

pub fn matches(reply: &Value) -> String {
    let mut out = String::new();
    for hit in list(&reply["matches"]) {
        let at = format!("{}:{}:{}", hit["pane"], hit["line"], hit["column"]);
        let _ = writeln!(out, "{at}: {}", text(&hit["text"]));
    }
    out
}

/// What the window shows. `all` adds every element that can be clicked.
pub fn window(reply: &Value, all: bool) -> String {
    if reply["closed"] == true {
        return "The window has closed\n".into();
    }
    let mut out = format!(
        "window {}, {}x{}, {}",
        text(&reply["window"]),
        reply["width"],
        reply["height"],
        text(&reply["mode"])
    );
    if reply["zoomed"] == true {
        out.push_str(", zoomed");
    }
    let _ = writeln!(out, ", pane {}", reply["selected_pane"]);
    let menu = &reply["menu"];
    if !menu.is_null() {
        let _ = write!(out, "menu {}", text(&menu["name"]));
        if let Some(typed) = menu["text"].as_str() {
            let _ = write!(out, ", text {typed:?}");
        }
        out.push('\n');
    }
    for (name, value) in [
        ("note", &menu["note"]),
        ("toast", &reply["toast"]),
        ("alert", &reply["alert"]),
        ("paused", &reply["paused"]),
    ] {
        if !value.is_null() {
            let _ = writeln!(out, "{name}: {}", text(value));
        }
    }
    let rows: Vec<_> = list(&menu["rows"])
        .iter()
        .map(|row| {
            let mark = if row["selected"] == true { ">" } else { " " };
            vec![
                format!("{mark} {}", text(&row["ref"])),
                text(&row["label"]),
                text(&row["detail"]),
            ]
        })
        .collect();
    if !rows.is_empty() {
        out.push_str("\nrows\n");
        out.push_str(&table(&rows));
    }
    if all {
        let rows: Vec<_> = list(&reply["elements"])
            .iter()
            .map(|element| {
                let mark = if element["selected"] == true {
                    ">"
                } else {
                    " "
                };
                vec![
                    format!("{mark} {}", text(&element["ref"])),
                    text(&element["label"]),
                    format!(
                        "{},{} {}x{}",
                        element["x"], element["y"], element["width"], element["height"]
                    ),
                ]
            })
            .collect();
        out.push_str("\nelements\n");
        out.push_str(&table(&rows));
    }
    out
}
