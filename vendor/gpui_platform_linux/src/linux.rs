mod dispatcher;
mod display_connection;
#[cfg(any(feature = "wayland", feature = "x11"))]
mod files;
mod headless;
mod keyboard;
#[cfg(any(feature = "wayland", feature = "x11"))]
mod physical_key;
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
#[cfg(any(feature = "wayland", feature = "x11"))]
pub use physical_key::{PhysicalKey, current_key};
pub(crate) use platform::*;
#[cfg(any(feature = "wayland", feature = "x11"))]
pub(crate) use text_system::*;
#[cfg(feature = "wayland")]
pub(crate) use wayland::*;
#[cfg(feature = "x11")]
pub(crate) use x11::*;

use std::rc::Rc;

use gpui::{AnyWindowHandle, ClipboardItem, ClipboardReadError, Task, WindowingModes};

thread_local! {
    static FOCUS_FROM: std::cell::Cell<Option<gpui::WindowId>> = const { std::cell::Cell::new(None) };
}

/// During a window activation callback only, the previous surface when
/// the compositor appears to have transferred focus directly between two
/// windows of this client. This is a hint, never an activation token.
pub fn keyboard_focus_from() -> Option<gpui::WindowId> {
    FOCUS_FROM.get()
}

#[cfg(any(feature = "wayland", feature = "x11"))]
fn focus_source(from: Option<gpui::WindowId>) -> impl Drop {
    let previous = FOCUS_FROM.replace(from);
    gpui_util::defer(move || FOCUS_FROM.set(previous))
}

/// An external owner can keep producing data indefinitely. Reject the entire
/// transfer if it exceeds the limit, so a partial command never reaches the PTY.
#[cfg(any(feature = "wayland", feature = "x11"))]
const SELECTION_LIMIT: usize = 64 << 20;

#[derive(Clone, Copy)]
pub(crate) enum SelectionKind {
    Clipboard,
    Primary,
    FileDrop,
}

/// Asynchronous selections and cross-process activation. A weak reference
/// follows the application's display changes without keeping it alive.
pub struct Desktop(std::rc::Weak<LinuxPlatform>);

impl gpui::Global for Desktop {}

impl Desktop {
    /// Ask for permission to activate another client from the latest press.
    pub fn activation_token(&self, app_id: &str) -> Task<Option<String>> {
        match self.0.upgrade() {
            Some(platform) => platform.activation_token(app_id),
            None => Task::ready(None),
        }
    }

    /// Give a launcher's token to the compositor that owns this window.
    pub fn activate(&self, window: AnyWindowHandle, token: String) {
        if let Some(platform) = self.0.upgrade() {
            platform.activate_with_token(window, token);
        }
    }

    fn read(
        &self,
        which: SelectionKind,
    ) -> Task<Result<Option<ClipboardItem>, ClipboardReadError>> {
        match self.0.upgrade() {
            Some(platform) => platform.read_selection(which),
            None => Task::ready(Err(ClipboardReadError::Unavailable)),
        }
    }

    pub fn primary(&self) -> Task<Result<Option<ClipboardItem>, ClipboardReadError>> {
        self.read(SelectionKind::Primary)
    }

    /// Consume the current file drop during its Submit event. The target
    /// can reserve its input order before the source has sent the file list.
    pub fn dropped_files(&self) -> Task<Result<Option<ClipboardItem>, ClipboardReadError>> {
        self.read(SelectionKind::FileDrop)
    }
}

pub fn application_with_desktop() -> (gpui::Application, Desktop) {
    let platform = Rc::new(LinuxPlatform::new(default_modes(false)));
    let desktop = Desktop(Rc::downgrade(&platform));
    (gpui::Application::with_platform(platform), desktop)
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
