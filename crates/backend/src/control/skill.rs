//! The skill that teaches coding agents the commands of `client`. It ships
//! inside the program, so its text always fits the version that installs it.
use super::client::SkillCommand;
use crate::agents::Provider;
use anyhow::{Context as _, Result, bail};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

const TEXT: &str = include_str!("../../../../share/skills/multi-term/SKILL.md");
/// Every copy has this line. A file without it was written by someone else.
const MARK: &str = "<!-- Managed by Multi Term.";

#[derive(Debug, PartialEq)]
enum State {
    Missing,
    Current,
    Outdated,
    /// Not ours to replace or remove.
    Foreign,
}

struct Copy {
    readers: &'static str,
    path: PathBuf,
}

impl Copy {
    fn state(&self) -> io::Result<State> {
        Ok(match fs::read_to_string(&self.path) {
            Ok(text) if text == TEXT => State::Current,
            Ok(text) if text.contains(MARK) => State::Outdated,
            Ok(_) => State::Foreign,
            Err(e) if e.kind() == io::ErrorKind::NotFound => State::Missing,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => State::Foreign,
            Err(e) => return Err(e),
        })
    }

    fn write(&self) -> Result<()> {
        let dir = self.path.parent().expect("a file in a directory");
        fs::create_dir_all(dir).with_context(|| format!("Cannot create {}", dir.display()))?;
        // An agent can start at any moment and must not read half a file.
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(TEXT.as_bytes())?;
        fs::set_permissions(
            file.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o644),
        )?;
        file.persist(&self.path)
            .with_context(|| format!("Cannot write {}", self.path.display()))?;
        Ok(())
    }
}

/// Claude Code has a folder of its own. The others share one.
fn copies(home: &Path, claude: Option<PathBuf>) -> [Copy; 2] {
    let file = |root: PathBuf| root.join("skills/multi-term/SKILL.md");
    [
        Copy {
            readers: "Claude Code",
            path: file(claude.unwrap_or_else(|| home.join(".claude"))),
        },
        Copy {
            readers: "Codex, OpenCode, Copilot, Pi and Antigravity",
            path: file(home.join(".agents")),
        },
    ]
}

fn installed() -> Result<[Copy; 2]> {
    let home = env::home_dir().context("Cannot find your home directory")?;
    let claude = env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute());
    Ok(copies(&home, claude))
}

/// Installs or updates every copy. Returns what to tell the user.
pub fn install() -> Result<String> {
    install_in(&installed()?)
}

fn install_in(copies: &[Copy]) -> Result<String> {
    for copy in copies {
        if copy.state()? == State::Foreign {
            bail!(
                "{} is not from Multi Term. Move it away to install the skill",
                copy.path.display()
            );
        }
    }
    let mut text = String::new();
    for copy in copies {
        if copy.state()? != State::Current {
            copy.write()?;
        }
        text.push_str(&format!("{}: {}\n", copy.readers, copy.path.display()));
    }
    Ok(text)
}

/// Whether agents know the commands of this version.
pub fn is_installed() -> bool {
    installed().is_ok_and(|copies| {
        copies
            .iter()
            .all(|copy| matches!(copy.state(), Ok(State::Current)))
    })
}

/// An update of the program brings an installed skill along. It never adds one.
pub fn refresh() {
    for copy in installed().into_iter().flatten() {
        if matches!(copy.state(), Ok(State::Outdated)) {
            let _ = copy.write();
        }
    }
}

pub fn command(command: SkillCommand) -> Result<ExitCode> {
    let mut out = io::stdout().lock();
    match command {
        SkillCommand::Show => out.write_all(TEXT.as_bytes())?,
        SkillCommand::Install => {
            let text = install()?;
            writeln!(
                out,
                "Installed. New agent sessions will use it.\n{}",
                text.trim_end()
            )?;
            if Provider::ALL.iter().all(|p| p.executable().is_none()) {
                writeln!(out, "No agent CLI was found on your PATH.")?;
            }
        }
        SkillCommand::Status => {
            let mut status = ExitCode::SUCCESS;
            for copy in installed()? {
                let state = match copy.state()? {
                    State::Current => "installed",
                    State::Outdated => "outdated, run multi-term skill install",
                    State::Missing => "not installed",
                    State::Foreign => "another skill has this name",
                };
                if state != "installed" {
                    status = ExitCode::FAILURE;
                }
                writeln!(out, "{}: {state}\n  {}", copy.readers, copy.path.display())?;
            }
            return Ok(status);
        }
        SkillCommand::Remove => {
            for copy in installed()? {
                match copy.state()? {
                    State::Current | State::Outdated => {
                        fs::remove_file(&copy.path)?;
                        // Only succeeds if nothing else is in there.
                        let _ = fs::remove_dir(copy.path.parent().unwrap());
                        writeln!(out, "Removed {}", copy.path.display())?;
                    }
                    State::Foreign => writeln!(out, "Kept {}", copy.path.display())?,
                    State::Missing => {}
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_updated_but_files_of_others_are_kept() {
        let home = tempfile::tempdir().unwrap();
        let copies = copies(home.path(), None);
        assert_eq!(copies[0].state().unwrap(), State::Missing);
        install_in(&copies).unwrap();
        for copy in &copies {
            assert_eq!(copy.state().unwrap(), State::Current);
        }
        fs::write(&copies[0].path, format!("old\n{MARK} -->")).unwrap();
        assert_eq!(copies[0].state().unwrap(), State::Outdated);
        fs::write(&copies[1].path, "mine").unwrap();
        // Nothing changes unless everything can.
        assert!(install_in(&copies).is_err());
        assert_eq!(copies[0].state().unwrap(), State::Outdated);
        assert_eq!(fs::read_to_string(&copies[1].path).unwrap(), "mine");
    }

    #[test]
    fn the_skill_meets_the_limits_of_every_agent() {
        let header = TEXT.strip_prefix("---\n").unwrap();
        let (header, body) = header.split_once("\n---\n").unwrap();
        let field = |name: &str| {
            header
                .lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
                .unwrap()
        };
        assert_eq!(field("name"), "multi-term");
        assert!(field("description").len() <= 1024);
        assert!(
            !field("description").contains(": "),
            "invalid as plain YAML"
        );
        assert!(body.contains(MARK));
        assert!(body.lines().count() < 500);
        // Reading and messages only. Anything that acts asks the user first.
        for tool in field("allowed-tools").split(", ") {
            let verb = tool.strip_prefix("Bash(multi-term ").unwrap();
            let verb = verb.trim_end_matches([')', '*', ' ']);
            assert!(["ls", "read", "wait", "team"].contains(&verb), "{tool}");
        }
    }

    #[test]
    fn every_command_in_the_skill_can_be_parsed() {
        let mut found = 0;
        for line in TEXT.lines().filter(|l| l.starts_with("multi-term ")) {
            let line = line.split(" #").next().unwrap().trim();
            assert!(super::super::client::understands(line), "{line}");
            found += 1;
        }
        assert!(found >= 12);
    }
}
