//! The agent skill that ships inside the program, so its instructions always
//! describe this version's commands.
use super::Exit;
use anyhow::{Context, Result};
use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub const TEXT: &str = include_str!("../../share/skill/multi-term/SKILL.md");
const NAME: &str = "multi-term";

pub struct Place {
    pub agent: &'static str,
    /// Exists once the agent has been used.
    home: PathBuf,
    folder: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Missing,
    Current,
    /// An earlier version, or one that somebody has edited.
    Different,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            Self::Missing => "not installed",
            Self::Current => "installed",
            Self::Different => "different",
        }
    }
}

fn places_in(home: &Path) -> [Place; 3] {
    let at = |agent, config: &str, skills: &str| Place {
        agent,
        home: home.join(config),
        folder: home.join(config).join(skills).join(NAME),
    };
    [
        at("codex", ".codex", "skills"),
        at("claude", ".claude", "skills"),
        at("antigravity", ".gemini", "config/skills"),
    ]
}

/// The agents named, or those this user has.
pub fn places(names: &[String]) -> Result<Vec<Place>, Exit> {
    let home = env::home_dir().context("Cannot find your home directory")?;
    let all = places_in(&home);
    if let Some(name) = names
        .iter()
        .find(|name| !all.iter().any(|place| place.agent == **name))
    {
        return Err(Exit::usage(format!(
            "Unknown agent {name:?}. Choose codex, claude or antigravity"
        )));
    }
    Ok(all
        .into_iter()
        .filter(|place| {
            if names.is_empty() {
                place.home.is_dir()
            } else {
                names.iter().any(|name| name == place.agent)
            }
        })
        .collect())
}

impl Place {
    pub fn file(&self) -> PathBuf {
        self.folder.join("SKILL.md")
    }

    pub fn state(&self) -> Result<State> {
        match fs::read(self.file()) {
            Ok(text) if text == TEXT.as_bytes() => Ok(State::Current),
            Ok(_) => Ok(State::Different),
            // A link to nowhere is somebody's, and must not be replaced.
            Err(_) if self.linked() => Ok(State::Different),
            // So is a file where a folder belongs, or the other way around.
            Err(e) if matches!(e.kind(), ErrorKind::NotADirectory | ErrorKind::IsADirectory) => {
                Ok(State::Different)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(State::Missing),
            Err(e) => Err(e).with_context(|| format!("Cannot read {}", self.file().display())),
        }
    }

    fn check(&self, force: bool) -> Result<State> {
        let state = self.state()?;
        anyhow::ensure!(
            state != State::Different || force,
            "{} is not this version's. Add --force to replace or remove it",
            self.file().display()
        );
        Ok(state)
    }

    fn linked(&self) -> bool {
        self.folder.is_symlink() || self.file().is_symlink()
    }

    /// Writes through links, so one source can serve several agents.
    pub fn install(&self, force: bool) -> Result<()> {
        let state = self.check(force)?;
        if state == State::Current {
            return Ok(());
        }
        if state == State::Different {
            // Nothing can be written through these, so make room. A directory
            // is only removed if it is empty.
            if dangling(&self.folder) || self.folder.is_file() {
                fs::remove_file(&self.folder)?;
            }
            let file = self.file();
            if dangling(&file) {
                fs::remove_file(&file)?;
            } else if file.is_dir() {
                fs::remove_dir(&file)
                    .with_context(|| format!("Cannot replace {}", file.display()))?;
            }
        }
        fs::create_dir_all(&self.folder)
            .with_context(|| format!("Cannot create {}", self.folder.display()))?;
        crate::settings::atomic_update(&self.file(), |_| Ok(TEXT.to_owned()))
    }

    /// Leaves behind anything else that is in the folder.
    fn delete(&self) -> Result<()> {
        let file = self.file();
        let gone = |result: std::io::Result<()>| match result {
            // Two agents can share one folder through a link further up.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(()),
            result => result.with_context(|| format!("Cannot remove {}", file.display())),
        };
        if self.folder.is_symlink() || self.folder.is_file() {
            return gone(fs::remove_file(&self.folder));
        }
        if file.is_dir() && !file.is_symlink() {
            gone(fs::remove_dir(&file))?;
        } else {
            gone(fs::remove_file(&file))?;
        }
        let _ = fs::remove_dir(&self.folder);
        Ok(())
    }
}

fn dangling(path: &Path) -> bool {
    path.is_symlink() && !path.exists()
}

/// Removes the skill from all of these, or from none if one is not ours.
pub fn remove(places: &[Place], force: bool) -> Result<()> {
    let mut installed = vec![];
    for place in places {
        if place.check(force)? != State::Missing {
            installed.push(place);
        }
    }
    // Links go first, so that none is left pointing at what was deleted.
    installed.sort_by_key(|place| !place.linked());
    installed.into_iter().try_for_each(Place::delete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn installs_updates_and_removes_only_what_it_should() {
        let home = tempfile::tempdir().unwrap();
        let [codex, claude, _] = places_in(home.path());
        assert_eq!(codex.state().unwrap(), State::Missing);
        codex.install(false).unwrap();
        assert_eq!(codex.state().unwrap(), State::Current);

        fs::create_dir_all(claude.folder.parent().unwrap()).unwrap();
        symlink(&codex.folder, &claude.folder).unwrap();
        fs::write(codex.file(), "my own notes").unwrap();
        assert!(
            claude.install(false).is_err() && remove(std::slice::from_ref(&claude), false).is_err()
        );
        assert_eq!(fs::read_to_string(codex.file()).unwrap(), "my own notes");
        claude.install(true).unwrap();
        assert!(claude.folder.is_symlink());
        assert_eq!(codex.state().unwrap(), State::Current);

        remove(std::slice::from_ref(&claude), false).unwrap();
        assert_eq!(claude.state().unwrap(), State::Missing);
        assert_eq!(codex.state().unwrap(), State::Current);
        fs::write(codex.folder.join("mine.txt"), "").unwrap();
        remove(std::slice::from_ref(&codex), false).unwrap();
        assert!(!codex.file().exists() && codex.folder.join("mine.txt").exists());
    }

    #[test]
    fn shared_copies_are_removed_together_or_not_at_all() {
        let home = tempfile::tempdir().unwrap();
        let places = places_in(home.path());
        let [codex, claude, antigravity] = &places;
        codex.install(false).unwrap();
        fs::create_dir_all(claude.folder.parent().unwrap()).unwrap();
        symlink(&codex.folder, &claude.folder).unwrap();
        fs::create_dir_all(&antigravity.folder).unwrap();
        fs::write(antigravity.file(), "my own notes").unwrap();
        assert!(remove(&places, false).is_err());
        assert!(codex.file().exists() && claude.folder.is_symlink());

        fs::write(antigravity.file(), TEXT).unwrap();
        remove(&places, false).unwrap();
        for place in &places {
            assert_eq!(place.state().unwrap(), State::Missing);
            assert!(!place.folder.is_symlink());
        }
    }

    #[test]
    fn force_replaces_broken_links_and_wrong_kinds_of_file() {
        let home = tempfile::tempdir().unwrap();
        let [codex, claude, antigravity] = places_in(home.path());
        for place in [&codex, &claude, &antigravity] {
            fs::create_dir_all(place.folder.parent().unwrap()).unwrap();
        }
        symlink(home.path().join("nowhere"), &codex.folder).unwrap();
        fs::create_dir(&claude.folder).unwrap();
        symlink(home.path().join("nowhere/SKILL.md"), claude.file()).unwrap();
        fs::write(&antigravity.folder, "").unwrap();
        for place in [codex, claude, antigravity] {
            assert_eq!(place.state().unwrap(), State::Different);
            assert!(place.install(false).is_err());
            place.install(true).unwrap();
            assert_eq!(place.state().unwrap(), State::Current);
            fs::remove_file(place.file()).unwrap();
            fs::create_dir(place.file()).unwrap();
            assert_eq!(place.state().unwrap(), State::Different);
            place.install(true).unwrap();
            assert_eq!(place.state().unwrap(), State::Current);
        }
    }

    #[test]
    fn the_skill_has_the_header_agents_look_for() {
        let mut lines = TEXT.lines();
        assert_eq!(lines.next(), Some("---"));
        assert_eq!(lines.next(), Some("name: multi-term"));
        let about = lines.next().unwrap().strip_prefix("description: ").unwrap();
        assert!((50..1024).contains(&about.len()));
        assert!(!about.contains(": "), "would need quotes in YAML");
    }

    /// The instructions must not mention commands that do not exist.
    #[test]
    fn every_command_in_the_skill_parses() {
        let mut checked = 0;
        for line in TEXT.lines() {
            let Some(at) = line.trim_start().strip_prefix("mt ") else {
                continue;
            };
            let at = at.split("  #").next().unwrap();
            // Quoted words are the odd parts between quotes.
            let mut words = vec![];
            for (i, part) in at.split(['"', '\'']).enumerate() {
                if i % 2 == 1 {
                    words.push(part.into());
                } else {
                    words.extend(part.split_whitespace().map(Into::into));
                }
            }
            if let Err(e) = super::super::check(words) {
                panic!("{line}\n{}", e.message);
            }
            checked += 1;
        }
        assert!(checked > 30, "only found {checked} examples");
    }
}
