//! The complete state of a terminal in a form that can be stored or sent. A
//! copy that is restored from it and then parses the same bytes as the
//! original stays equal to it.
//!
//! Not part of it is what belongs to a viewer or to the side of the PTY: the
//! selection, the scroll position, program reports, and the recovery from
//! interrupted full-screen jobs. See [`Term::recoveries`] for the last one.

use serde::{Deserialize, Serialize};

use crate::event::EventListener;
use crate::grid::{Charsets, Cursor, Dimensions, Grid};
use crate::index::{Column, Line, Point};
use crate::term::cell::{Cell, CellExtra, Flags};
use crate::term::{Config, TabStops, Term, TermDamageState, TermMode, color};
use crate::vte::ansi::{
    CharsetIndex, Color, CursorShape, CursorStyle, KeyboardModes, Rgb, StandardCharset,
};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Style {
    fg: Color,
    bg: Color,
    flags: u32,
    extra: Option<Arc<CellExtra>>,
}

/// Text costs about a byte per cell this way, and an empty line three.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedRow {
    text: String,
    /// How many of the next cells look the same.
    styles: Vec<(u16, Style)>,
    marks: [u16; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedCursor {
    line: i32,
    column: usize,
    template: Style,
    charsets: [bool; 4],
    wraps: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedGrid {
    cursor: SavedCursor,
    saved_cursor: SavedCursor,
    limit: usize,
    /// Oldest first, with the history.
    rows: Vec<SavedRow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedStyle {
    shape: u8,
    blinking: bool,
}

/// See the documentation of this module.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    columns: usize,
    lines: usize,
    active: SavedGrid,
    inactive: SavedGrid,
    charset: u8,
    tabs: Vec<bool>,
    mode: u32,
    region: (i32, i32),
    colors: Vec<(u16, Rgb)>,
    cursor_style: Option<SavedStyle>,
    title: Option<String>,
    titles: Vec<Option<String>>,
    keyboard: Vec<u8>,
    inactive_keyboard: Vec<u8>,
    commands: (u64, u64, Option<i32>, bool),
    marks_ignored: bool,
}

struct Shape(usize, usize);

impl Dimensions for Shape {
    fn total_lines(&self) -> usize {
        self.0
    }

    fn screen_lines(&self) -> usize {
        self.0
    }

    fn columns(&self) -> usize {
        self.1
    }
}

impl Snapshot {
    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn lines(&self) -> usize {
        self.lines
    }
}

impl Style {
    fn of(cell: &Cell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags.bits().into(),
            extra: cell.extra.clone(),
        }
    }

    fn cell(&self, c: char) -> Cell {
        Cell {
            c,
            fg: self.fg,
            bg: self.bg,
            flags: Flags::from_bits_truncate(self.flags as _),
            extra: self.extra.clone(),
        }
    }
}

impl SavedCursor {
    fn of(cursor: &Cursor<Cell>) -> Self {
        let index = [
            CharsetIndex::G0,
            CharsetIndex::G1,
            CharsetIndex::G2,
            CharsetIndex::G3,
        ];
        Self {
            line: cursor.point.line.0,
            column: cursor.point.column.0,
            template: Style::of(&cursor.template),
            charsets: index.map(|i| cursor.charsets[i] != StandardCharset::Ascii),
            wraps: cursor.input_needs_wrap,
        }
    }

    fn restore(&self, lines: usize, columns: usize) -> Cursor<Cell> {
        let mut charsets = Charsets::default();
        let index = [
            CharsetIndex::G0,
            CharsetIndex::G1,
            CharsetIndex::G2,
            CharsetIndex::G3,
        ];
        for (i, special) in index.into_iter().zip(self.charsets) {
            if special {
                charsets[i] = StandardCharset::SpecialCharacterAndLineDrawing;
            }
        }
        let mut cursor = Cursor::default();
        cursor.point = Point::new(
            Line(self.line.clamp(0, lines as i32 - 1)),
            Column(self.column.min(columns - 1)),
        );
        cursor.template = self.template.cell(' ');
        cursor.charsets = charsets;
        cursor.input_needs_wrap = self.wraps;
        cursor
    }
}

impl SavedGrid {
    fn of(grid: &Grid<Cell>) -> Self {
        let blank = Cell::default();
        let row = |line: i32| {
            let row = &grid[Line(line)];
            let cells = &row[..];
            let used = cells.iter().rposition(|c| *c != blank).map_or(0, |i| i + 1);
            let mut styles: Vec<(u16, Style)> = vec![];
            for cell in &cells[..used] {
                let style = Style::of(cell);
                match styles.last_mut() {
                    Some((count, last)) if *last == style && *count < u16::MAX => *count += 1,
                    _ => styles.push((1, style)),
                }
            }
            SavedRow {
                text: cells[..used].iter().map(|cell| cell.c).collect(),
                styles,
                marks: row.marks().raw(),
            }
        };
        Self {
            cursor: SavedCursor::of(&grid.cursor),
            saved_cursor: SavedCursor::of(&grid.saved_cursor),
            limit: grid.scroll_limit(),
            rows: (grid.topmost_line().0..=grid.bottommost_line().0)
                .map(row)
                .collect(),
        }
    }

    fn restore(&self, lines: usize, columns: usize) -> Grid<Cell> {
        let history = self.rows.len().saturating_sub(lines);
        let mut grid = Grid::with_history(lines, columns, self.limit.max(history), history);
        let top = grid.topmost_line().0;
        for (i, saved) in self.rows.iter().enumerate().take(lines + history) {
            let row = &mut grid[Line(top + i as i32)];
            let mut text = saved.text.chars();
            let styles = saved.styles.iter();
            let styles =
                styles.flat_map(|(count, style)| std::iter::repeat_n(style, usize::from(*count)));
            for (column, style) in styles.enumerate().take(columns) {
                row[Column(column)] = style.cell(text.next().unwrap_or(' '));
            }
            row.marks = crate::grid::Marks::from_raw(saved.marks);
        }
        grid.cursor = self.cursor.restore(lines, columns);
        grid.saved_cursor = self.saved_cursor.restore(lines, columns);
        grid
    }
}

fn index_of(charset: CharsetIndex) -> u8 {
    charset as u8
}

fn charset_at(index: u8) -> CharsetIndex {
    match index {
        1 => CharsetIndex::G1,
        2 => CharsetIndex::G2,
        3 => CharsetIndex::G3,
        _ => CharsetIndex::G0,
    }
}

const SHAPES: [CursorShape; 5] = [
    CursorShape::Block,
    CursorShape::Underline,
    CursorShape::Beam,
    CursorShape::HollowBlock,
    CursorShape::Hidden,
];

impl<T: EventListener> Term<T> {
    /// Only complete if the parser is not in the middle of a sequence, see
    /// [`crate::vte::ansi::Processor::settled`].
    pub fn snapshot(&self) -> Snapshot {
        let colors = (0..color::COUNT)
            .filter_map(|i| self.colors[i].map(|rgb| (i as u16, rgb)))
            .collect();
        let status = self.command_status;
        Snapshot {
            columns: self.grid.columns(),
            lines: self.grid.screen_lines(),
            active: SavedGrid::of(&self.grid),
            inactive: SavedGrid::of(&self.inactive_grid),
            charset: index_of(self.active_charset),
            tabs: self.tabs.tabs.clone(),
            mode: (self.mode & !TermMode::VI).bits(),
            region: (self.scroll_region.start.0, self.scroll_region.end.0),
            colors,
            cursor_style: self.cursor_style.map(|style| SavedStyle {
                shape: SHAPES.iter().position(|s| *s == style.shape).unwrap_or(0) as u8,
                blinking: style.blinking,
            }),
            title: self.title.clone(),
            titles: self.title_stack.clone(),
            keyboard: self.keyboard_mode_stack.iter().map(|m| m.bits()).collect(),
            inactive_keyboard: self
                .inactive_keyboard_mode_stack
                .iter()
                .map(|m| m.bits())
                .collect(),
            commands: (
                status.started,
                status.finished,
                status.exit_code,
                status.running,
            ),
            marks_ignored: self.command_marks_ignored,
        }
    }

    /// Sizes that no terminal has are corrected, so a damaged snapshot shows
    /// nonsense at worst.
    pub fn restore(config: Config, snapshot: &Snapshot, event_proxy: T) -> Self {
        let columns = snapshot.columns.clamp(super::MIN_COLUMNS, 10_000);
        let lines = snapshot.lines.clamp(super::MIN_SCREEN_LINES, 10_000);
        let mut term = Term::new(config, &Shape(lines, columns), event_proxy);
        term.grid = snapshot.active.restore(lines, columns);
        term.inactive_grid = snapshot.inactive.restore(lines, columns);
        term.active_charset = charset_at(snapshot.charset);
        term.tabs = TabStops::new(columns);
        for (stop, saved) in term.tabs.tabs.iter_mut().zip(&snapshot.tabs) {
            *stop = *saved;
        }
        term.mode = TermMode::from_bits_truncate(snapshot.mode);
        let start = snapshot.region.0.clamp(0, lines as i32 - 1);
        let end = snapshot.region.1.clamp(start + 1, lines as i32);
        term.scroll_region = Line(start)..Line(end);
        for (i, rgb) in &snapshot.colors {
            if usize::from(*i) < color::COUNT {
                term.colors[usize::from(*i)] = Some(*rgb);
            }
        }
        term.cursor_style = snapshot.cursor_style.as_ref().map(|style| CursorStyle {
            shape: SHAPES[usize::from(style.shape).min(SHAPES.len() - 1)],
            blinking: style.blinking,
        });
        term.title.clone_from(&snapshot.title);
        term.title_stack.clone_from(&snapshot.titles);
        let modes = |bits: &[u8]| {
            let modes = bits.iter().map(|b| KeyboardModes::from_bits_truncate(*b));
            modes.collect()
        };
        term.keyboard_mode_stack = modes(&snapshot.keyboard);
        term.inactive_keyboard_mode_stack = modes(&snapshot.inactive_keyboard);
        let (started, finished, exit_code, running) = snapshot.commands;
        term.command_status = super::CommandStatus {
            started,
            finished,
            exit_code,
            running,
        };
        term.command_marks_ignored = snapshot.marks_ignored;
        term.damage = TermDamageState::new(columns, lines);
        term
    }
}
