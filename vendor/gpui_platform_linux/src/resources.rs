//! Device recovery opens a new context. Without enough descriptors the
//! driver can fail mid-load, even if the device itself is fine. Only check
//! around window creation and device loss, never on ordinary frames.

use std::fs;

/// A Wayland reconnect needed 28 additional descriptors in steady state
/// and 44 while loading fonts and exchanging graphics buffers.
const WINDOW_DESCRIPTORS: u64 = 48;

/// Whether opening an additional set of handles leaves room to create or
/// recover a renderer. The kernel still enforces the limit if other threads race us.
pub fn has_window_capacity(extra: u64) -> bool {
    let required = WINDOW_DESCRIPTORS.saturating_add(extra);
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
    let dir = "/proc/self/fd";
    let count = fs::metadata(dir).map(|m| m.len()).unwrap_or(0);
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
