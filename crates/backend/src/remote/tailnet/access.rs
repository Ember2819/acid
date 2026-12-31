//! Incoming grants and outgoing server pins are separate. Approving one
//! direction never grants access in the other.
use super::nodes::{Node, valid};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) fn dir() -> Result<PathBuf> {
    let path = crate::worktree::state_dir()?.join("tailnet");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)?;
    let meta = path.symlink_metadata()?;
    // SAFETY: geteuid has no preconditions.
    ensure!(
        meta.is_dir() && meta.mode() & 0o077 == 0 && meta.uid() == unsafe { libc::geteuid() },
        "Tailnet state must be private to your account"
    );
    Ok(path)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub key: String,
}
impl Device {
    pub(super) fn new(peer: &Node, key: &str) -> Self {
        Self {
            id: peer.id.clone(),
            name: peer.name.clone(),
            key: key.into(),
        }
    }
    pub fn code(&self) -> &str {
        &self.key[..12]
    }
    pub fn host(&self) -> String {
        format!("ts:{}", self.id)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum List {
    Pending,
    Allowed,
    Servers,
}
impl List {
    fn prefix(self) -> &'static str {
        match self {
            Self::Pending => "request-",
            Self::Allowed => "allow-",
            Self::Servers => "server-",
        }
    }
    fn path(self, dir: &Path, id: &str) -> Result<PathBuf> {
        ensure!(valid(id), "Invalid device ID");
        Ok(dir.join(format!("{}{id}", self.prefix())))
    }
    pub fn get(self, dir: &Path, id: &str) -> Option<Device> {
        let path = self.path(dir, id).ok()?;
        if self == Self::Pending
            && path.metadata().ok()?.modified().ok()?.elapsed().ok()? > Duration::from_secs(600)
        {
            return None;
        }
        let d: Device = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        (d.id == id
            && valid(&d.name)
            && d.key.len() == 64
            && d.key.bytes().all(|c| c.is_ascii_hexdigit()))
        .then_some(d)
    }
    pub fn all(self, dir: &Path) -> Vec<Device> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|file| {
                self.get(dir, file.file_name().to_str()?.strip_prefix(self.prefix())?)
            })
            .collect()
    }
    pub fn matches(self, dir: &Path, device: &Device) -> bool {
        self.get(dir, &device.id)
            .is_some_and(|known| known.key == device.key)
    }
    pub fn add(self, dir: &Path, device: &Device) -> Result<()> {
        let target = self.path(dir, &device.id)?;
        if self == Self::Pending && target.exists() && self.get(dir, &device.id).is_none() {
            fs::remove_file(&target)?;
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&serde_json::to_vec(device)?)?;
        if let Err(e) = tmp.persist_noclobber(target)
            && !self.matches(dir, device)
        {
            return Err(e.error)
                .context("Device key changed. Forget or revoke the previous pairing first");
        }
        Ok(())
    }
    pub fn remove(self, dir: &Path, id: &str) -> Result<()> {
        let file = self.path(dir, id)?;
        if file.try_exists()? {
            fs::remove_file(file)?
        }
        Ok(())
    }
}

pub(super) fn approve(dir: &Path, id: &str, code: &str) -> Result<()> {
    let d = List::Pending
        .get(dir, id)
        .context("Pairing request expired")?;
    ensure!(
        d.code() == code,
        "Check the pairing code on the requesting machine"
    );
    List::Allowed.add(dir, &d)?;
    List::Pending.remove(dir, id)
}

pub fn allow(host: &str, code: &str) -> Result<()> {
    approve(&dir()?, host.strip_prefix("ts:").unwrap_or(host), code)
}
pub fn revoke(host: &str) -> Result<()> {
    let dir = dir()?;
    let id = host.strip_prefix("ts:").unwrap_or(host);
    List::Pending.remove(&dir, id)?;
    List::Allowed.remove(&dir, id)
}
pub fn forget(host: &str) -> Result<()> {
    List::Servers.remove(
        &dir()?,
        host.strip_prefix("ts:").context("Expected ts:DEVICE")?,
    )
}
pub fn label(host: &str) -> Option<String> {
    List::Servers
        .get(&dir().ok()?, host.strip_prefix("ts:")?)
        .map(|d| d.name)
}
