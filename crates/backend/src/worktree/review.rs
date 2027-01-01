//! A selection is a set of offsets into an immutable, host-generated diff.
//! The host re-creates the entire diff and validates boundaries before use.
use super::*;
use std::{collections::BTreeSet, ops::Range};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Selection {
    pub patch: String,
    pub excluded: BTreeSet<usize>,
}

#[derive(Debug)]
pub struct FileDiff {
    pub path: String,
    pub header: Range<usize>,
    pub hunks: Vec<Range<usize>>,
    pub atomic: bool,
}
impl FileDiff {
    pub fn keys(&self) -> impl Iterator<Item = usize> + '_ {
        self.atomic
            .then_some(self.header.start)
            .into_iter()
            .chain(self.hunks.iter().filter(|_| !self.atomic).map(|r| r.start))
    }
    pub fn parse(patch: &str) -> Vec<Self> {
        let mut files = Vec::new();
        let mut boundaries = patch
            .match_indices("\ndiff --git ")
            .map(|(i, _)| i + 1)
            .chain(std::iter::once(patch.len()));
        let mut start = 0;
        if patch.is_empty() {
            return files;
        }
        for end in &mut boundaries {
            let section = &patch[start..end];
            let mut hunks = vec![];
            let mut prior = None;
            for (i, _) in section.match_indices("\n@@ ") {
                let at = start + i + 1;
                if let Some(last) = prior {
                    hunks.push(last..at)
                }
                prior = Some(at);
            }
            if let Some(last) = prior {
                hunks.push(last..end)
            }
            let header = start..hunks.first().map_or(end, |r| r.start);
            let head = &patch[header.clone()];
            let path = head
                .lines()
                .find_map(|s| s.strip_prefix("+++ b/"))
                .or_else(|| head.lines().find_map(|s| s.strip_prefix("--- a/")))
                .or_else(|| {
                    head.lines()
                        .next()?
                        .strip_prefix("diff --git a/")?
                        .rsplit_once(" b/")
                        .map(|(_, b)| b)
                })
                .unwrap_or_else(|| head.lines().next().unwrap_or("File"))
                .trim_end_matches('\t')
                .to_owned();
            let atomic = hunks.is_empty()
                || head.lines().any(|s| {
                    s.starts_with("new file ")
                        || s.starts_with("deleted file ")
                        || s.starts_with("old mode ")
                });
            files.push(Self {
                path,
                header,
                hunks,
                atomic,
            });
            start = end;
        }
        files
    }
}

/// Only Git metadata identifies binary changes and gitlinks. A matching
/// phrase inside source code or a filename is ordinary patch content.
pub(super) fn validate_patch(patch: &str) -> Result<()> {
    ensure!(
        !patch.lines().any(|s| {
            s.starts_with("Binary files ")
                || (s.starts_with("index ")
                    || s.starts_with("old mode ")
                    || s.starts_with("new mode ")
                    || s.starts_with("new file mode ")
                    || s.starts_with("deleted file mode "))
                    && s.ends_with(" 160000")
        }),
        "Review binary or submodule changes with Git"
    );
    Ok(())
}

impl Selection {
    pub(super) fn selected(&self, actual: &str) -> Result<String> {
        ensure!(
            self.patch == actual,
            "Worker changed files. Refresh and review again"
        );
        let mut selected = String::new();
        let mut remaining = self.excluded.len();
        for file in FileDiff::parse(actual) {
            let count = file.keys().filter(|k| self.excluded.contains(k)).count();
            remaining -= count;
            if file.keys().count() == count {
                continue;
            }
            selected.push_str(&actual[file.header]);
            for h in file.hunks {
                if !self.excluded.contains(&h.start) {
                    selected.push_str(&actual[h])
                }
            }
        }
        ensure!(remaining == 0, "Invalid review selection");
        ensure!(!selected.is_empty(), "Select a change first");
        validate_patch(&selected)?;
        Ok(selected)
    }
}

/// Test and commit exactly the selected subset relative to the original base.
/// Both indexes and the worker's live files remain available during the job.
impl Checkout {
    fn materialize(&self, selection: &Selection, dir: &Path) -> Result<String> {
        let patch = selection.selected(&self.review(None)?)?;
        let index = dir.join("index");
        let run = |args: &[&str]| {
            let mut c = git(&self.root);
            c.env("GIT_INDEX_FILE", &index).args(args);
            c
        };
        output(&mut run(&["read-tree", &self.base]))?;
        let path = dir.join("review.patch");
        fs::write(&path, patch)?;
        output(run(&["apply", "--cached", "--whitespace=nowarn"]).arg(path))?;
        output(&mut run(&["write-tree"]))
    }

    pub fn test_command(&self) -> Option<&'static str> {
        Self::runner(&self.path)
    }
    fn runner(directory: &Path) -> Option<&'static str> {
        [
            ("Cargo.toml", "cargo test"),
            ("package.json", "npm test"),
            ("go.mod", "go test ./..."),
            ("pytest.ini", "python3 -m pytest"),
            ("pyproject.toml", "python3 -m pytest"),
            ("Makefile", "make test"),
        ]
        .into_iter()
        .find_map(|(file, cmd)| directory.join(file).is_file().then_some(cmd))
    }
    pub fn verify(&self, selection: &Selection, test: &str) -> Result<String> {
        ensure!(
            Some(test) == self.test_command(),
            "Test command changed. Refresh review"
        );
        let tmp = tempfile::tempdir()?;
        self.materialize(selection, tmp.path())?;
        let dir = tmp.path().join("files");
        fs::create_dir(&dir)?;
        output(
            git(&self.root)
                .env("GIT_INDEX_FILE", tmp.path().join("index"))
                .args(["checkout-index", "--all"])
                .arg(format!("--prefix={}/", dir.display())),
        )?;
        ensure!(
            Some(test) == Self::runner(&dir),
            "Include the test manifest in the selected changes"
        );
        let mut words = test.split_whitespace();
        let mut cmd = Command::new(words.next().unwrap());
        cmd.args(words).current_dir(dir).env("CI", "1");
        let out = crate::process::run(cmd, 300, true).context("Test runner failed")?;
        ensure!(
            self.review(None)? == selection.patch,
            "Patch changed while testing. Refresh review"
        );
        if !out.status.success() {
            let log = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            bail!(
                "{} failed · {}",
                test,
                log.lines()
                    .rev()
                    .find(|s| !s.trim().is_empty())
                    .unwrap_or("No output")
                    .chars()
                    .take(300)
                    .collect::<String>()
            );
        }
        Ok(format!("Passed · {test} · selected patch on base"))
    }

    pub fn commit_selection(&self, selection: &Selection, title: &str) -> Result<Commit> {
        ensure!(
            !title.trim().is_empty() && title.len() <= 256 && !title.contains(char::is_control),
            "Enter a single-line commit title (256 bytes max)"
        );
        let tmp = tempfile::tempdir()?;
        let tree = self.materialize(selection, tmp.path())?;
        let id =
            output(git(&self.root).args(["commit-tree", &tree, "-p", &self.base, "-m", title]))?;
        let branch = format!("acid/review-{}", &id[..12]);
        output(git(&self.root).args(["update-ref", &format!("refs/heads/{branch}"), &id, ""]))?;
        Ok(Commit {
            branch,
            id,
            title: title.into(),
        })
    }
    pub fn publish(&self, commit: &Commit) -> Result<String> {
        let reference = format!("refs/heads/{}", commit.branch);
        ensure!(
            output(git(&self.root).args(["rev-parse", "--verify", &reference]))? == commit.id,
            "Review branch moved"
        );
        let mut push = repository_command(&self.root, "git");
        push.args(["push", "origin", &format!("{}:{reference}", commit.id)]);
        let run = |cmd| {
            let out = crate::process::run(cmd, 90, true)?;
            ensure!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            Ok::<_, anyhow::Error>(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        };
        run(push).context("Cannot push the review branch")?;
        let mut gh = repository_command(&self.root, "gh");
        gh.env_remove("GH_REPO")
            .env("GH_PROMPT_DISABLED", "1")
            .args([
                "pr",
                "create",
                "--draft",
                "--head",
                &commit.branch,
                "--title",
                &commit.title,
                "--body",
                "Changes selected in Acid review.",
            ]);
        run(gh).context("Branch pushed, could not create draft PR")
    }
}

#[derive(Clone, Debug)]
pub struct Commit {
    pub branch: String,
    id: String,
    title: String,
}
