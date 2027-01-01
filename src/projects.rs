//! Project bookmarks point to named sessions. Only the host owns the layout.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
pub struct Project {
    pub directory: PathBuf,
    pub session: String,
}
fn path() -> Result<PathBuf> {
    Ok(backend::worktree::state_dir()?.join("projects/workspaces.json"))
}
fn decode(text: &str) -> Result<Vec<Project>> {
    if text.trim().is_empty() {
        return Ok(vec![]);
    }
    let entries: Vec<Project> = serde_json::from_str(text)?;
    for p in &entries {
        crate::launch::validate_name(&p.session)?;
        ensure!(
            p.directory.is_absolute(),
            "Expected an absolute project directory"
        );
    }
    Ok(entries)
}
pub fn load() -> Result<Vec<Project>> {
    decode(&crate::settings::read(&path()?)?)
}
/// Keep the last active pin first. Activation of unpinned windows is a no-op.
pub fn activated(name: &str) {
    let Ok(file) = path() else { return };
    if !file.is_file() {
        return;
    }
    let _ = crate::settings::atomic_update(&file, |source| {
        let mut entries = decode(source)?;
        if let Some(index) = entries.iter().position(|p| p.session == name)
            && index > 0
        {
            entries[..=index].rotate_right(1);
            return Ok(serde_json::to_string_pretty(&entries)?);
        }
        Ok(source.into())
    });
}
pub fn pinned(name: &str) -> bool {
    load().is_ok_and(|projects| projects.iter().any(|p| p.session == name))
}
impl Project {
    pub fn name(&self) -> String {
        self.directory
            .file_name()
            .unwrap_or(self.directory.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
    pub fn save(&self, remove: bool) -> Result<()> {
        crate::settings::atomic_update(&path()?, |text| {
            let mut projects = decode(text)?;
            if !remove {
                ensure!(
                    !projects
                        .iter()
                        .any(|p| p.directory == self.directory && p.session != self.session),
                    "Folder saved under another session"
                );
            }
            projects.retain(|p| p.session != self.session);
            if !remove {
                projects.insert(0, self.clone());
            }
            Ok(serde_json::to_string_pretty(&projects)?)
        })
    }
    pub fn folder(input: &str) -> Result<Self> {
        let dir = if let Some(rest) = input.strip_prefix("~/") {
            std::env::home_dir().unwrap_or_default().join(rest)
        } else {
            PathBuf::from(input)
        };
        ensure!(
            dir.is_absolute() && dir.is_dir(),
            "Enter a full folder path or ~/project"
        );
        let directory = dir.canonicalize()?;
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        directory.hash(&mut hasher);
        let mut item = Self {
            directory,
            session: String::new(),
        };
        let name = item.name();
        let prefix = &name[..name.floor_char_boundary(name.len().min(28))];
        item.session = format!("{}-{:016x}", prefix, hasher.finish());
        crate::launch::validate_name(&item.session)?;
        Ok(item)
    }
}
