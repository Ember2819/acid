//! Leave enough descriptors for the display, especially after a detach. The
//! last free descriptor would otherwise be consumed by accept(), stranding a
//! running session when the graphics backend tries to open its connection.
use anyhow::{Result, ensure};
use gpui_platform_linux::has_window_capacity;

// A PTY needs two master handles, a child notification pipe and the event
// loop's poller and wakeups. Allow room for temporary handles during spawn.
const TERMINAL: u64 = 8;

pub fn terminal() -> Result<()> {
    ensure!(
        has_window_capacity(TERMINAL),
        "Open file limit reached. Close a terminal before creating another."
    );
    Ok(())
}

pub fn window() -> bool {
    has_window_capacity(0)
}
