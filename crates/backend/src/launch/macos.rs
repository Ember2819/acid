//! Darwin has no abstract Unix sockets. Keep the address short, and hold a
//! separate advisory lock for the lifetime of each listener. After a crash the
//! next owner can replace the stale socket without waking any other window.
use super::{hash, uid, validate_name};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::PathBuf,
};

pub struct Listener {
    pub(crate) socket: UnixListener,
    pub(crate) lease: Lease,
}

impl std::ops::Deref for Listener {
    type Target = UnixListener;
    fn deref(&self) -> &UnixListener {
        &self.socket
    }
}

pub(crate) struct Lease {
    path: PathBuf,
    _lock: File,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn directory() -> io::Result<PathBuf> {
    let dir = PathBuf::from(format!("/tmp/acid-{}", uid()));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(dir)
}

fn path(name: &str) -> io::Result<PathBuf> {
    Ok(directory()?.join(format!("{:016x}.sock", hash(name))))
}

pub(crate) fn bind_socket(name: &str) -> io::Result<Listener> {
    let path = path(name)?;
    let mut lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path.with_extension("lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(io::ErrorKind::AddrInUse.into()),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    let _ = fs::remove_file(&path);
    let socket = UnixListener::bind(&path)?;
    lock.set_len(0)?;
    lock.write_all(name.as_bytes())?;
    Ok(Listener {
        socket,
        lease: Lease { path, _lock: lock },
    })
}

pub fn connect(name: &[u8]) -> io::Result<UnixStream> {
    let name = str::from_utf8(name).map_err(|_| io::ErrorKind::InvalidInput)?;
    UnixStream::connect(path(name)?).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            io::ErrorKind::ConnectionRefused.into()
        } else {
            e
        }
    })
}

pub(super) fn sessions_in(scope: &str) -> io::Result<Vec<String>> {
    let mut names = vec![];
    for entry in fs::read_dir(directory()?)?.flatten() {
        let file = entry.path();
        if file.extension().is_none_or(|ext| ext != "lock") {
            continue;
        }
        let mut address = String::new();
        if let Ok(lock) = File::open(&file)
            && matches!(lock.try_lock(), Err(TryLockError::WouldBlock))
            && lock.take(128).read_to_string(&mut address).is_ok()
            && let Some(name) = address.strip_prefix(scope)
            && validate_name(name).is_ok()
            && path(&address)? == file.with_extension("sock")
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

pub fn same_user(stream: &UnixStream) -> bool {
    let (mut user, mut group) = (0, 0);
    // SAFETY: the connected socket and both output values live across the call.
    let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut user, &mut group) };
    rc == 0 && user == uid()
}

pub(super) fn peer_pid(stream: &UnixStream) -> io::Result<u32> {
    let mut pid: libc::pid_t = 0;
    let mut len = size_of_val(&pid) as libc::socklen_t;
    // SAFETY: the length describes the writable pid and the stream owns its fd.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if !same_user(stream) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(pid as u32)
}

#[test]
fn darwin_listener_lifetime() {
    let scope = format!("test.{}.", std::process::id());
    let name = format!("{scope}日本語/studio");
    let first = bind_socket(&name).unwrap();
    assert!(matches!(bind_socket(&name), Err(e) if e.kind() == io::ErrorKind::AddrInUse));
    assert_eq!(sessions_in(&scope).unwrap(), ["日本語/studio"]);
    let stream = connect(name.as_bytes()).unwrap();
    let (accepted, _) = first.accept().unwrap();
    assert_eq!(peer_pid(&stream).unwrap(), std::process::id());
    assert!(same_user(&accepted));
    drop(first);
    assert!(sessions_in(&scope).unwrap().is_empty());
    // A crash can leave an unowned socket on disk.
    drop(UnixListener::bind(path(&name).unwrap()).unwrap());
    drop(bind_socket(&name).unwrap());
}
