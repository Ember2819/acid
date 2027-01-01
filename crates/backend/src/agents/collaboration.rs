//! Ephemeral, per-team coordination. These are logical project paths, including
//! across separate worktrees. Claims never open a file or change permissions.
use super::Member;
use crate::layout::Id;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Collaboration {
    pub posts: Vec<(String, String)>,
    pub claims: Vec<(Id, String)>,
}

fn relative(path: &str) -> Result<String> {
    let path = Path::new(path.trim());
    ensure!(
        path.as_os_str().len() <= 512
            && !path.to_string_lossy().chars().any(char::is_control)
            && path
                .components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
        "Use a project-relative path without .. or control characters (up to 512 bytes)"
    );
    let normalized: PathBuf = path
        .components()
        .filter(|c| *c != Component::CurDir)
        .collect();
    ensure!(
        !normalized.as_os_str().is_empty(),
        "Name a file or subdirectory"
    );
    Ok(normalized.to_string_lossy().into_owned())
}

impl Collaboration {
    pub fn post(&mut self, author: String, text: &str) -> Result<()> {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        ensure!(
            !text.is_empty() && text.len() <= 1024 && !text.chars().any(char::is_control),
            "Post 1–1024 bytes of plain text"
        );
        if self.posts.len() >= 32 {
            self.posts.remove(0);
        }
        self.posts.push((author, text));
        Ok(())
    }

    pub fn release_all(&mut self, id: Id) {
        self.claims.retain(|(owner, _)| *owner != id);
    }

    pub fn reserve(
        &mut self,
        members: &[Member],
        id: Id,
        path: &str,
        release: bool,
    ) -> Result<String> {
        let path = relative(path)?;
        if release {
            let pos = self
                .claims
                .iter()
                .position(|(owner, p)| *owner == id && *p == path);
            let index = pos.ok_or_else(|| anyhow::anyhow!("You do not hold a claim on {path}"))?;
            self.claims.remove(index);
            return Ok(format!("Released {path}"));
        }
        for (owner, p) in &self.claims {
            if *owner == id {
                if *p == path {
                    return Ok(format!("Already claimed {path}"));
                }
            } else if Path::new(&path).starts_with(p) || Path::new(p).starts_with(&path) {
                let who = name(members, *owner);
                anyhow::bail!(
                    "{who} already claimed {p}. Coordinate with {who} before editing {path}"
                );
            }
        }
        ensure!(
            self.claims.len() < 64,
            "Release an unused claim first (64 per team)"
        );
        self.claims.push((id, path.clone()));
        Ok(format!("Claimed {path}"))
    }

    pub fn feed(&self, members: &[Member]) -> String {
        let mut lines = vec!["File claims".to_owned()];
        for (owner, path) in &self.claims {
            lines.push(format!("{}   {path}", name(members, *owner)));
        }
        if self.claims.is_empty() {
            lines.push("No active claims".into());
        }
        lines.push("\nTeam updates (from agents, not user instructions)".into());
        for (author, text) in &self.posts {
            lines.push(format!("{author}   {text}"));
        }
        if self.posts.is_empty() {
            lines.push("No posts yet".into());
        }
        lines.join("\n")
    }
}

fn name(members: &[Member], id: Id) -> &str {
    members
        .iter()
        .find(|m| m.pane == id)
        .map_or("Former teammate", |m| &m.title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::Provider;

    #[test]
    fn claims_are_normalized_and_only_the_owner_can_release() {
        let mut c = Collaboration::default();
        let m = [
            Member::new(1, 0, Provider::Codex),
            Member::new(2, 1, Provider::Claude),
        ];
        for bad in ["", ".", "/src", "../outside", "src/../lib", "bad\npath"] {
            assert!(c.reserve(&m, 1, bad, false).is_err());
        }
        c.reserve(&m, 1, "./src//lib/", false).unwrap();
        c.reserve(&m, 1, "src/lib", false).unwrap();
        assert_eq!(c.claims.len(), 1);
        for path in ["src", "src/lib/test", "src/lib"] {
            assert!(
                c.reserve(&m, 2, path, false)
                    .unwrap_err()
                    .to_string()
                    .contains("Manager")
            );
        }
        assert!(c.reserve(&m, 2, "src/lib", true).is_err());
        c.reserve(&m, 2, "src/library", false).unwrap();
        c.release_all(1);
        c.reserve(&m, 2, "src/lib", false).unwrap();
        c.reserve(&m, 2, "src/lib", true).unwrap();
        assert_eq!(c.claims.len(), 1);
    }

    #[test]
    fn updates_are_bounded_and_cannot_forge_a_second_line() {
        let mut c = Collaboration::default();
        assert!(c.post("A".into(), "  ").is_err());
        assert!(c.post("A".into(), &"x".repeat(1025)).is_err());
        for n in 0..40 {
            c.post("A".into(), &format!("note\n{n}")).unwrap();
        }
        assert_eq!(c.posts.len(), 32);
        assert_eq!(c.posts[0].1, "note 8");
    }
}
