//! Leave enough descriptors for the display, especially after a detach. The
//! last free descriptor would otherwise be consumed by accept(), stranding a
//! running session when the graphics backend tries to open its connection.
use anyhow::{Result, ensure};
use gpui_platform_linux::has_window_capacity;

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
