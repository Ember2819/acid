#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;
mod resources;

pub use linux::keyboard_focus_from;
pub use resources::has_window_capacity;

pub use linux::{Selections, application_with_selections, current_platform, linux_platform};
