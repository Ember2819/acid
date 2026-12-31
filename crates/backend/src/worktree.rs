//! A linked checkout for each worker. The primary index is never the staging
//! area for a review, and finishing a session never deletes somebody's work.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Checkout {
    pub root: PathBuf,
    pub path: PathBuf,
    pub base: String,
    pub branch: String,
}

fn git(root: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_PREFIX",
    ] {
        c.env_remove(key);
    }
    c
}

fn output(cmd: &mut Command) -> Result<String> {
    let out = cmd.output().context("Cannot run Git")?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim_end_matches('\n').into())
}

pub fn state_dir() -> Result<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|h| h.join(".local/state")))
        .map(|dir| dir.join("multi-term"))
        .context("No state directory")
}

pub fn create(project: &Path, n: usize) -> Result<Vec<Checkout>> {
    create_in(project, n, &state_dir()?.join("worktrees"))
}

fn create_in(project: &Path, n: usize, store: &Path) -> Result<Vec<Checkout>> {
    let root = PathBuf::from(
        output(git(project).args(["rev-parse", "--show-toplevel"]))
            .context("Worktrees require a Git repository")?,
    );
    let base = output(git(&root).args(["rev-parse", "--verify", "HEAD"]))
        .context("Commit the project before creating worktrees")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(store)?;
    let dir = tempfile::Builder::new().prefix("team-").tempdir_in(store)?;
    let group = dir.path().file_name().unwrap().to_string_lossy();
    let mut result = vec![];
    for number in 1..=n {
        let branch = format!("multi-term/{group}/worker-{number}");
        let path = dir.path().join(format!("worker-{number}"));
        if let Err(e) = output(
            git(&root)
                .args(["worktree", "add", "-q", "-b", &branch])
                .arg(&path)
                .arg(&base),
        ) {
            let _ = dir.keep();
            discard(&result);
            return Err(e.context("Cannot create the worker checkout"));
        }
        result.push(Checkout {
            root: root.clone(),
            path,
            branch,
            base: base.clone(),
        });
    }
    let _ = dir.keep();
    Ok(result)
}

// Only used for a batch whose agents have never been launched.
pub fn discard(batch: &[Checkout]) {
    for item in batch {
        if output(git(&item.root).args(["worktree", "remove"]).arg(&item.path)).is_ok() {
            let _ = output(git(&item.root).args([
                "update-ref",
                "-d",
                &format!("refs/heads/{}", item.branch),
                &item.base,
            ]));
        }
    }
}

const LIMIT: u64 = 2 * 1024 * 1024;
impl Checkout {
    pub fn directory(&self, project: &Path) -> PathBuf {
        project
            .strip_prefix(&self.root)
            .map(|rel| self.path.join(rel))
            .ok()
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.path.clone())
    }

    /// Compare the actual files with the original commit, so commits, staged
    /// changes and new, non-ignored files are all reviewed together.
    pub fn review(&self, approved: Option<String>) -> Result<String> {
        ensure!(
            self.base.len() >= 40 && self.base.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid base commit"
        );
        for dir in [&self.root, &self.path] {
            ensure!(
                Path::new(&output(git(dir).args(["rev-parse", "--show-toplevel"]))?) == dir,
                "Checkout moved or removed"
            );
        }
        let tmp = tempfile::tempdir()?;
        let index = tmp.path().join("review");
        let run = |args: &[&str]| {
            let mut c = git(&self.path);
            c.env("GIT_INDEX_FILE", &index).args(args);
            c
        };
        // Start from HEAD, including previously committed ignored files.
        output(&mut run(&["read-tree", "HEAD"]))?;
        output(&mut run(&["add", "--all", "--", "."]))?;
        let mut diff = run(&[
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &self.base,
            "--",
        ])
        .stdout(Stdio::piped())
        .spawn()?;
        let mut bytes = vec![];
        diff.stdout
            .take()
            .unwrap()
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        let status = diff.wait()?;
        ensure!(
            bytes.len() as u64 <= LIMIT,
            "Diff exceeds 2 MiB. Review it with Git in the worker checkout"
        );
        ensure!(status.success(), "Git could not read this worktree");
        let patch = String::from_utf8(bytes).context("Review non-UTF-8 changes with Git")?;
        if let Some(old) = approved {
            ensure!(
                old == patch,
                "The worker changed files. Refresh and review again"
            );
            ensure!(!patch.is_empty(), "Nothing to apply");
            ensure!(
                !patch
                    .lines()
                    .any(|s| s.starts_with("Binary files ") || s.contains("Subproject commit ")),
                "Review binary files and submodules with Git"
            );
            for check in [true, false] {
                let mut cmd = git(&self.root);
                cmd.args(["apply", "--whitespace=nowarn"]);
                if check {
                    cmd.arg("--check");
                }
                let mut child = cmd.stdin(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
                let mut input = child.stdin.take().unwrap();
                let data = old.clone();
                let sent = std::thread::spawn(move || input.write_all(data.as_bytes()));
                let out = child.wait_with_output()?;
                let result = sent.join().unwrap();
                if !out.status.success() {
                    bail!(
                        "Cannot apply · {}",
                        String::from_utf8_lossy(&out.stderr)
                            .lines()
                            .next()
                            .unwrap_or("Git conflict")
                    );
                }
                result?;
            }
        }
        Ok(patch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (tempfile::TempDir, Vec<Checkout>) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("original with spaces");
        fs::create_dir(&dir).unwrap();
        output(git(&dir).args(["init", "-q"])).unwrap();
        fs::write(dir.join("tracked"), "original\n").unwrap();
        fs::write(dir.join(".gitignore"), "ignore.me\n").unwrap();
        output(git(&dir).args(["add", "."])).unwrap();
        commit(&dir);
        let trees = create_in(&dir, 2, &tmp.path().join("workers")).unwrap();
        (tmp, trees)
    }
    fn commit(dir: &Path) {
        output(git(dir).args([
            "-c",
            "user.email=test@example.org",
            "-c",
            "user.name=Test",
            "commit",
            "-qm",
            "base",
            "--no-gpg-sign",
        ]))
        .unwrap();
    }

    #[test]
    fn includes_commits_and_new_files_and_leaves_both_indexes_alone() {
        let (_tmp, trees) = fixture();
        let tree = &trees[0];
        let file = tree.path.join("tracked");
        fs::write(&file, "revision\n").unwrap();
        output(git(&tree.path).args(["add", "tracked"])).unwrap();
        commit(&tree.path);
        fs::write(tree.path.join("untracked"), "brand new\n").unwrap();
        fs::write(tree.path.join("ignore.me"), "hidden\n").unwrap();
        fs::write(tree.root.join("mine"), "user changes").unwrap();
        output(git(&tree.root).args(["add", "mine"])).unwrap();
        let diff = tree.review(None).unwrap();
        assert!(
            diff.contains("+revision") && diff.contains("+brand new") && !diff.contains("hidden")
        );
        assert!(trees[1].review(None).unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(tree.root.join("tracked")).unwrap(),
            "original\n"
        );
        tree.review(Some(diff)).unwrap();
        assert_eq!(
            fs::read_to_string(tree.root.join("tracked")).unwrap(),
            "revision\n"
        );
        assert_eq!(
            fs::read_to_string(tree.root.join("untracked")).unwrap(),
            "brand new\n"
        );
        for (dir, expected) in [(&tree.root, "mine"), (&tree.path, "")] {
            assert_eq!(
                output(git(dir).args(["diff", "--cached", "--name-only"])).unwrap(),
                expected
            );
        }
    }
    #[test]
    fn stale_reviews_or_conflicts_never_apply() {
        let (_tmp, trees) = fixture();
        let tree = &trees[0];
        fs::write(tree.path.join("tracked"), "reviewed\n").unwrap();
        let diff = tree.review(None).unwrap();
        fs::write(tree.path.join("added"), "late\n").unwrap();
        assert!(tree.review(Some(diff)).is_err());
        let diff = tree.review(None).unwrap();
        fs::write(tree.root.join("tracked"), "user edit\n").unwrap();
        assert!(tree.review(Some(diff)).is_err());
        assert!(!tree.root.join("added").exists());
        assert_eq!(
            fs::read_to_string(tree.root.join("tracked")).unwrap(),
            "user edit\n"
        );
    }
}
