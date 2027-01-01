//! A linked checkout for each worker. The primary index is never the staging
//! area for a review, and finishing a session never deletes somebody's work.
mod review;
use anyhow::{Context, Result, bail, ensure};
pub use review::{Commit, FileDiff, Selection};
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
    let mut cmd = repository_command(root, "git");
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.quotePath=false",
    ]);
    cmd
}

// Explicit publication uses normal repository hooks, including pre-push.
fn repository_command(root: &Path, program: &str) -> Command {
    let mut c = Command::new(program);
    c.current_dir(root)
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
        let branch = format!("acid/{group}/worker-{number}");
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

/// Bound both patch bodies and advisory name lists. Always close the pipe
/// before waiting so a child producing more than the limit can exit.
fn read_changes(cmd: &mut Command) -> Result<String> {
    const LIMIT: u64 = 2 * 1024 * 1024;
    let mut child = cmd.stdout(Stdio::piped()).spawn()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(LIMIT + 1)
        .read_to_end(&mut bytes);
    let status = child.wait()?;
    read?;
    ensure!(
        bytes.len() as u64 <= LIMIT,
        "Changes exceed 2 MiB. Review them with Git in the worker checkout"
    );
    ensure!(status.success(), "Git could not read this worktree");
    String::from_utf8(bytes).context("Review non-UTF-8 changes with Git")
}

// Handoffs and interactive review need the same stable patch format.
const PATCH_FLAGS: &[&str] = &[
    "--no-ext-diff",
    "--unified=3",
    "--submodule=short",
    "--no-textconv",
    "--no-color",
    "--no-renames",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

impl Checkout {
    /// Only opt-in disposal of an Acid-created checkout on worker close.
    /// Refuse ignored files as well as local changes and unmerged commits.
    pub(crate) fn cleanup(&self) -> Result<()> {
        let store = state_dir()?.join("worktrees").canonicalize()?;
        self.cleanup_in(&store)
    }
    fn cleanup_in(&self, store: &Path) -> Result<()> {
        let path = self.path.canonicalize()?;
        let rel = path
            .strip_prefix(store)?
            .to_str()
            .context("Invalid worker path")?;
        let (group, worker) = rel.split_once('/').context("Invalid group")?;
        ensure!(
            group.starts_with("team-")
                && worker.starts_with("worker-")
                && !worker.contains('/')
                && self.branch == format!("acid/{rel}")
                && path == self.path,
            "Not an Acid checkout"
        );
        let reference = format!("refs/heads/{}", self.branch);
        let head = output(git(&path).args(["rev-parse", "--verify", "HEAD"]))?;
        ensure!(
            output(git(&path).args(["symbolic-ref", "HEAD"]))? == reference,
            "Worker switched branches"
        );
        ensure!(
            output(git(&path).args([
                "status",
                "--porcelain",
                "--ignored",
                "--untracked-files=all"
            ]))?
            .is_empty(),
            "Worker still has files"
        );
        output(git(&self.root).args(["merge-base", "--is-ancestor", &head, "HEAD"]))?;
        output(git(&self.root).args(["worktree", "remove"]).arg(&path))?;
        output(git(&self.root).args(["update-ref", "-d", &reference, &head]))?;
        Ok(())
    }

    pub fn directory(&self, project: &Path) -> PathBuf {
        project
            .strip_prefix(&self.root)
            .map(|rel| self.path.join(rel))
            .ok()
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.path.clone())
    }

    /// Snapshot the files a worker actually sees, including uncommitted and new files.
    /// The object's name is recorded with the report. Never touch the user's index.
    pub(crate) fn snapshot(&self) -> Result<String> {
        ensure!(
            self.base.len() >= 40 && self.base.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid checkout base"
        );
        ensure!(
            Path::new(&output(
                git(&self.path).args(["rev-parse", "--show-toplevel"])
            )?) == self.path
                && self.path != self.root,
            "Worker checkout moved"
        );
        let tmp = tempfile::tempdir()?;
        let index = tmp.path().join("snapshot");
        let run = |args: &[&str]| output(git(&self.path).env("GIT_INDEX_FILE", &index).args(args));
        run(&["read-tree", "HEAD"])?;
        run(&["add", "--all", "--", "."])?;
        run(&["write-tree"])
    }

    /// Assemble every input in a temporary index before touching any files.
    /// A file changed differently on both sides needs a human decision. Git
    /// applies the combined delta without staging, committing, or using --reject.
    pub(crate) fn receive(&self, inputs: &[(Checkout, String)]) -> Result<bool> {
        let before = self.snapshot()?;
        let mut merged = before.clone();
        let tmp = tempfile::tempdir()?;
        let index = tmp.path().join("merged");
        for (source, expected) in inputs {
            ensure!(
                source.root == self.root && source.base == self.base && source.path != self.path,
                "Incompatible worker checkouts"
            );
            let actual = source.snapshot()?;
            ensure!(
                actual == *expected,
                "An upstream worker's files changed after its report. Start a new plan."
            );
            output(git(&self.path).env("GIT_INDEX_FILE", &index).args([
                "read-tree",
                "-i",
                "-m",
                &self.base,
                &merged,
                &actual,
            ]))?;
            merged = output(
                git(&self.path)
                    .env("GIT_INDEX_FILE", &index)
                    .arg("write-tree"),
            )
            .context("Overlapping worker edits. Resolve the conflicting files before retrying")?;
        }
        if merged == before {
            return Ok(false);
        }
        let patch = read_changes(
            git(&self.path)
                .arg("diff")
                .args(PATCH_FLAGS)
                .args([&before, &merged, "--"]),
        )?;
        ensure!(!patch.is_empty(), "Empty handoff");
        review::validate_patch(&patch)?;
        ensure!(
            before == self.snapshot()?,
            "Worker files changed during handoff"
        );
        // Protect ignored and untracked files too. Rechecking with git apply
        // rejects a new path that appeared since the snapshots were taken.
        apply(&self.path, &patch)?;
        ensure!(
            self.snapshot()? == merged,
            "Check transferred files before retrying"
        );
        Ok(true)
    }

    /// Overlap is an advisory path check. Do not stage or hash every file in
    /// every other worker just to find the names. The selected worker still
    /// gets a complete, independently verified snapshot.
    pub fn changed_paths(&self) -> Result<Vec<String>> {
        ensure!(
            self.base.len() >= 40 && self.base.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid base commit"
        );
        let mut paths = vec![];
        for args in [
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--name-only",
                "-z",
                &self.base,
                "--",
            ][..],
            &["ls-files", "--others", "--exclude-standard", "-z", "--"],
        ] {
            let names = read_changes(git(&self.path).env("GIT_OPTIONAL_LOCKS", "0").args(args))?;
            paths.extend(names.split_terminator('\0').map(String::from));
        }
        Ok(paths)
    }

    /// Compare the actual files with the original commit, so commits, staged
    /// changes and new, non-ignored files are all reviewed together.
    pub fn review(&self, approved: Option<Selection>) -> Result<String> {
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
        let patch = read_changes(
            run(&["diff", "--cached"])
                .args(PATCH_FLAGS)
                .args([&self.base, "--"]),
        )?;
        if let Some(old) = approved {
            apply(&self.root, &old.selected(&patch)?)?;
        }
        Ok(patch)
    }
}

fn apply(dir: &Path, patch: &str) -> Result<()> {
    for check in [true, false] {
        let mut cmd = git(dir);
        cmd.args(["apply", "--whitespace=nowarn"]);
        if check {
            cmd.arg("--check");
        }
        let mut child = cmd.stdin(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let mut input = child.stdin.take().unwrap();
        let data = patch.to_owned();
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
    Ok(())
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
    fn handoffs_include_real_files_and_are_idempotent() {
        let (_tmp, trees) = fixture();
        let (a, b) = (&trees[0], &trees[1]);
        fs::write(a.path.join("tracked"), "new\n").unwrap();
        fs::write(a.path.join("extra"), "new file\n").unwrap();
        fs::write(b.path.join("local"), "keep").unwrap();
        let inputs = [(a.clone(), a.snapshot().unwrap())];
        assert!(b.receive(&inputs).unwrap());
        assert!(!b.receive(&inputs).unwrap());
        assert_eq!(fs::read_to_string(b.path.join("tracked")).unwrap(), "new\n");
        assert_eq!(
            fs::read_to_string(b.path.join("extra")).unwrap(),
            "new file\n"
        );
        assert_eq!(fs::read_to_string(b.path.join("local")).unwrap(), "keep");
        assert_eq!(
            fs::read_to_string(b.root.join("tracked")).unwrap(),
            "original\n"
        );
        assert!(
            output(git(&b.path).args(["diff", "--cached", "--name-only"]))
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn stale_or_conflicting_handoffs_leave_the_target_untouched() {
        let (_tmp, trees) = fixture();
        let (a, b) = (&trees[0], &trees[1]);
        let old = a.snapshot().unwrap();
        fs::write(a.path.join("tracked"), "source").unwrap();
        fs::write(a.path.join("extra"), "source").unwrap();
        assert!(b.receive(&[(a.clone(), old)]).is_err());
        fs::write(b.path.join("tracked"), "local").unwrap();
        assert!(b.receive(&[(a.clone(), a.snapshot().unwrap())]).is_err());
        assert!(!b.path.join("extra").exists());
        assert_eq!(fs::read_to_string(b.path.join("tracked")).unwrap(), "local");
    }
    #[test]
    fn includes_commits_and_new_files_and_leaves_both_indexes_alone() {
        let (_tmp, trees) = fixture();
        let tree = &trees[0];
        let file = tree.path.join("tracked");
        fs::write(&file, "revision\n").unwrap();
        output(git(&tree.path).args(["add", "tracked"])).unwrap();
        commit(&tree.path);
        fs::write(
            tree.path.join("untracked"),
            "brand new\nSubproject commit in plain text\n",
        )
        .unwrap();
        fs::write(tree.path.join("café file"), "two\n").unwrap();
        fs::write(tree.path.join("ignored.bin"), [0, 5, 7]).unwrap();
        fs::write(tree.path.join("ignore.me"), "hidden\n").unwrap();
        fs::write(tree.root.join("mine"), "user changes").unwrap();
        output(git(&tree.root).args(["add", "mine"])).unwrap();
        let mut names = tree.changed_paths().unwrap();
        names.sort();
        assert_eq!(names, ["café file", "ignored.bin", "tracked", "untracked"]);
        let diff = tree.review(None).unwrap();
        let files = FileDiff::parse(&diff);
        assert_eq!(
            files.iter().map(|f| &f.path).collect::<Vec<_>>(),
            names.iter().collect::<Vec<_>>()
        );
        let mut selection = Selection {
            patch: diff.clone(),
            excluded: Default::default(),
        };
        assert!(selection.selected(&diff).is_err());
        selection.excluded.insert(files[1].header.start);
        assert!(
            diff.contains("+revision") && diff.contains("+brand new") && !diff.contains("hidden")
        );
        assert!(trees[1].review(None).unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(tree.root.join("tracked")).unwrap(),
            "original\n"
        );
        tree.review(Some(selection)).unwrap();
        assert!(!tree.root.join("ignored.bin").exists());
        assert_eq!(
            fs::read_to_string(tree.root.join("tracked")).unwrap(),
            "revision\n"
        );
        assert_eq!(
            fs::read_to_string(tree.root.join("untracked")).unwrap(),
            "brand new\nSubproject commit in plain text\n"
        );
        for (dir, expected) in [(&tree.root, "mine"), (&tree.path, "")] {
            assert_eq!(
                output(git(dir).args(["diff", "--cached", "--name-only"])).unwrap(),
                expected
            );
        }
    }
    #[test]
    fn review_selects_complete_hunks_and_verifies_the_same_tree() {
        let (_tmp, trees) = fixture();
        let tree = &trees[0];
        let original = (0..20).map(|i| format!("line {i}\n")).collect::<String>();
        fs::write(tree.root.join("many"), &original).unwrap();
        fs::write(
            tree.root.join("Makefile"),
            "test:\n\tgrep '^updated$$' many && grep '^line 19$$' many\n",
        )
        .unwrap();
        output(git(&tree.root).args(["add", "."])).unwrap();
        commit(&tree.root);
        let fresh = create_in(&tree.root, 1, &tree.root.parent().unwrap().join("checks")).unwrap();
        let t = &fresh[0];
        fs::write(
            t.path.join("many"),
            original
                .replace("line 0\n", "updated\n")
                .replace("line 19", "also updated"),
        )
        .unwrap();
        fs::write(t.path.join("other"), "no").unwrap();
        let patch = t.review(None).unwrap();
        let files = FileDiff::parse(&patch);
        assert_eq!(files.len(), 2);
        let selection = Selection {
            patch,
            excluded: [files[0].hunks[1].start, files[1].header.start].into(),
        };
        t.verify(&selection, "make test").unwrap();
        output(git(&t.root).args(["config", "user.name", "Review"])).unwrap();
        output(git(&t.root).args(["config", "user.email", "review@example.org"])).unwrap();
        let commit = t.commit_selection(&selection, "selected").unwrap();
        let expected = original.replace("line 0\n", "updated\n");
        assert_eq!(
            output(git(&t.root).args(["show", &format!("{}:many", commit.branch)])).unwrap(),
            expected.trim_end()
        );
        assert_eq!(fs::read_to_string(t.root.join("many")).unwrap(), original);
        t.review(Some(selection)).unwrap();
        assert_eq!(fs::read_to_string(t.root.join("many")).unwrap(), expected);
        assert!(!t.root.join("other").exists());
    }

    #[test]
    fn cleanup_retains_unmerged_commits_and_ignored_files() {
        let (tmp, trees) = fixture();
        let store = tmp.path().join("workers").canonicalize().unwrap();
        let tree = &trees[0];
        fs::write(tree.path.join("ignore.me"), "keep").unwrap();
        assert!(tree.cleanup_in(&store).is_err());
        fs::write(tree.path.join("tracked"), "changed").unwrap();
        fs::remove_file(tree.path.join("ignore.me")).unwrap();
        assert!(tree.cleanup_in(&store).is_err());
        output(git(&tree.path).args(["add", "tracked"])).unwrap();
        commit(&tree.path);
        assert!(tree.cleanup_in(&store).is_err());
        assert!(tree.path.is_dir());
        trees[1].cleanup_in(&store).unwrap();
        assert!(!trees[1].path.exists());
    }
    #[test]
    fn stale_reviews_or_conflicts_never_apply() {
        let (_tmp, trees) = fixture();
        let tree = &trees[0];
        fs::write(tree.path.join("tracked"), "reviewed\n").unwrap();
        let diff = tree.review(None).unwrap();
        fs::write(tree.path.join("added"), "late\n").unwrap();
        assert!(
            tree.review(Some(Selection {
                patch: diff,
                excluded: Default::default()
            }))
            .is_err()
        );
        let diff = tree.review(None).unwrap();
        fs::write(tree.root.join("tracked"), "user edit\n").unwrap();
        assert!(
            tree.review(Some(Selection {
                patch: diff,
                excluded: Default::default()
            }))
            .is_err()
        );
        assert!(!tree.root.join("added").exists());
        assert_eq!(
            fs::read_to_string(tree.root.join("tracked")).unwrap(),
            "user edit\n"
        );
    }
}
