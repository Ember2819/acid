//! Corner sizes in logical pixels. What lies in the window is square. What
//! floats above it has one curve, and what is inside follows that curve.
use gpui::{App, Decorations, Window};

/// Rows, buttons, fields and previews.
pub const ITEM: f32 = 6.;
/// Everything that floats, with `ITEM` at a distance of `parts::GUTTER`.
pub const SURFACE: f32 = 10.;
const WINDOW: f32 = 10.;

/// Hyprland can report a maximized state even for a small floating child.
/// In server-decoration mode also check whether it reaches an output edge.
pub fn window(window: &Window, cx: &App) -> f32 {
    if window.is_fullscreen() {
        return 0.;
    }
    match window.window_decorations() {
        Decorations::Client { tiling } if tiling.is_tiled() => 0.,
        Decorations::Server if window.is_maximized() => {
            let size = window.viewport_size();
            if let Some(display) = window.display(cx)
                && size.width < display.bounds().size.width
                && size.height < display.bounds().size.height
            {
                WINDOW
            } else {
                0.
            }
        }
        _ => WINDOW,
    }
}
