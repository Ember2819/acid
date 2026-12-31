//! Underlines as geometry in whole device pixels.
//!
//! Dots, dashes and waves repeat from the left side of the terminal, not from
//! where a run of cells starts. So they continue across changes of color, and
//! the renderer needs only one shape for a run, whatever its length.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Single,
    Double,
    Dotted,
    Dashed,
    Curly,
}

/// Left, top, right and bottom.
pub type Edges = [i32; 4];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Fill(Edges),
    /// Gaps and dashes of `length` that alternate from `origin`, gap first.
    Dashes {
        area: Edges,
        origin: i32,
        length: i32,
    },
    /// GPUI's wave, three strokes high, that starts at `origin`.
    Wave {
        area: Edges,
        origin: i32,
        stroke: i32,
    },
}

/// The sizes that all underlines of a terminal share.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pen {
    /// The thickness of straight lines.
    line: i32,
    /// Of dots, waves and the gap in a double line, which blur together sooner.
    bold: i32,
    dash: i32,
    cell_h: i32,
}

impl Pen {
    /// Takes logical pixels. Lines are one of those, or more for large fonts.
    pub fn new(font: f32, cell_w: f32, cell_h: f32, scale: f32) -> Self {
        let stroke = (font / 20.).max(1.) * scale;
        let cell_h = (cell_h * scale + 0.01) as i32;
        // Half a pixel rounds down for lines, like GPUI does, but up for the rest.
        // The tallest style is three strokes high, and `fits` in tight rows too.
        let bold = (stroke.round() as i32).min(cell_h / 9).max(1);
        let line = ((stroke - 0.5).ceil() as i32).clamp(1, bold);
        Self {
            line,
            bold,
            dash: ((cell_w * scale * 0.5).round() as i32).max(bold * 2),
            cell_h,
        }
    }

    /// `left` is the edge of the terminal, `y` the top of a single line, and
    /// `bottom` the end of the row, which underlines never cross.
    pub fn draw(
        self,
        style: Style,
        left: i32,
        run: Range<i32>,
        y: i32,
        bottom: i32,
        mut paint: impl FnMut(Shape),
    ) {
        let Self {
            line, bold, dash, ..
        } = self;
        let height = match style {
            Style::Single | Style::Dashed => line,
            Style::Double => line * 2 + bold,
            Style::Dotted => bold,
            Style::Curly => bold * 3,
        };
        // Too small to tell the styles apart, as in previews.
        let (style, height) = if fits(height, self.cell_h) {
            (style, height)
        } else {
            (Style::Single, line)
        };
        let top = y.min(bottom - height);
        let area = [run.start, top, run.end, top + height];
        let dashes = |length| Shape::Dashes {
            area,
            origin: left - length,
            length,
        };
        match style {
            Style::Single => paint(Shape::Fill(area)),
            Style::Double => {
                paint(Shape::Fill([run.start, top, run.end, top + line]));
                paint(Shape::Fill([
                    run.start,
                    top + height - line,
                    run.end,
                    top + height,
                ]));
            }
            Style::Dotted => paint(dashes(bold)),
            Style::Dashed => paint(dashes(dash)),
            Style::Curly => paint(Shape::Wave {
                area,
                origin: left,
                stroke: bold,
            }),
        }
    }
}

/// Whether an underline leaves most of the row to the text.
fn fits(height: i32, cell_h: i32) -> bool {
    height * 3 <= cell_h
}

#[cfg(test)]
mod tests {
    use super::*;

    const STYLES: [Style; 5] = [
        Style::Single,
        Style::Double,
        Style::Dotted,
        Style::Dashed,
        Style::Curly,
    ];
    const SCALES: [f32; 7] = [1., 1.2, 1.25, 1.5, 1.6, 1.75, 2.];

    /// Rounds like `draw_box` and GPUI do.
    fn edge(v: f32, scale: f32) -> i32 {
        (v * scale - 0.5).ceil() as i32
    }

    fn shapes(pen: Pen, style: Style, left: i32, run: Range<i32>) -> Vec<Shape> {
        let mut shapes = Vec::new();
        pen.draw(style, left, run, 17, 21, |shape| shapes.push(shape));
        shapes
    }

    /// Coverage from 0 to 1 by pixel, computed like GPUI's shaders do.
    fn pixels(shapes: &[Shape], width: i32, height: i32) -> Vec<Vec<f32>> {
        let mut grid = vec![vec![0.; width as usize]; height as usize];
        for &shape in shapes {
            let (Shape::Fill(area) | Shape::Dashes { area, .. } | Shape::Wave { area, .. }) = shape;
            let [left, top, right, bottom] = area;
            for y in top..bottom {
                for x in left..right {
                    let covered = match shape {
                        Shape::Fill(_) => 1.,
                        Shape::Dashes { origin, length, .. } => {
                            // `checkerboard` in `shaders.wgsl`.
                            let at = |v: i32| ((v as f32 + 0.5) / length as f32).floor();
                            (at(x - origin) + at(y - top)) % 2.
                        }
                        Shape::Wave { origin, stroke, .. } => {
                            // `fs_underline` in `shaders.wgsl`.
                            let (t, h) = (stroke as f32, stroke as f32 * 3.);
                            let sx = (x - origin) as f32 / h + 0.5 / h;
                            let sy = ((y - top) as f32 + 0.5) / h - 0.5;
                            let frequency = std::f32::consts::PI * 2. * t / h;
                            let amplitude = t * 0.8 / h;
                            let sine = (sx * frequency).sin() * amplitude;
                            let slope = (sx * frequency).cos() * amplitude * frequency;
                            let distance = (sy - sine) / (1. + slope * slope).sqrt() * h;
                            (0.5 - (distance.abs() - t * 0.5)).clamp(0., 1.)
                        }
                    };
                    let pixel: &mut f32 = &mut grid[y as usize][x as usize];
                    assert_eq!(*pixel, 0., "{shape:?} overlaps");
                    *pixel = covered;
                }
            }
        }
        grid
    }

    #[test]
    fn runs_join_at_every_cell_and_scale() {
        for scale in SCALES {
            for (font, w, h) in [(9., 5., 13.), (15., 9., 21.), (24., 14., 34.)] {
                let pen = Pen::new(font, w, h, scale);
                // A pane that starts between two pixels.
                let x = |i: usize| edge(10.3 + i as f32 * w, scale);
                let (width, height) = (x(24), edge(h, scale));
                for style in STYLES {
                    let draw = |run: Range<usize>| {
                        let mut shapes = Vec::new();
                        let run = x(run.start)..x(run.end);
                        pen.draw(style, x(0), run, height * 4 / 5, height, |s| shapes.push(s));
                        shapes
                    };
                    let whole = pixels(&draw(0..24), width, height);
                    let cells: Vec<_> = (0..24).flat_map(|i| draw(i..i + 1)).collect();
                    let runs: Vec<_> = [0..1, 1..8, 8..11, 11..24]
                        .into_iter()
                        .flat_map(draw)
                        .collect();
                    assert_eq!(pixels(&cells, width, height), whole, "{style:?} {scale}");
                    assert_eq!(pixels(&runs, width, height), whole, "{style:?} {scale}");
                }
            }
        }
    }

    #[test]
    fn a_run_takes_the_same_few_shapes_whatever_its_length() {
        let pen = Pen::new(15., 9., 21., 1.);
        for style in STYLES {
            let count = if style == Style::Double { 2 } else { 1 };
            assert_eq!(shapes(pen, style, 0, 0..9).len(), count);
            assert_eq!(shapes(pen, style, 0, 0..9 * 2048).len(), count);
        }
    }

    #[test]
    fn underlines_stay_inside_their_row_and_leave_room_for_text() {
        for scale in SCALES {
            for font in 3..=36 {
                for spacing in [1., 1.4, 2.2] {
                    let font = font as f32;
                    let h = (font * spacing).round();
                    let pen = Pen::new(font, (font * 0.6).round(), h, scale);
                    for row in 0..4 {
                        let row = 7.4 + row as f32 * h;
                        let (top, bottom) = (edge(row, scale), edge(row + h, scale));
                        for style in STYLES {
                            pen.draw(style, 0, 0..9, bottom - 1, bottom, |shape| {
                                let (Shape::Fill(area)
                                | Shape::Dashes { area, .. }
                                | Shape::Wave { area, .. }) = shape;
                                let [_, y0, _, y1] = area;
                                assert!(y0 < y1 && y1 <= bottom, "{style:?} {font} {scale}");
                                assert!(
                                    y0 >= top + (bottom - top) / 2,
                                    "{style:?} {font} {spacing} {scale}"
                                );
                            });
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn every_style_is_different_at_all_font_sizes() {
        for scale in SCALES {
            for font in 9..=36 {
                for spacing in [1., 1.4, 2.2] {
                    let font = font as f32;
                    let (w, h) = ((font * 0.6).round(), (font * spacing).round());
                    let pen = Pen::new(font, w, h, scale);
                    let all = STYLES.map(|style| shapes(pen, style, 0, 0..90));
                    for (i, a) in all.iter().enumerate() {
                        assert!(all[..i].iter().all(|b| a != b), "{font} {spacing} {scale}");
                    }
                }
            }
        }
    }

    #[test]
    fn dots_and_dashes_are_sharp_and_show_in_a_single_cell() {
        for scale in SCALES {
            let pen = Pen::new(15., 9., 21., scale);
            let cell = |i: i32| edge(i as f32 * 9., scale);
            for style in [Style::Dotted, Style::Dashed] {
                for i in 0..20 {
                    let run = cell(i)..cell(i + 1);
                    let grid = pixels(&shapes(pen, style, 0, run.clone()), run.end, 40).concat();
                    assert!(grid.iter().all(|v| *v == 0. || *v == 1.));
                    let inked = grid.iter().filter(|v| **v == 1.).count() as i32;
                    let height = if style == Style::Dotted {
                        pen.bold
                    } else {
                        pen.line
                    };
                    let all = (run.end - run.start) * height;
                    assert!(
                        inked * 3 >= all && inked < all,
                        "{style:?} {scale} {i}: {inked} of {all}"
                    );
                }
            }
        }
    }

    #[test]
    fn thickness_follows_the_monitor_and_large_fonts() {
        let sizes = |font: f32, scale: f32| {
            let pen = Pen::new(font, (font * 0.6).round(), (font * 1.4).round(), scale);
            (pen.line, pen.bold)
        };
        assert_eq!(sizes(15., 1.), (1, 1));
        assert_eq!(sizes(15., 1.25), (1, 1));
        assert_eq!(sizes(15., 1.5), (1, 2));
        assert_eq!(sizes(15., 1.75), (2, 2));
        assert_eq!(sizes(15., 2.), (2, 2));
        assert_eq!(sizes(36., 1.), (2, 2));
        assert_eq!(sizes(36., 2.), (4, 4));
    }

    #[test]
    fn previews_fall_back_to_a_single_line() {
        let pen = Pen::new(4., 2.4, 5.6, 1.);
        for style in [Style::Double, Style::Curly] {
            assert_eq!(
                shapes(pen, style, 0, 0..9),
                shapes(pen, Style::Single, 0, 0..9)
            );
        }
    }
}
