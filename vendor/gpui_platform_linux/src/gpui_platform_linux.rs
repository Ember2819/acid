#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;
mod resources;

pub use linux::keyboard_focus_from;
#[cfg(any(feature = "wayland", feature = "x11"))]
pub use linux::{PhysicalKey, current_key};
pub use resources::has_window_capacity;
#[cfg(any(feature = "wayland", feature = "x11"))]
pub use xkbcommon::xkb::Keysym;

pub use linux::{Desktop, application_with_desktop, current_platform, linux_platform};
