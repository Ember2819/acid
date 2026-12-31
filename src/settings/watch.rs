//! Re-arm on each edit. Editors replace files by rename, and both dotfiles and
//! the active system palette can be symlinks whose destinations change.
use std::{
    collections::HashSet,
    fs,
    path::{Component, Path, PathBuf},
};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

pub(crate) fn start(
    files: impl IntoIterator<Item = PathBuf>,
    sender: async_channel::Sender<()>,
) -> Option<RecommendedWatcher> {
    let mut paths = HashSet::new();
    for file in files {
        collect(&file, &mut paths);
    }
    let dirs: HashSet<_> = paths
        .iter()
        .filter_map(|p| p.parent().map(Path::to_owned))
        .collect();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && !event.kind.is_access()
            && (event.need_rescan() || event.paths.iter().any(|p| paths.contains(p)))
        {
            let _ = sender.try_send(());
        }
    })
    .ok()?;
    for dir in dirs {
        let _ = watcher.watch(&dir, RecursiveMode::NonRecursive);
    }
    Some(watcher)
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
