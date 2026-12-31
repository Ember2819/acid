#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

pub use linux::{PrimarySelection, application_with_primary, current_platform, linux_platform};
