//! Frame shell previews around the prompt. Editors, selections and history
//! keep the whole screen, even at the smallest sizes.
use crate::{layout::Rect, terminal::Screen};
use alacritty_terminal::vte::ansi::CursorShape;

#[derive(Clone, Copy)]
pub(super) enum Framing {
    Fit,
    Prompt {
        columns: f32,
        rows: f32,
        column: f32,
        line: f32,
    },
}

impl Framing {
    /// Calculated once on the preview worker. While an image is being updated,
    /// the cached image keeps the cursor position it was rendered with.
    pub(super) fn capture(screen: &Screen) -> Self {
        let (x, y, shape) = screen.cursor;
        let rows = screen.size.rows;
        let columns = screen.size.columns;
        if screen.alternate
            || screen.selection.is_some()
            || screen.offset != 0
            || shape == CursorShape::Hidden
            || x >= columns
            || y >= rows
        {
            return Self::Fit;
        }
        // A cursor amid lines of text usually belongs to a full-screen
        // program drawing on the primary screen. Keep the entire layout.
        if screen
            .cells
            .iter()
            .skip((y + 1) * columns)
            .any(|cell| cell.c != ' ')
        {
            return Self::Fit;
        }
        Self::Prompt {
            columns: columns as f32,
            rows: rows as f32,
            column: x as f32,
            line: y as f32,
        }
    }

    /// GPUI clips the resulting image to the card. Interpolate toward a
    /// complete frame as the real terminal takes over.
    /// A pane may have nearly one cell of spare width. Limit the image to
    /// the natural width of the text so it stays put when rendering live.
    pub(super) fn place(
        self,
        area: Rect,
        width: f32,
        height: f32,
        natural: f32,
        detail: f32,
    ) -> Rect {
        let fit = (area.w.min(natural) / width).min(area.h / height);
        let Self::Prompt {
            columns,
            rows,
            column,
            line,
        } = self
        else {
            return Rect::new(area.x, area.y, width * fit, height * fit);
        };
        // Stay close to the native texture resolution. Even very small
        // previews should retain room for at least six lines and 32 columns.
        let limit = (area.h * rows / (height * 6.)).min(area.w * columns / (width * 32.));
        let scale = 1.0f32.min(limit).max(fit);
        let scale = scale + (fit - scale) * detail.clamp(0., 1.);
        let w = width * scale;
        let h = height * scale;
        let x = ((column + 2.) * w / columns - area.w).clamp(0., (w - area.w).max(0.));
        let row_height = h / rows;
        let clip = ((line + 1.) * row_height - area.h).clamp(0., (h - area.h).max(0.));
        // Start at a whole row at rest. Ease out of snapping when lifting
        // the card, so the top line doesn't jump at each row boundary.
        let snapped = (clip / row_height - 0.001).ceil().max(0.) * row_height;
        let y = snapped + (clip - snapped) * (detail * 5.).clamp(0., 1.);
        Rect::new(area.x - x, area.y - y, w, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(x: f32, y: f32) -> Framing {
        Framing::Prompt {
            columns: 128.,
            rows: 32.,
            column: x,
            line: y,
        }
    }

    #[test]
    fn only_a_shell_at_the_end_of_the_visible_output_is_cropped() {
        use crate::terminal::Size;
        use alacritty_terminal::term::cell::Cell;

        let mut screen = Screen {
            size: Size {
                rows: 10,
                columns: 80,
                ..Size::default()
            },
            cells: vec![Cell::default(); 800],
            cursor: (4, 4, CursorShape::Block),
            colors: Default::default(),
            offset: 0,
            history: 50,
            origin: Default::default(),
            alternate: false,
            selection: None,
        };
        let fits = |s: &Screen| matches!(Framing::capture(s), Framing::Fit);
        assert!(!fits(&screen));
        screen.alternate = true;
        assert!(fits(&screen));
        screen.alternate = false;
        screen.offset = 1;
        assert!(fits(&screen));
        screen.offset = 0;
        screen.cells[799].c = 'x';
        assert!(fits(&screen));
        screen.cursor.1 = 9;
        assert!(!fits(&screen));
        screen.cursor.2 = CursorShape::Hidden;
        assert!(fits(&screen));
    }

    #[test]
    fn cards_follow_the_latest_output_without_sliding_past_it() {
        let card = Rect::new(20., 30., 200., 100.);
        let top = prompt(0., 0.).place(card, 512., 320., 4096., 0.);
        let last = prompt(8., 31.).place(card, 512., 320., 4096., 0.);
        let end = prompt(127., 31.).place(card, 512., 320., 4096., 0.);
        assert_eq!(top, Rect::new(20., 30., 512., 320.));
        assert_eq!(last.bottom(), card.bottom());
        assert_eq!(last.x, card.x);
        assert_eq!(end.right(), card.right());
        assert_eq!(end.bottom(), card.bottom());
    }

    #[test]
    fn read_from_a_whole_line_even_when_a_row_only_partly_fits() {
        let card = Rect::new(20., 30., 200., 107.);
        let image = prompt(8., 31.).place(card, 512., 320., 4096., 0.);
        assert_eq!((card.y - image.y) % 10., 0.);
        assert_eq!(card.bottom() - image.bottom(), 7.);
    }

    #[test]
    fn spare_pixels_do_not_stretch_the_grid() {
        let area = Rect::new(10., 20., 903., 740.);
        for frame in [Framing::Fit, prompt(112., 31.)] {
            let image = frame.place(area, 512., 320., 896., 1.);
            assert_eq!(image, Rect::new(10., 20., 896., 560.));
        }
    }

    #[test]
    fn expanding_returns_to_the_whole_screen() {
        let area = Rect::new(16., 24., 212., 172.);
        let full = Framing::Fit.place(area, 512., 320., 4096., 0.);
        for anchor in [prompt(2., 0.), prompt(9., 31.), prompt(112., 22.)] {
            let mut prior = 513.;
            for i in 0..=20 {
                let r = anchor.place(area, 512., 320., 4096., i as f32 / 20.);
                assert!(r.w <= prior);
                assert!(r.x <= area.x && r.y <= area.y);
                prior = r.w;
            }
            assert_eq!(anchor.place(area, 512., 320., 4096., 1.), full);
        }
    }
}
