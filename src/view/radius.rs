//! Corner sizes in logical pixels. Nested controls use a smaller curve so
//! their outer edges follow the panel around them.
use super::Rect;
use gpui::{App, Corners, Decorations, Pixels, Window, px};

pub const KEY: f32 = 6.;
pub const SMALL: f32 = 8.;
pub const CONTROL: f32 = 10.;
pub const PANE: f32 = 12.;
pub const TILE: f32 = 14.;
pub const PANEL: f32 = 16.;
pub const FLOAT: f32 = 18.;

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
                FLOAT
            } else {
                0.
            }
        }
        _ => FLOAT,
    }
}

/// Round the joins at the toolbar, sidebar and split dividers. Only a
/// corner meeting *both* outer edges needs to be square. Ease into it as
/// a pane expands to fill the window.
pub fn pane(r: Rect, area: Rect, radius: f32, padding: f32) -> Corners<Pixels> {
    let (left, right) = (r.x - area.x, area.right() - r.right());
    let (top, bottom) = (r.y - area.y, area.bottom() - r.bottom());
    let curve = |x: f32, y: f32| radius.min(x.max(y).max(0.));
    // There are six pixels below the last cell. Even at zero horizontal
    // padding a full-width TUI background must stay inside the curve.
    let limit = 6. + 2. * padding;
    Corners {
        top_left: px(curve(left, top)),
        top_right: px(curve(right, top)),
        bottom_left: px(curve(left, bottom).min(limit)),
        bottom_right: px(curve(right, bottom).min(limit)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_curves_follow_the_exposed_edges() {
        let area = Rect::new(0., 0., 1000., 720.);
        let panel = |r| pane(r, area, PANE, 16.);
        let tabs = panel(Rect::new(0., 44., 1000., 676.));
        assert_eq!((tabs.top_left, tabs.top_right), (px(PANE), px(PANE)));
        assert_eq!((tabs.bottom_left, tabs.bottom_right), (px(0.), px(0.)));
        let side = panel(Rect::new(218., 0., 782., 720.));
        assert_eq!((side.top_left, side.bottom_left), (px(PANE), px(PANE)));
        assert_eq!((side.top_right, side.bottom_right), (px(0.), px(0.)));
        let split = panel(Rect::new(0., 44., 480., 676.));
        assert_eq!(split.bottom_left, px(0.));
        assert_eq!(split.bottom_right, px(PANE));
        assert_eq!(panel(area.inset(3.)), Corners::all(px(3.)));
        assert_eq!(pane(area.inset(20.), area, PANE, 0.).bottom_left, px(6.));
    }
}
