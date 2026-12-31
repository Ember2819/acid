//! Leave enough descriptors for the display, especially after a detach. The
//! last free descriptor would otherwise be consumed by accept(), stranding a
//! running session when the graphics backend tries to open its connection.
use anyhow::{Result, ensure};
use std::fs;

// A PTY needs two master handles, a child notification pipe and the event
// loop's poller and wakeups. Allow room for temporary handles during spawn.
const TERMINAL: u64 = 8;
// A cold Wayland reconnect used 28 additional descriptors in steady state
// and 44 while loading fonts and exchanging GPU buffers on the test display.
const WINDOW: u64 = 48;

pub fn terminal() -> Result<()> {
    ensure!(
        available() >= TERMINAL + WINDOW,
        "Open file limit reached. Close a terminal before creating another."
    );
    Ok(())
}

pub fn window() -> bool {
    available() >= WINDOW
}

/// Best effort. A system without procfs can still open terminals normally.
/// The kernel enforces the actual limit even if another thread races us.
fn available() -> u64 {
    let mut limits = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes one rlimit to the supplied pointer.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) } != 0 {
        return u64::MAX;
    }
    #[allow(clippy::unnecessary_cast, reason = "rlim_t can also be u32 on Linux")]
    let limit = limits.rlim_cur as u64;
    let dir = "/proc/self/fd";
    let count = fs::metadata(dir).map(|m| m.len()).unwrap_or(0);
    if count > 0 && count <= limit.saturating_sub(TERMINAL + WINDOW) {
        return limit - count;
    }
    // Older kernels report zero. If prlimit lowered the ceiling, only
    // descriptors with numbers below it actually use the remaining slots.
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if matches!(e.raw_os_error(), Some(libc::EMFILE | libc::ENFILE)) => return 0,
        Err(_) => return u64::MAX,
    };
    let used = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u64>().ok())
        .filter(|&fd| fd < limit)
        .count() as u64;
    limit.saturating_sub(used.saturating_sub(1)) // exclude read_dir itself
}
