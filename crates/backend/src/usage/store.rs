//! What has been counted, kept between runs. Reading every log takes seconds,
//! while asking what was added since takes none. It also outlives the logs,
//! some of which their CLI deletes after a month.
use super::{Report, Row, Sum, limits, read};
use crate::agents::Provider;
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    env, fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    thread,
};

/// Another number makes this version read everything again.
const VERSION: u32 = 1;
/// Leaves room for the agents that are at work.
const THREADS: usize = 4;

/// How many bytes there are to read, and how many have been.
#[derive(Default)]
pub struct Progress {
    pub total: AtomicU64,
    pub done: AtomicU64,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Log {
    size: u64,
    changed: i64,
    end: u64,
    /// Both as of that place.
    project: u32,
    model: u32,
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    logs: HashMap<PathBuf, Log>,
    /// Every response that counts already.
    known: HashSet<u64>,
    models: Vec<String>,
    projects: Vec<String>,
    sums: HashMap<(u32, Provider, u32, u32), Sum>,
    /// The last change of the database of OpenCode.
    opencode: i64,
    codex: Option<read::Limits>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

/// Reads what is new. This takes a while the first time, so never call it
/// where something waits for a frame.
pub fn scan(progress: &Progress) -> Result<Report> {
    let mut store = STORE.lock().unwrap_or_else(|broken| broken.into_inner());
    let path = path();
    let store = store.get_or_insert_with(|| path.as_deref().map(Store::load).unwrap_or_default());
    if store.update(&read::folders(), &read::opencode(), progress)
        && let Some(path) = &path
    {
        store.save(path)?;
    }
    Ok(store.report())
}

fn path() -> Option<PathBuf> {
    let state = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(env::home_dir()?.join(".local/state")))?;
    Some(state.join("multi-term/usage"))
}

fn place(list: &mut Vec<String>, name: String) -> u32 {
    let at = list.iter().position(|known| *known == name);
    at.unwrap_or_else(|| {
        list.push(name);
        list.len() - 1
    }) as u32
}

impl Store {
    fn load(path: &Path) -> Self {
        // Everything can be counted again, so a damaged file is no loss.
        fs::read(path)
            .ok()
            .and_then(|bytes| {
                let (version, rest) = postcard::take_from_bytes::<u32>(&bytes).ok()?;
                (version == VERSION).then_some(())?;
                postcard::from_bytes(rest).ok()
            })
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) -> Result<()> {
        let folder = path.parent().context("No folder for the token counts")?;
        fs::create_dir_all(folder)?;
        // Another window may read it at the same time.
        let file = tempfile::NamedTempFile::new_in(folder)?;
        fs::write(file.path(), postcard::to_stdvec(&(VERSION, self))?)?;
        file.persist(path)?;
        Ok(())
    }

    /// Returns whether anything is new.
    fn update(
        &mut self,
        folders: &[(Provider, PathBuf)],
        opencode: &Path,
        progress: &Progress,
    ) -> bool {
        let mut jobs = vec![];
        for (agent, folder) in folders {
            let mut found = vec![];
            read::logs(folder, &mut found);
            for path in found {
                let Ok(info) = path.metadata() else {
                    continue;
                };
                let changed = info.mtime() * 1_000_000_000 + info.mtime_nsec();
                let mut log = self.logs.get(&path).cloned().unwrap_or_default();
                // A quiet Claude log may still have a response that was too
                // recent to count last time. Revisit only its unread tail.
                let deferred = *agent == Provider::Claude && log.end < log.size;
                if !deferred && (log.size, log.changed) == (info.len(), changed) {
                    continue;
                }
                if info.len() < log.end {
                    // Rewritten. What it still has is known by its ID.
                    log = Log::default();
                }
                (log.size, log.changed) = (info.len(), changed);
                jobs.push((*agent, path, log));
            }
        }
        // Large ones first, so that all threads end at about the same time.
        jobs.sort_by_key(|(_, _, log)| std::cmp::Reverse(log.size - log.end.min(log.size)));
        let bytes = jobs
            .iter()
            .map(|(_, _, log)| log.size.saturating_sub(log.end));
        progress.done.store(0, Ordering::Relaxed);
        progress.total.store(bytes.sum(), Ordering::Relaxed);
        let results = self.read_all(&jobs, progress);
        let mut news = false;
        for (job, found) in results {
            let (agent, path, mut log) = jobs[job].clone();
            log.end = found.end;
            log.project = place(&mut self.projects, found.project);
            log.model = place(&mut self.models, found.model);
            news |= self.logs.get(&path) != Some(&log);
            self.logs.insert(path, log);
            self.add(agent, found.records);
            if let Some(limits) = found.limits
                && self
                    .codex
                    .as_ref()
                    .is_none_or(|known| known.time <= limits.time)
            {
                self.codex = Some(limits);
            }
        }
        // It may be locked, or from a version with other tables.
        if opencode.exists()
            && let Ok((records, last)) = read::database(opencode, self.opencode)
        {
            news |= last != self.opencode;
            self.opencode = last;
            self.add(Provider::OpenCode, records);
        }
        news
    }

    fn read_all(
        &self,
        jobs: &[(Provider, PathBuf, Log)],
        progress: &Progress,
    ) -> Vec<(usize, read::Found)> {
        let next = AtomicUsize::new(0);
        let work = || {
            let mut results = vec![];
            loop {
                let job = next.fetch_add(1, Ordering::Relaxed);
                let Some((agent, path, log)) = jobs.get(job) else {
                    return results;
                };
                let last = |list: &[String], at: u32| {
                    let text = list.get(at as usize).filter(|_| log.end > 0);
                    text.cloned().unwrap_or_default()
                };
                let state = (
                    last(&self.projects, log.project),
                    last(&self.models, log.model),
                );
                let count = |bytes| {
                    progress.done.fetch_add(bytes, Ordering::Relaxed);
                };
                // One that cannot be read now may be readable later.
                if let Ok(found) = read::log(*agent, path, log.end, state, count) {
                    results.push((job, found));
                }
            }
        };
        let cores = thread::available_parallelism().map_or(1, usize::from);
        let threads = THREADS.min(cores.div_ceil(2)).min(jobs.len());
        thread::scope(|scope| {
            let others: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
            let mut results = work();
            for other in others {
                results.extend(other.join().unwrap_or_default());
            }
            results
        })
    }

    fn add(&mut self, agent: Provider, records: Vec<read::Record>) {
        for record in records {
            if !self.known.insert(record.id) {
                continue;
            }
            let hour = (record.time / 3600).clamp(0, i64::from(u32::MAX)) as u32;
            let model = place(&mut self.models, record.model);
            let project = place(&mut self.projects, record.project);
            let sum = self.sums.entry((hour, agent, model, project));
            *sum.or_default() += record.sum;
        }
    }

    fn report(&self) -> Report {
        let home = std::env::home_dir().unwrap_or_default();
        let mut projects = vec![];
        let folders = self.projects.iter();
        let folders: Vec<u32> = folders
            .map(|folder| place(&mut projects, repository(folder, &home)))
            .collect();
        let mut sums: HashMap<_, Sum> = HashMap::new();
        for (&(hour, agent, model, folder), &sum) in &self.sums {
            let project = folders.get(folder as usize).copied().unwrap_or(folder);
            *sums.entry((hour, agent, model, project)).or_default() += sum;
        }
        let rows = sums.into_iter();
        let rows = rows.map(|((hour, agent, model, project), sum)| Row {
            hour,
            agent,
            model,
            project,
            sum,
        });
        // The same count always gives the same report.
        let mut rows: Vec<_> = rows.collect();
        rows.sort_unstable_by_key(|row| (row.hour, row.agent as u32, row.model, row.project));
        let mut limits = limits::claude();
        limits.extend(self.codex.iter().flat_map(limits::codex));
        Report {
            models: self.models.clone(),
            projects,
            rows,
            limits,
        }
    }
}

/// Agents often work in a subdirectory or in a worktree of their own. All of
/// that is one project.
fn repository(folder: &str, home: &Path) -> String {
    let inside = Path::new(folder).ancestors();
    for dir in inside.take_while(|dir| *dir != home && dir.parent().is_some()) {
        let git = dir.join(".git");
        if git.is_dir() {
            return dir.to_string_lossy().into_owned();
        }
        if let Ok(link) = fs::read_to_string(&git) {
            let main = link.trim().strip_prefix("gitdir: ");
            let main = main.and_then(|path| path.split_once("/.git/worktrees/"));
            return main.map_or_else(|| dir.to_string_lossy().into_owned(), |(at, _)| at.into());
        }
    }
    folder.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::Group;
    use std::io::Write;

    fn line(id: u32, output: u32) -> String {
        format!(
            r#"{{"timestamp":"2026-01-02T03:04:05Z","cwd":"/src","requestId":"r","message":{{"id":"{id}","model":"opus","usage":{{"input_tokens":1,"output_tokens":{output}}}}}}}"#
        ) + "\n"
    }

    #[test]
    fn everything_in_a_repository_is_one_project() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        for dir in [
            ".git",
            "app/.git/worktrees/fix",
            "app/src",
            "fix/src",
            "notes",
        ] {
            fs::create_dir_all(home.join(dir)).unwrap();
        }
        let app = home.join("app");
        let link = format!("gitdir: {}/.git/worktrees/fix\n", app.display());
        fs::write(home.join("fix/.git"), link).unwrap();
        let root = |path: &str| repository(&home.join(path).to_string_lossy(), home);
        // One that was deleted since counts too.
        for inside in ["app", "app/src", "app/gone/deep", "fix", "fix/src"] {
            assert_eq!(root(inside), app.to_string_lossy(), "{inside}");
        }
        // A repository of someone's settings is not a project for everything.
        assert_eq!(root("notes"), home.join("notes").to_string_lossy());
        assert_eq!(repository("", home), "");
    }

    #[test]
    fn a_quiet_claude_log_finishes_counting_without_another_turn() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("quiet.jsonl");
        let first = line(1, 10);
        fs::write(&file, first.clone() + &line(2, 20)).unwrap();
        let folders = [(Provider::Claude, dir.path().to_owned())];
        let progress = Progress::default();
        let db = dir.path().join("none.db");
        // Simulate the cache just before the last response becomes old enough.
        let info = file.metadata().unwrap();
        let mut store = Store::default();
        store.logs.insert(
            file,
            Log {
                size: info.len(),
                changed: info.mtime() * 1_000_000_000 + info.mtime_nsec(),
                end: first.len() as u64,
                ..Log::default()
            },
        );
        assert!(store.update(&folders, &db, &progress));
        assert_eq!(store.report().rows[0].sum.output, 20);
        assert!(!store.update(&folders, &db, &progress));
    }

    #[test]
    fn only_news_are_read_and_nothing_counts_twice() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("projects");
        let nested = logs.join("a/subagents");
        fs::create_dir_all(&nested).unwrap();
        let first = logs.join("a/one.jsonl");
        fs::write(&first, line(1, 10) + &line(2, 20)).unwrap();
        let folders = [(Provider::Claude, logs.clone())];
        let none = dir.path().join("none.db");
        let saved = dir.path().join("state/usage");
        let progress = Progress::default();
        let mut store = Store::load(&saved);
        let total = |store: &Store| -> u64 {
            let sums = store.report().rows.into_iter().map(|row| row.sum.output);
            sums.sum()
        };
        assert!(store.update(&folders, &none, &progress));
        assert_eq!(total(&store), 30);
        assert!(!store.update(&folders, &none, &progress));

        store.save(&saved).unwrap();
        let mut store = Store::load(&saved);
        assert!(!store.update(&folders, &none, &progress));
        // A fork has the same history and goes on from there.
        fs::write(nested.join("fork.jsonl"), line(1, 10) + &line(3, 5)).unwrap();
        let mut file = fs::OpenOptions::new().append(true).open(&first).unwrap();
        file.write_all(line(4, 7).as_bytes()).unwrap();
        assert!(store.update(&folders, &none, &progress));
        let fork = line(1, 10).len() + line(3, 5).len();
        let bytes = (fork + line(4, 7).len()) as u64;
        assert_eq!(progress.done.load(Ordering::Relaxed), bytes);
        assert_eq!(progress.total.load(Ordering::Relaxed), bytes);
        assert_eq!(total(&store), 42);

        // A log that became shorter or disappeared takes nothing with it.
        fs::write(&first, line(5, 1)).unwrap();
        assert!(store.update(&folders, &none, &progress));
        fs::remove_file(&first).unwrap();
        store.update(&folders, &none, &progress);
        assert_eq!(total(&store), 43);
        let report = store.report();
        assert_eq!(report.shares(0, Group::Model)[0].name, "opus");
        assert_eq!(report.rows[0].sum.responses, 5);
        assert!(report.projects.contains(&"/src".to_owned()));

        fs::write(&saved, "not a count").unwrap();
        assert_eq!(Store::load(&saved).known.len(), 0);
    }
}
