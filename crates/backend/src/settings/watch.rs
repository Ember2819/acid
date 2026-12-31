//! Editors replace files by rename, and both dotfiles and the active system
//! palette can be symlinks. Arm each path before reading, including its parent.
//! One nonblocking inotify descriptor per workspace uses the existing reactor.

use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs, io,
    mem::MaybeUninit,
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use smol::Async;

pub struct Watcher {
    fd: Option<Async<OwnedFd>>,
    names: HashMap<i32, HashSet<OsString>>,
    incomplete: bool,
}

impl Default for Watcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Watcher {
    pub fn new() -> Self {
        let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
            .ok()
            .and_then(|fd| Async::new(fd).ok());
        Self {
            fd,
            names: HashMap::new(),
            incomplete: false,
        }
    }

    /// Only called on a worker. Resolution can cross a slow mount.
    pub fn add(&mut self, file: &Path) {
        let Some(fd) = &self.fd else { return };
        let mut paths = HashSet::new();
        collect(file, &mut paths);
        let mask = WatchFlags::ATTRIB
            | WatchFlags::MODIFY
            | WatchFlags::CLOSE_WRITE
            | WatchFlags::CREATE
            | WatchFlags::DELETE
            | WatchFlags::DELETE_SELF
            | WatchFlags::MOVE
            | WatchFlags::MOVE_SELF
            | WatchFlags::ONLYDIR;
        for path in &paths {
            let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                continue;
            };
            match inotify::add_watch(fd.get_ref(), dir, mask) {
                Ok(wd) => {
                    self.names.entry(wd).or_default().insert(name.into());
                }
                Err(_) => self.incomplete = true,
            }
        }
        // A link can switch destinations (or a missing directory can
        // appear) between walking the path and arming its parents.
        let mut armed = HashSet::new();
        collect(file, &mut armed);
        self.incomplete |= paths != armed;
    }

    fn read_batch(&self, fd: &OwnedFd, buffer: &mut [MaybeUninit<u8>]) -> io::Result<bool> {
        let mut reader = inotify::Reader::new(fd, buffer);
        loop {
            let event = reader.next()?;
            // Nameless events include lost watches and queue overflow.
            let Some(name) = event.file_name() else {
                return Ok(true);
            };
            if self
                .names
                .get(&event.wd())
                .is_some_and(|names| names.contains(OsStr::from_bytes(name.to_bytes())))
            {
                return Ok(true);
            }
            if reader.is_buffer_empty() {
                return Ok(false);
            }
        }
    }

    pub async fn changed(&self) {
        // Keep any working watches and retry the others. A single failed open
        // or watch must not disable live reload until the session exits.
        let retry = async {
            smol::Timer::after(Duration::from_secs(5)).await;
        };
        let Some(fd) = &self.fd else {
            return retry.await;
        };
        let next = async {
            let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
            loop {
                match fd.read_with(|fd| self.read_batch(fd, &mut buf)).await {
                    Ok(true) | Err(_) => return,
                    Ok(false) => smol::future::yield_now().await,
                }
            }
        };
        if self.incomplete || self.names.is_empty() {
            smol::future::or(next, retry).await;
        } else {
            next.await;
        }
    }
}

/// Observe each link itself, the resolved file and its containing directory.
/// For a missing path, watch for creation of the first missing component.
/// Canonicalizing only the final file would miss broken links and new installs.
fn collect(file: &Path, paths: &mut HashSet<PathBuf>) {
    let Ok(mut path) = std::path::absolute(file) else {
        return;
    };
    for _ in 0..=40 {
        let mut current = PathBuf::new();
        let mut parts = path.components();
        let mut redirect = None;
        while let Some(part) = parts.next() {
            match part {
                Component::ParentDir => {
                    current.pop();
                    continue;
                }
                Component::RootDir | Component::Prefix(_) | Component::CurDir => {
                    current.push(part);
                    continue;
                }
                Component::Normal(_) => current.push(part),
            }
            let Ok(meta) = fs::symlink_metadata(&current) else {
                break;
            };
            if meta.is_symlink() {
                paths.insert(current.clone());
                if let Ok(target) = fs::read_link(&current) {
                    current.pop();
                    redirect = Some(current.join(target).join(parts.as_path()));
                }
                break;
            }
        }
        if let Some(next) = redirect {
            path = next;
            continue;
        }
        paths.insert(current.clone());
        if let Some(dir) = current.parent() {
            paths.insert(dir.to_owned());
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn atomic_replacements_and_new_targets_wake_the_watcher() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("palette.toml");
        let target = dir.path().join("active");
        symlink(&target, &file).unwrap();
        let mut watcher = Watcher::new();
        watcher.add(&file);
        let woke = |watcher: &Watcher| {
            smol::block_on(smol::future::or(
                async {
                    watcher.changed().await;
                    true
                },
                async {
                    smol::Timer::after(Duration::from_secs(1)).await;
                    false
                },
            ))
        };
        fs::write(&target, "one").unwrap();
        assert!(woke(&watcher));

        let mut watcher = Watcher::new();
        watcher.add(&file);
        let draft = dir.path().join("draft");
        fs::write(&draft, "two").unwrap();
        // An unrelated file in a watched directory is ignored.
        let fd = watcher.fd.as_ref().unwrap().get_ref();
        assert!(
            !watcher
                .read_batch(fd, &mut [MaybeUninit::uninit(); 4096])
                .unwrap()
        );
        fs::rename(draft, target).unwrap();
        assert!(woke(&watcher));
    }

    #[test]
    fn follows_directories_leaf_links_and_missing_targets() {
        let root = std::env::temp_dir().join(format!("mt-watch-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        fs::create_dir(root.join("config")).unwrap();
        symlink("config", root.join("current")).unwrap();
        symlink("../repo/multi/config.toml", root.join("config/keys.toml")).unwrap();
        let file = root.join("current/keys.toml");
        let mut paths = HashSet::new();
        collect(&file, &mut paths);
        for item in ["current", "config/keys.toml", "repo"] {
            assert!(paths.contains(&root.join(item)), "{item} in {paths:?}");
        }
        fs::create_dir_all(root.join("repo/multi")).unwrap();
        fs::write(root.join("repo/multi/config.toml"), "").unwrap();
        paths.clear();
        collect(&file, &mut paths);
        assert!(paths.contains(&root.join("repo/multi/config.toml")));
        assert!(paths.contains(&root.join("repo/multi")));
        symlink("loop", root.join("loop")).unwrap();
        collect(&root.join("loop/test.toml"), &mut paths);
        assert!(paths.contains(&root.join("loop")));
        fs::remove_dir_all(root).unwrap();
    }
}
