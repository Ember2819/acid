//! Query Darwin directly. Refreshing a tab must never launch a subprocess.
use std::{
    ffi::OsString,
    os::unix::{ffi::OsStringExt, fs::MetadataExt},
    path::PathBuf,
};

pub(super) fn process_directory(pid: u32) -> Option<PathBuf> {
    // SAFETY: proc_vnodepathinfo is a plain C record. The kernel gets the
    // exact size of the writable record, and we reject incomplete responses.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = size_of_val(&info) as i32;
    let n = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            std::ptr::from_mut(&mut info).cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    let bytes: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .as_flattened()
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    (!bytes.is_empty()).then(|| OsString::from_vec(bytes).into())
}

pub(super) fn process_name(pid: u32) -> Option<String> {
    let mut name = [0u8; 1024];
    // SAFETY: the output buffer is writable for its advertised size.
    let n = unsafe { libc::proc_name(pid as i32, name.as_mut_ptr().cast(), name.len() as u32) };
    (n > 0).then(|| super::clean_label(&String::from_utf8_lossy(&name[..n as usize])))
}

pub(super) fn exe_id(pid: u32) -> Option<(u64, u64)> {
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the output buffer is writable for its advertised size.
    let n = unsafe { libc::proc_pidpath(pid as i32, path.as_mut_ptr().cast(), path.len() as u32) };
    if n <= 0 {
        return None;
    }
    path.truncate(n as usize);
    let file = std::fs::metadata(OsString::from_vec(path)).ok()?;
    Some((file.dev(), file.ino()))
}

pub(super) fn stat_fields(pid: u32) -> Option<(char, u32, u32)> {
    // SAFETY: proc_bsdinfo is a plain C record, initialized and sized as above.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of_val(&info) as i32;
    let n = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::from_mut(&mut info).cast(),
            size,
        )
    };
    if n != size {
        return None;
    }
    let state = match info.pbi_status {
        libc::SSTOP => 'T',
        libc::SZOMB => 'Z',
        _ => 'R',
    };
    // SAFETY: getsid takes only a process ID.
    let session = unsafe { libc::getsid(pid as i32) };
    Some((state, info.pbi_pgid, session.try_into().ok()?))
}

pub(super) fn has_jobs(shell: u32) -> bool {
    let mut children = [0 as libc::pid_t; 256];
    // SAFETY: libproc takes a buffer size in bytes and returns a PID count.
    let count = unsafe {
        libc::proc_listchildpids(
            shell as i32,
            children.as_mut_ptr().cast(),
            size_of_val(&children) as i32,
        )
    };
    children
        .iter()
        .take(count.max(0) as usize)
        .filter_map(|&pid| stat_fields(pid as u32))
        .any(|(state, group, session)| session == shell && group != shell && state != 'Z')
}

#[test]
fn darwin_reads_a_live_process() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("20")
        .current_dir(dir.path())
        .spawn()
        .unwrap();
    let pid = child.id();
    let cwd = process_directory(pid);
    let name = process_name(pid);
    let exe = exe_id(pid);
    let stat = stat_fields(pid);
    let _ = child.kill();
    child.wait().unwrap();
    assert_eq!(cwd, Some(dir.path().canonicalize().unwrap()));
    assert_eq!(name.as_deref(), Some("sleep"));
    assert!(exe.is_some());
    assert_eq!(stat.unwrap().1, stat_fields(std::process::id()).unwrap().1);
}
