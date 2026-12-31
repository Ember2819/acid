mod dispatcher;
mod display_connection;
mod headless;
mod keyboard;
mod platform;
#[cfg(any(feature = "wayland", feature = "x11"))]
mod power;
mod system_notifications;
#[cfg(any(feature = "wayland", feature = "x11"))]
mod text_system;
#[cfg(feature = "wayland")]
mod wayland;
#[cfg(feature = "x11")]
mod x11;

#[cfg(any(feature = "wayland", feature = "x11"))]
mod xdg_desktop_portal;

pub use dispatcher::*;
pub(crate) use display_connection::{Backend, DisplayConnection, select_backend};
pub(crate) use headless::*;
pub(crate) use keyboard::*;
pub(crate) use platform::*;
#[cfg(any(feature = "wayland", feature = "x11"))]
pub(crate) use text_system::*;
#[cfg(feature = "wayland")]
pub(crate) use wayland::*;
#[cfg(feature = "x11")]
pub(crate) use x11::*;

use std::rc::Rc;

use gpui::{ClipboardItem, ClipboardReadError, Task, WindowingModes};

/// An external owner can keep producing data indefinitely. Reject the entire
/// transfer if it exceeds the limit, so a partial command never reaches the PTY.
#[cfg(any(feature = "wayland", feature = "x11"))]
const SELECTION_LIMIT: usize = 64 << 20;

#[derive(Clone, Copy)]
pub(crate) enum SelectionKind {
    Clipboard,
    Primary,
}

/// Like GPUI's async clipboard read, but for the primary mouse selection.
/// This follows this application's display changes and never keeps a connection alive.
pub struct PrimarySelection(std::rc::Weak<LinuxPlatform>);

impl gpui::Global for PrimarySelection {}

impl PrimarySelection {
    pub fn read(&self) -> Task<Result<Option<ClipboardItem>, ClipboardReadError>> {
        match self.0.upgrade() {
            Some(platform) => platform.read_selection(SelectionKind::Primary),
            None => Task::ready(Err(ClipboardReadError::Unavailable)),
        }
    }
}

pub fn application_with_primary() -> (gpui::Application, PrimarySelection) {
    let platform = Rc::new(LinuxPlatform::new(default_modes(false)));
    let selection = PrimarySelection(Rc::downgrade(&platform));
    (gpui::Application::with_platform(platform), selection)
}

/// Returns the default platform implementation for the current OS.
///
/// A windowed platform connects to the display server the process environment names, or starts
/// headless when it names none, and can switch between those modes later. A headless platform
/// stays headless.
pub fn current_platform(headless: bool) -> Rc<dyn gpui::Platform> {
    linux_platform(default_modes(headless))
}

fn default_modes(headless: bool) -> WindowingModes {
    if headless || std::env::var_os("GPUI_HEADLESS").is_some() {
        WindowingModes::HEADLESS
    } else {
        WindowingModes::all()
    }
}

/// Returns a platform that may switch among `allowed_modes`.
///
/// It starts windowed in the process's own environment, or headless if that names no allowed
/// display server. Set another initial mode with [`gpui::Application::with_windowing`].
pub fn linux_platform(allowed_modes: WindowingModes) -> Rc<dyn gpui::Platform> {
    Rc::new(LinuxPlatform::new(allowed_modes))
}
