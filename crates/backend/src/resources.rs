//! Leave enough descriptors for the display, especially after a detach. The
//! last free descriptor would otherwise be consumed by accept(), stranding a
//! running session when the graphics backend tries to open its connection.
use anyhow::{Result, ensure};
use std::fs;

/// What a window and its renderer need. A window in another process keeps its own.
const WINDOW: u64 = 48;

// The PTY master and its duplicate, child notification and Linux event
// loop use six handles here. Opening the next PTY needs extra temporary
// handles. Recheck each spawn since other threads can allocate in between.
const LIVE_TERMINAL: u64 = 6;
const SPAWNING: u64 = 8;

pub fn terminal() -> Result<()> {
    ensure!(
        has_window_capacity(SPAWNING),
        "Open file limit reached. Close a terminal before creating another."
    );
    Ok(())
}

pub fn batch(count: usize) -> Result<()> {
    if count > 1 {
        let live = (count - 1) as u64;
        ensure!(
            has_window_capacity(live * LIVE_TERMINAL + SPAWNING),
            "Open file limit too low to create {count} terminals. Close some terminals or request fewer."
        );
    }
    Ok(())
}

pub fn window() -> bool {
    has_window_capacity(0)
}

fn has_window_capacity(extra: u64) -> bool {
    let required = WINDOW.saturating_add(extra);
    available_descriptors(required) >= required
}

/// Best effort. A system without procfs can still open terminals normally.
/// The kernel enforces the actual limit even if another thread races us.
fn available_descriptors(required: u64) -> u64 {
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
    let dir = if cfg!(target_os = "macos") {
        "/dev/fd"
    } else {
        "/proc/self/fd"
    };
    let count = if cfg!(target_os = "linux") {
        fs::metadata(dir).map(|m| m.len()).unwrap_or(0)
    } else {
        0
    };
    if count > 0 && count <= limit.saturating_sub(required) {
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
