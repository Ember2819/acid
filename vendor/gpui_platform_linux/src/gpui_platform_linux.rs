#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

pub use linux::{Selections, application_with_selections, current_platform, linux_platform};
