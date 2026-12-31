//! Box-drawing and block characters as geometry in whole device pixels.
//!
//! A font draws these for its own advance and line height. The grid rounds the
//! first and stretches the second, so glyphs leave seams between cells.
//! Strokes here always end exactly on the edges of the cell.

/// Strokes from the center of a cell, two bits each: up, right, down, left.
/// Zero means that the font draws the character.
#[rustfmt::skip]
const LINES: [u8; 128] = [
    0x44, 0x88, 0x11, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x14, 0x18, 0x24, 0x28,
    0x50, 0x90, 0x60, 0xa0, 0x05, 0x09, 0x06, 0x0a, 0x41, 0x81, 0x42, 0x82, 0x15, 0x19, 0x16, 0x25,
    0x26, 0x1a, 0x29, 0x2a, 0x51, 0x91, 0x52, 0x61, 0x62, 0x92, 0xa1, 0xa2, 0x54, 0x94, 0x58, 0x98,
    0x64, 0xa4, 0x68, 0xa8, 0x45, 0x85, 0x49, 0x89, 0x46, 0x86, 0x4a, 0x8a, 0x55, 0x95, 0x59, 0x99,
    0x56, 0x65, 0x66, 0x96, 0x5a, 0xa5, 0x69, 0x9a, 0xa9, 0xa6, 0x6a, 0xaa, 0x00, 0x00, 0x00, 0x00,
    0xcc, 0x33, 0x1c, 0x34, 0x3c, 0xd0, 0x70, 0xf0, 0x0d, 0x07, 0x0f, 0xc1, 0x43, 0xc3, 0x1d, 0x37,
    0x3f, 0xd1, 0x73, 0xf3, 0xdc, 0x74, 0xfc, 0xcd, 0x47, 0xcf, 0xdd, 0x77, 0xff, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x40, 0x01, 0x04, 0x10, 0x80, 0x02, 0x08, 0x20, 0x48, 0x21, 0x84, 0x12,
];
const DOUBLE: i32 = 3;

/// Left, top, right and bottom, relative to the cell.
pub type Edges = [i32; 4];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Fill(Edges),
    /// A fill with this opacity.
    Shade(Edges, f32),
    /// The outline of a rounded rectangle, to be clipped to the cell.
    Arc(Edges, i32),
}

/// Neighbors with the same one of these characters form one longer shape.
pub fn stretches(c: char) -> bool {
    matches!(c, '─' | '━' | '═' | '▀'..='█' | '░'..='▔')
}

/// Whether [`draw`] handles this character in a cell of this size.
pub fn supports(c: char, w: i32, h: i32, stroke: i32) -> bool {
    let Some(i) = (c as usize).checked_sub(0x2500).filter(|i| *i < 0xa0) else {
        return false;
    };
    w.min(h) >= stroke * 4 && (i >= 0x80 || LINES[i] != 0 || matches!(c, '╭'..='╰'))
}

/// `stroke` is the thickness of a light line.
pub fn draw(c: char, w: i32, h: i32, stroke: i32, mut paint: impl FnMut(Shape)) {
    let part = |size: i32, eighths: i32| ((size * eighths + 4) / 8).max(1);
    let (mid_x, mid_y) = (part(w, 4), part(h, 4));
    let code = c as i32;
    match c {
        '╭'..='╰' => {
            // Only the corner is visible. The rest continues past the cell.
            let radius = w.min(h) / 2;
            let far = radius * 2 + stroke;
            let (x, y) = ((w - stroke) / 2, (h - stroke) / 2);
            let (left, right) = if matches!(c, '╭' | '╰') {
                (x, w + far)
            } else {
                (-far, x + stroke)
            };
            let (top, bottom) = if matches!(c, '╭' | '╮') {
                (y, h + far)
            } else {
                (-far, y + stroke)
            };
            paint(Shape::Arc([left, top, right, bottom], radius));
        }
        '─'..='╿' => {
            let arms = LINES[(code - 0x2500) as usize] as i32;
            let [up, right, down, left] = [0, 2, 4, 6].map(|shift| arms >> shift & 3);
            axis([left, right], [up, down], w, h, stroke, |a, b, from, to| {
                paint(Shape::Fill([a, from, b, to]))
            });
            axis([up, down], [left, right], h, w, stroke, |a, b, from, to| {
                paint(Shape::Fill([from, a, to, b]))
            });
        }
        '▀' => paint(Shape::Fill([0, 0, w, mid_y])),
        '▁'..='█' => paint(Shape::Fill([0, h - part(h, code - 0x2580), w, h])),
        '▉'..='▏' => paint(Shape::Fill([0, 0, part(w, 0x2590 - code), h])),
        '▐' => paint(Shape::Fill([mid_x, 0, w, h])),
        '░'..='▓' => paint(Shape::Shade([0, 0, w, h], (code - 0x2590) as f32 * 0.25)),
        '▔' => paint(Shape::Fill([0, 0, w, part(h, 1)])),
        '▕' => paint(Shape::Fill([w - part(w, 1), 0, w, h])),
        '▖'..='▟' => {
            // Upper left, upper right, lower left, lower right.
            let quadrants = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][(code - 0x2596) as usize];
            for (bit, area) in [
                [0, 0, mid_x, mid_y],
                [mid_x, 0, w, mid_y],
                [0, mid_y, mid_x, h],
                [mid_x, mid_y, w, h],
            ]
            .into_iter()
            .enumerate()
            {
                if quadrants >> bit & 1 != 0 {
                    paint(Shape::Fill(area));
                }
            }
        }
        _ => {}
    }
}

/// The strokes along one axis of a cell that is `length` long and `breadth`
/// across: `arms` toward its start and end, where `cross` are the strokes on
/// the other axis. Emits start and end along the axis, then across it.
fn axis(
    arms: [i32; 2],
    cross: [i32; 2],
    length: i32,
    breadth: i32,
    stroke: i32,
    mut emit: impl FnMut(i32, i32, i32, i32),
) {
    let center = (length - stroke) / 2;
    let across = (breadth - stroke) / 2;
    // The rails of a double line lie on both sides of where a light line runs.
    let rails = [across - stroke, across + stroke];
    if arms[0] == arms[1] && arms[0] != DOUBLE && arms[0] != 0 {
        let start = (breadth - stroke * arms[0]) / 2;
        return emit(0, length, start, start + stroke * arms[0]);
    }
    if arms == [DOUBLE; 2] && cross == [0; 2] {
        for rail in rails {
            emit(0, length, rail, rail + stroke);
        }
        return;
    }
    for (side, arm) in arms.into_iter().enumerate() {
        // Where a stroke toward the end begins, mirrored for the other side.
        let mut toward = |begin: i32, start: i32, thick: i32| {
            if side == 1 {
                emit(begin, length, start, start + thick);
            } else {
                emit(0, 2 * center + stroke - begin, start, start + thick);
            }
        };
        if arm == DOUBLE {
            for (i, rail) in rails.into_iter().enumerate() {
                let begin = match (cross[i] == DOUBLE, cross[1 - i] == DOUBLE) {
                    (true, _) => center + stroke, // The inside of a corner.
                    (_, true) => center - stroke, // The outside.
                    _ => center,
                };
                toward(begin, rail, stroke);
            }
        } else if arm != 0 && cross.contains(&DOUBLE) {
            // Ends at the nearest rail of a line that continues, or at the
            // outer rail of a corner.
            let begin = if cross == [DOUBLE; 2] {
                center + stroke
            } else {
                center - stroke
            };
            toward(begin, across, stroke);
        } else if arm != 0 {
            let thick = stroke * arm;
            let start = (breadth - thick) / 2;
            // Cover the full thickness of the strokes met at the center.
            let met = stroke * cross[0].max(cross[1]).max(1);
            let near = (length - met) / 2;
            if side == 1 {
                emit(near, length, start, start + thick);
            } else {
                emit(0, near + met, start, start + thick);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELLS: [(i32, i32, i32); 6] = [
        (8, 21, 1),
        (9, 20, 1),
        (5, 11, 1),
        (12, 27, 2),
        (13, 32, 2),
        (16, 36, 3),
    ];

    /// The pixels that a character fills, by row.
    fn pixels(c: char, (w, h, stroke): (i32, i32, i32)) -> Vec<Vec<bool>> {
        let mut grid = vec![vec![false; w as usize]; h as usize];
        draw(c, w, h, stroke, |shape| {
            let (Shape::Fill([l, t, r, b]) | Shape::Shade([l, t, r, b], _)) = shape else {
                panic!("{c} is not made of rectangles");
            };
            assert!(
                0 <= l && l < r && r <= w && 0 <= t && t < b && b <= h,
                "{c} leaves its {w}x{h} cell: {shape:?}"
            );
            for row in &mut grid[t as usize..b as usize] {
                row[l as usize..r as usize].fill(true);
            }
        });
        grid
    }

    #[test]
    fn strokes_reach_exactly_the_edges_they_should_and_meet_their_neighbors() {
        for cell in CELLS {
            let mut edges: [[Option<Vec<bool>>; 4]; 2] = Default::default();
            for c in '─'..='╿' {
                let arms = LINES[c as usize - 0x2500];
                if arms == 0 {
                    continue;
                }
                assert!(supports(c, cell.0, cell.1, cell.2) || cell.0 < cell.2 * 4);
                let grid = pixels(c, cell);
                let column = |x: usize| grid.iter().map(|row| row[x]).collect::<Vec<_>>();
                let sides = [
                    grid[0].clone(),
                    column(cell.0 as usize - 1),
                    grid[cell.1 as usize - 1].clone(),
                    column(0),
                ];
                for (i, side) in sides.into_iter().enumerate() {
                    let arm = arms as usize >> (2 * i) & 3;
                    // Opposite sides must agree, so index by axis and weight.
                    if arm == 0 {
                        assert!(!side.contains(&true), "{c} touches side {i} in {cell:?}");
                    } else {
                        let thick = side.iter().filter(|on| **on).count() as i32;
                        assert_eq!(thick, cell.2 * [0, 1, 2, 2][arm], "{c} side {i}");
                        let known = edges[i % 2][arm].get_or_insert_with(|| side.clone());
                        assert_eq!(*known, side, "{c} is misaligned on side {i} in {cell:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn light_and_heavy_strokes_are_connected() {
        for cell in CELLS {
            for c in '─'..='╿' {
                let arms = LINES[c as usize - 0x2500];
                if arms == 0 || (0..4).any(|i| arms >> (2 * i) & 3 == 3) {
                    continue;
                }
                let mut grid = pixels(c, cell);
                let (y, x) = (0..grid.len())
                    .find_map(|y| Some((y, grid[y].iter().position(|on| *on)?)))
                    .unwrap();
                let mut todo = vec![(y, x)];
                while let Some((y, x)) = todo.pop() {
                    if grid.get(y).and_then(|row| row.get(x)) == Some(&true) {
                        grid[y][x] = false;
                        todo.extend([(y + 1, x), (y, x + 1)]);
                        todo.extend(y.checked_sub(1).map(|y| (y, x)));
                        todo.extend(x.checked_sub(1).map(|x| (y, x)));
                    }
                }
                assert!(!grid.concat().contains(&true), "{c} has a gap in {cell:?}");
            }
        }
    }

    #[test]
    fn rounded_corners_continue_light_lines() {
        for (w, h, stroke) in CELLS {
            let (x, y) = ((w - stroke) / 2, (h - stroke) / 2);
            for (c, right, below) in [
                ('╭', true, true),
                ('╮', false, true),
                ('╯', false, false),
                ('╰', true, false),
            ] {
                draw(c, w, h, stroke, |shape| {
                    let Shape::Arc([l, t, r, b], radius) = shape else {
                        panic!("{c} is not an arc");
                    };
                    // The visible sides lie on the lines, the others outside.
                    assert_eq!(if right { l } else { r - stroke }, x, "{c}");
                    assert_eq!(if below { t } else { b - stroke }, y, "{c}");
                    assert!(
                        if right {
                            r - radius >= w
                        } else {
                            l + radius <= 0
                        },
                        "{c}"
                    );
                    assert!(
                        if below {
                            b - radius >= h
                        } else {
                            t + radius <= 0
                        },
                        "{c}"
                    );
                });
            }
        }
    }

    #[test]
    fn blocks_fill_complementary_parts() {
        for cell in CELLS {
            for (a, b) in [
                ('▀', '▄'),
                ('▌', '▐'),
                ('▘', '▟'),
                ('▝', '▙'),
                ('▖', '▜'),
                ('▗', '▛'),
                ('▚', '▞'),
            ] {
                let (a_px, b_px) = (pixels(a, cell).concat(), pixels(b, cell).concat());
                let tiled = a_px.iter().zip(&b_px).all(|(a, b)| a != b);
                // An odd height gives both halves the middle row, never a gap.
                assert!(
                    tiled || ((a, b) == ('▀', '▄') && a_px.iter().zip(&b_px).all(|(a, b)| a | b)),
                    "{a}{b} in {cell:?}"
                );
            }
            assert!(!pixels('█', cell).concat().contains(&false));
        }
    }

    #[test]
    fn the_font_draws_the_rest() {
        for c in "┄┋╌╏╱╲╳A⠿▲ ".chars() {
            assert!(!supports(c, 8, 21, 1), "{c}");
        }
        for c in "─╿╭╰▀▟█░".chars() {
            assert!(supports(c, 8, 21, 1), "{c}");
        }
        assert!(!supports('┼', 3, 8, 1));
    }
}
