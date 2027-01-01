//! Replace a complete file in the same directory and leave dotfile symlinks intact.
//! Separate Acid processes can save to the same configuration.
use std::{
    fs::{self, File, TryLockError},
    io::{ErrorKind, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use tempfile::{Builder, NamedTempFile};

use super::read;

/// Reapply a field-level edit if another writer got there first. Do the slow
/// sync before taking the directory lock. Check the source again under the
/// lock, so cooperating sessions can't commit two edits to the same version.
/// Other editors are free to ignore advisory locks.
pub fn atomic_update(path: &Path, edit: impl Fn(&str) -> Result<String>) -> Result<()> {
    for _ in 0..4 {
        let target = resolve(path)?;
        let source = read(&target)?;
        let data = edit(&source)?;
        ensure!(
            data.len() <= super::MAX_DOCUMENT,
            "The edited file exceeds 1 MiB"
        );
        if data == source {
            return Ok(());
        }

        let staged = stage(&target, &data, Access::Preserve)?;
        let lock = File::open(parent(&target)?)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        if resolve(path)? != target || read(&target)? != source {
            continue;
        }
        staged.persist(&target)?;
        return Ok(());
    }
    bail!("Could not save · {} keeps changing", path.display())
}

/// Identifies the file the user saw when we asked for confirmation. Check
/// both replacement by rename and in-place edits without reading the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Revision {
    device: u64,
    inode: u64,
    size: u64,
    changed: (i64, i64),
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WriteOutcome {
    Saved,
    Confirm(Revision),
}

pub(crate) fn revision(path: &Path) -> Result<Option<Revision>> {
    match fs::metadata(path) {
        Ok(info) => {
            ensure!(info.is_file(), "Cannot replace {}", path.display());
            Ok(Some(Revision {
                device: info.dev(),
                inode: info.ino(),
                size: info.len(),
                changed: (info.ctime(), info.ctime_nsec()),
            }))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Layouts are complete snapshots. A fresh save never overwrites another
/// session's work, even when both sessions pick the same name at once.
pub fn atomic_write(path: &Path, data: &str, confirmed: Option<Revision>) -> Result<WriteOutcome> {
    let target = resolve(path)?;
    if let Some(current) = revision(&target)?
        && Some(current) != confirmed
    {
        return Ok(WriteOutcome::Confirm(current));
    }
    let staged = stage(&target, data, Access::Private)?;
    let lock = File::open(parent(&target)?)?;
    lock.try_lock()
        .context("Another save is in progress. Try again.")?;
    ensure!(resolve(path)? == target, "Destination changed during save");
    match revision(&target)? {
        Some(current) if Some(current) != confirmed => return Ok(WriteOutcome::Confirm(current)),
        Some(_) => staged.persist(&target)?,
        None => staged.persist_noclobber(&target)?,
    };
    Ok(WriteOutcome::Saved)
}

fn parent(path: &Path) -> Result<&Path> {
    path.parent().context("Missing configuration directory")
}

fn resolve(path: &Path) -> Result<PathBuf> {
    let directory = parent(path)?;
    fs::create_dir_all(directory)?;
    match fs::symlink_metadata(path) {
        // Don't overwrite a dangling link.
        Ok(_) => Ok(fs::canonicalize(path)?),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let name = path.file_name().context("Missing file name")?;
            Ok(fs::canonicalize(directory)?.join(name))
        }
        Err(error) => Err(error.into()),
    }
}

enum Access {
    Preserve,
    Private,
}

fn stage(target: &Path, data: &str, access: Access) -> Result<NamedTempFile> {
    let name = target
        .file_name()
        .context("Missing file name")?
        .to_string_lossy();
    let mut staged = Builder::new()
        .prefix(&format!(".{name}."))
        .suffix(".tmp")
        .tempfile_in(parent(target)?)?;
    staged.write_all(data.as_bytes())?;
    match fs::metadata(target) {
        Ok(old) => {
            ensure!(old.is_file(), "Cannot replace {}", target.display());
            if matches!(access, Access::Preserve) {
                staged
                    .as_file()
                    .set_permissions(fs::Permissions::from_mode(
                        old.permissions().mode() & 0o777,
                    ))?;
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    staged.as_file().sync_all()?;
    Ok(staged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, os::unix::fs::symlink};

    #[test]
    fn replacement_confirms_the_version_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work.toml");
        let attempt = |revision| atomic_write(&path, "ours", revision).unwrap();
        assert_eq!(attempt(None), WriteOutcome::Saved);
        let WriteOutcome::Confirm(first) = attempt(None) else {
            panic!("overwritten")
        };
        fs::write(&path, "new on disk").unwrap();
        let WriteOutcome::Confirm(second) = attempt(Some(first)) else {
            panic!("edited")
        };
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new on disk");
        let other = dir.path().join("other");
        fs::write(&other, "replacement").unwrap();
        fs::rename(&other, &path).unwrap();
        let WriteOutcome::Confirm(third) = attempt(Some(second)) else {
            panic!("replaced")
        };
        assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
        assert_eq!(attempt(Some(third)), WriteOutcome::Saved);
        assert_eq!(fs::read_to_string(&path).unwrap(), "ours");
    }

    #[test]
    fn preserve_unrelated_edits_even_during_the_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "# first\n").unwrap();
        let edits = Cell::new(0);
        atomic_update(&path, |text| {
            edits.set(edits.get() + 1);
            if edits.get() == 1 {
                fs::write(&path, "# changed\npadding = 23\n")?;
            }
            Ok(format!("{text}font_size = 18\n"))
        })
        .unwrap();
        assert_eq!(edits.get(), 2);
        assert_eq!(
            read(&path).unwrap(),
            "# changed\npadding = 23\nfont_size = 18\n"
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_retargeted_dotfile_link_restarts_the_edit() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        let new = dir.path().join("new");
        let link = dir.path().join("config.toml");
        fs::write(&old, "old").unwrap();
        fs::write(&new, "new").unwrap();
        symlink("old", &link).unwrap();
        atomic_update(&link, |text| {
            if text == "old" {
                fs::remove_file(&link)?;
                symlink("new", &link)?;
            }
            Ok(format!("{text}!"))
        })
        .unwrap();
        assert!(link.is_symlink());
        assert_eq!(read(&old).unwrap(), "old");
        assert_eq!(read(&new).unwrap(), "new!");
        fs::remove_file(&new).unwrap();
        assert!(atomic_update(&link, |_| Ok("broken".into())).is_err());
        assert!(link.is_symlink() && !new.exists());
    }

    #[test]
    fn new_settings_are_private_and_later_saves_keep_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi-term/keys.toml");
        atomic_update(&path, |_| Ok("one".into())).unwrap();
        let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o600);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let stale = path.with_file_name(format!(".keys.toml.{}.tmp", std::process::id()));
        fs::write(&stale, "old").unwrap();
        atomic_update(&path, |_| Ok("two".into())).unwrap();
        assert_eq!(mode(), 0o640);
        assert_eq!(read(&path).unwrap(), "two");
        assert_eq!(read(&stale).unwrap(), "old");
    }

    #[test]
    fn give_up_cleanly_on_continuous_edits_or_an_invalid_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let result = atomic_update(&path, |text| {
            fs::write(&path, format!("{text}."))?;
            Ok("mine".into())
        });
        assert!(result.is_err());
        assert_eq!(read(&path).unwrap(), "....");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(atomic_write(dir.path(), "no", None).is_err());
        assert!(read(dir.path()).is_err());
    }
}
