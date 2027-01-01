//! Change only Codex's user-level enable flag. Never edit the skill, shared
//! project files or a server command. Preserve comments and refuse stale UI.
use super::*;
use anyhow::bail;
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, TableLike, value};

fn flag(table: &mut dyn TableLike, enabled: bool) {
    if let Some(value) = table.get_mut("enabled").and_then(Item::as_value_mut) {
        let decor = value.decor().clone();
        *value = enabled.into();
        *value.decor_mut() = decor;
    } else {
        table.insert("enabled", value(enabled));
    }
}

pub(super) fn set(
    path: &Path,
    target: &Switch,
    enabled: bool,
    revision: Option<settings::Revision>,
) -> Result<()> {
    settings::atomic_update(path, |source| {
        ensure!(
            settings::revision(path)? == revision,
            "Settings changed. Refresh and try again."
        );
        let mut doc = source
            .parse::<DocumentMut>()
            .ok()
            .context("Cannot edit the Codex configuration")?;
        match target {
            Switch::Server(name) => {
                let server = doc
                    .get_mut("mcp_servers")
                    .and_then(|m| m.get_mut(name))
                    .and_then(Item::as_table_like_mut)
                    .context("Server configuration changed")?;
                flag(server, enabled);
            }
            Switch::Skill(file) => {
                let skills = doc
                    .entry("skills")
                    .or_insert(Item::Table(Table::new()))
                    .as_table_mut()
                    .context("Edit inline skill settings directly in Codex")?;
                let records = skills
                    .entry("config")
                    .or_insert(Item::ArrayOfTables(ArrayOfTables::new()))
                    .as_array_of_tables_mut()
                    .context("Edit inline skill settings directly in Codex")?;
                if let Some(record) = records
                    .iter_mut()
                    .find(|t| t.get("path").and_then(Item::as_str) == Some(file))
                {
                    flag(record, enabled);
                } else if !enabled {
                    let mut record = Table::new();
                    record.insert("path", value(file.as_str()));
                    record.insert("enabled", value(false));
                    records.push(record);
                } else {
                    bail!("This entry is disabled by another setting");
                }
            }
        }
        Ok(doc.to_string())
    })
}
