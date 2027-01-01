//! Observe the small settings set by identity and modification time. Rechecking
//! paths picks up atomic replaces, symlink changes and newly created files.
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

type Stamp = Option<(u64, u64, SystemTime)>;

fn stamp(path: &Path) -> Stamp {
    let file = fs::metadata(path).ok()?;
    Some((file.dev(), file.ino(), file.modified().ok()?))
}

#[derive(Default)]
pub struct Watcher(Vec<(PathBuf, Stamp)>);

impl Watcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, path: &Path) {
        self.0.push((path.to_owned(), stamp(path)));
    }

    pub async fn changed(&self) {
        loop {
            smol::Timer::after(Duration::from_secs(1)).await;
            let watched = self.0.clone();
            if smol::unblock(move || watched.iter().any(|(path, old)| stamp(path) != *old)).await {
                return;
            }
        }
    }
}
