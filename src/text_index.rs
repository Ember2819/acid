//! Text search and link detection over the terminal grid.
//!
//! [`TextIndex::capture`] copies the grid's text while the caller holds the
//! terminal lock. The result is owned and `Send`: search it on a background
//! thread. Points use Alacritty's coordinates at capture time, so call
//! [`Hit::resolve`] before jumping to a hit in a terminal that may have
//! printed more since. Nothing here opens links or touches the network.
use std::{collections::VecDeque, net::Ipv6Addr, ops::Range};

use alacritty_terminal::{
    grid::{Dimensions, Grid},
    index::{Column, Line, Point},
    term::{
        cell::{Cell, Flags},
        search::Match,
    },
};
use regex::{Regex, RegexBuilder};

const SNIPPET_LEAD: usize = 40;
const SNIPPET_CHARS: usize = 160;
/// Longest link accepted, in bytes, and farthest walk from the pointer, in cells.
const MAX_URL: usize = 8192;
const SPACERS: Flags = Flags::WIDE_CHAR_SPACER.union(Flags::LEADING_WIDE_CHAR_SPACER);
const SPECIAL: Flags = SPACERS.union(Flags::WIDE_CHAR).union(Flags::HIDDEN);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    Literal,
    Regex,
}

/// A compiled smartcase pattern: case-insensitive until it has a capital.
#[derive(Clone, Debug)]
pub struct Query {
    regex: Option<Regex>,
    /// Literals cannot cross a line, so they can scan the whole text at once.
    literal: bool,
}

impl Query {
    /// An empty pattern is valid and matches nothing. The error is a single
    /// line, ready to show under the search field.
    pub fn new(pattern: &str, syntax: Syntax) -> Result<Self, String> {
        let literal = syntax == Syntax::Literal;
        // The index leaves out invisible characters, so a pasted query must too.
        let pattern: String = pattern
            .chars()
            .filter(|&c| !ignorable(c) && !(literal && c.is_control() && c != '\t'))
            .collect();
        if pattern.is_empty() {
            return Ok(Self {
                regex: None,
                literal,
            });
        }
        let (source, sensitive) = if literal {
            // A copied tab is a run of blank cells on screen.
            let source = regex::escape(&pattern).replace('\t', " +");
            (source, pattern.chars().any(char::is_uppercase))
        } else {
            let sensitive = has_capital(&pattern);
            (pattern, sensitive)
        };
        let regex = RegexBuilder::new(&source)
            .case_insensitive(!sensitive)
            .build()
            .map_err(|e| describe(&e))?;
        Ok(Self {
            regex: Some(regex),
            literal,
        })
    }
}

fn describe(error: &regex::Error) -> String {
    if let regex::Error::CompiledTooBig(_) = error {
        return "This pattern is too large".into();
    }
    // Syntax errors are a multi-line diagram that ends in "error: reason".
    let text = error.to_string();
    let reason = text
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("error: "))
        .or_else(|| text.lines().next())
        .unwrap_or("unknown error");
    format!("Invalid pattern: {reason}")
}

/// Whether a regex has a capital meant as text, unlike those in `\S`, `\p{Lu}`,
/// `\x4F`, `(?P<Name>` or `(?U)`.
fn has_capital(pattern: &str) -> bool {
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if c == '\\' {
            let Some(escape) = rest.chars().next() else {
                break;
            };
            rest = &rest[escape.len_utf8()..];
            let digits = match escape {
                'p' | 'P' => 1,
                'x' => 2,
                'u' => 4,
                'U' => 8,
                _ => continue,
            };
            rest = match rest.strip_prefix('{') {
                Some(body) => body.split_once('}').map_or("", |(_, tail)| tail),
                None => rest
                    .char_indices()
                    .nth(digits)
                    .map_or("", |(i, _)| &rest[i..]),
            };
        } else if c == '(' && rest.starts_with('?') {
            let end = if rest.starts_with("?<") || rest.starts_with("?P<") {
                rest.find('>')
            } else {
                rest.find([':', ')'])
            };
            rest = end.map_or("", |i| &rest[i..]);
        } else if c.is_uppercase() {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// First and last cell, inclusive. The end covers both halves of a wide glyph.
    pub start: Point,
    pub end: Point,
    /// One line of surrounding text. `highlight` is the match's byte range in it.
    pub snippet: String,
    pub highlight: Range<usize>,
    // Keep only the matched text, not an entire scrollback per result set.
    matched: Box<str>,
    offset: usize,
    columns: usize,
    history: usize,
}

impl Hit {
    pub fn line_shift(&self, history: usize) -> i32 {
        history as i32 - self.history as i32
    }

    /// Finds a hit in the live grid after more output may have moved it. Call
    /// with the terminal lock held. `None` means the text is gone, was edited,
    /// reflowed, or moved while the scrollback was full: capture and search again.
    pub fn resolve(&self, grid: &Grid<Cell>) -> Option<Match> {
        if grid.columns() != self.columns {
            return None;
        }
        let offset = self.offset;
        let matched = self.matched.as_ref();
        let growth = self.line_shift(grid.history_size());
        [growth, 0].into_iter().find_map(|shift| {
            let start = Point::new(self.start.line - shift, self.start.column);
            let end = Point::new(self.end.line - shift, self.end.column);
            if start.line < grid.topmost_line() || end.line > grid.bottommost_line() {
                return None;
            }
            let live = TextIndex::capture_lines(grid, start.line, end.line);
            let bytes = offset..offset + matched.len();
            let same = live.text.get(bytes.clone()) == Some(matched)
                && live.start(bytes.start) == start
                && live.end(bytes.end) == end;
            same.then_some(start..=end)
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hits {
    /// Top to bottom. When there are too many, these are the newest.
    pub list: Vec<Hit>,
    /// Every match in the terminal, including those left out of `list`.
    pub total: usize,
}

impl Hits {
    /// The hits that touch an inclusive range of lines, for painting a viewport.
    pub fn within(&self, top: Line, bottom: Line) -> &[Hit] {
        let from = self.list.partition_point(|h| h.end.line < top);
        let to = self.list.partition_point(|h| h.start.line <= bottom);
        &self.list[from..to.max(from)]
    }
}

/// One grid row's place in the text.
#[derive(Clone, Debug)]
struct Row {
    start: usize,
    run: usize,
}

/// Consecutive characters with equal byte length and cell width. A row without
/// runs has one byte per column, which covers ordinary ASCII output.
#[derive(Clone, Copy, Debug)]
struct Run {
    byte: u32,
    column: u32,
    len: u8,
    width: u8,
}

#[derive(Clone, Debug)]
pub struct TextIndex {
    /// Lines are separated by '\n'. Soft-wrapped rows are joined directly.
    text: String,
    rows: Vec<Row>,
    runs: Vec<Run>,
    top: Line,
    columns: usize,
    history: usize,
}

impl TextIndex {
    /// Copies history and screen. Call with the terminal lock held, then drop
    /// the lock before searching.
    pub fn capture(grid: &Grid<Cell>) -> Self {
        Self::capture_lines(grid, grid.topmost_line(), grid.bottommost_line())
    }

    fn capture_lines(grid: &Grid<Cell>, top: Line, bottom: Line) -> Self {
        let count = (bottom.0 - top.0 + 1).max(0) as usize;
        let mut text = Vec::with_capacity(count * 32);
        let mut rows = Vec::with_capacity(count);
        let mut runs = Vec::new();
        for line in top.0..=bottom.0 {
            rows.push(Row {
                start: text.len(),
                run: runs.len(),
            });
            let cells = &grid[Line(line)][..];
            let wrapped = wraps(cells);
            push_row(cells, wrapped, &mut text, &mut runs);
            if !wrapped && line < bottom.0 {
                text.push(b'\n');
            }
        }
        Self {
            text: String::from_utf8(text).expect("rows are encoded from chars"),
            rows,
            runs,
            top,
            columns: grid.columns(),
            history: grid.history_size(),
        }
    }

    /// Finds every match but keeps only the newest `limit`.
    #[cfg(test)]
    pub fn search(&self, query: &Query, limit: usize) -> Hits {
        self.search_until(query, limit, || false)
            .unwrap_or_default()
    }

    /// Like `search`, but gives up with `None` once `cancelled` returns true.
    pub fn search_until(
        &self,
        query: &Query,
        limit: usize,
        cancelled: impl Fn() -> bool,
    ) -> Option<Hits> {
        let Some(regex) = &query.regex else {
            return Some(Hits::default());
        };
        let mut kept = VecDeque::new();
        let mut total = 0;
        // Anchors and classes such as \s or [^x] must stay within one line, so
        // regexes see one line at a time.
        let mut scan = |base: usize, text: &str| {
            for m in regex.find_iter(text) {
                if cancelled() {
                    return false;
                }
                if m.is_empty() {
                    continue;
                }
                total += 1;
                if limit > 0 {
                    if kept.len() == limit {
                        kept.pop_front();
                    }
                    kept.push_back(base + m.start()..base + m.end());
                }
            }
            !cancelled()
        };
        if query.literal {
            if !scan(0, &self.text) {
                return None;
            }
        } else {
            let mut base = 0;
            for line in self.text.split('\n') {
                if !scan(base, line) {
                    return None;
                }
                base += line.len() + 1;
            }
        }
        let list = kept.into_iter().map(|bytes| self.hit(bytes)).collect();
        Some(Hits { list, total })
    }

    fn hit(&self, bytes: Range<usize>) -> Hit {
        let (snippet, highlight) = self.snippet(&bytes);
        Hit {
            start: self.start(bytes.start),
            end: self.end(bytes.end),
            snippet,
            highlight,
            offset: self.runs_to(bytes.start).1,
            columns: self.columns,
            history: self.history,
            matched: self.text[bytes].into(),
        }
    }

    /// The runs of the row that holds a byte, up to that byte.
    fn runs_to(&self, byte: usize) -> (usize, usize, &[Run]) {
        let row = self.rows.partition_point(|r| r.start <= byte) - 1;
        let Row { start, run } = self.rows[row];
        let end = self.rows.get(row + 1).map_or(self.runs.len(), |r| r.run);
        let runs = &self.runs[run..end];
        let offset = byte - start;
        let count = runs.partition_point(|r| r.byte as usize <= offset);
        (row, offset, &runs[..count])
    }

    fn start(&self, byte: usize) -> Point {
        let (row, offset, runs) = self.runs_to(byte);
        let column = runs.last().map_or(offset, |r| {
            r.column as usize + (offset - r.byte as usize) / r.len as usize * r.width as usize
        });
        Point::new(self.top + row, Column(column))
    }

    /// The last cell of the character that ends at `byte`.
    fn end(&self, byte: usize) -> Point {
        let last = self.text[..byte]
            .chars()
            .next_back()
            .map_or(0, char::len_utf8);
        let mut point = self.start(byte - last);
        // Combining marks take the width of the glyph they sit on.
        let (_, _, runs) = self.runs_to(byte - last);
        let width = runs.iter().rev().map(|r| r.width).find(|w| *w > 0);
        point.column += width.unwrap_or(1) as usize - 1;
        point
    }

    fn snippet(&self, bytes: &Range<usize>) -> (String, Range<usize>) {
        let mut from = bytes.start;
        let mut cut = false;
        for (n, (i, c)) in self.text[..from].char_indices().rev().enumerate() {
            if c == '\n' {
                break;
            }
            if n == SNIPPET_LEAD {
                cut = true;
                break;
            }
            from = i;
        }
        let lead = &self.text[from..bytes.start];
        from += lead.len() - lead.trim_start().len();

        let mut to = from;
        let mut more = false;
        for (n, c) in self.text[from..].chars().enumerate() {
            if c == '\n' {
                break;
            }
            if n == SNIPPET_CHARS {
                more = true;
                break;
            }
            to += c.len_utf8();
        }
        let mut text = String::from(if cut { "…" } else { "" });
        let shift = text.len();
        text.push_str(&self.text[from..to]);
        if more {
            text.push('…');
        }
        let highlight = shift + bytes.start - from..shift + bytes.end.min(to) - from;
        (text, highlight)
    }
}

/// Splits an inclusive cell range into column ranges per row, for highlights
/// and underlines.
pub fn row_spans(
    start: Point,
    end: Point,
    columns: usize,
) -> impl Iterator<Item = (Line, Range<usize>)> {
    (start.line.0..=end.line.0).map(move |line| {
        let from = if start.line == line {
            start.column.0
        } else {
            0
        };
        let to = if end.line == line {
            end.column.0 + 1
        } else {
            columns
        };
        (Line(line), from..to.min(columns))
    })
}

fn wraps(cells: &[Cell]) -> bool {
    cells
        .last()
        .is_some_and(|c| c.flags.contains(Flags::WRAPLINE))
}

/// Whether a glyph covers two cells. A resize or an insert can leave half of one
/// at the edge, so the flag alone is not enough.
fn wide(row: &[Cell], column: usize) -> bool {
    row[column].flags.contains(Flags::WIDE_CHAR)
        && row
            .get(column + 1)
            .is_some_and(|c| c.flags.contains(Flags::WIDE_CHAR_SPACER))
}

fn plain_cell(cell: &Cell) -> bool {
    matches!(cell.c, ' '..='~') && cell.extra.is_none() && !cell.flags.intersects(SPECIAL)
}

fn push_row(row: &[Cell], wrapped: bool, text: &mut Vec<u8>, runs: &mut Vec<Run>) {
    let used = if wrapped {
        row.len()
    } else {
        row.iter().rposition(|c| !blank(c)).map_or(0, |i| i + 1)
    };
    let cells = &row[..used];
    let plain = cells.iter().position(|c| !plain_cell(c)).unwrap_or(used);
    let start = text.len();
    text.extend(cells[..plain].iter().map(|c| c.c as u8));

    // What the previous character predicts about the next one.
    let mut shape = (1, 1);
    let mut next = plain;
    let mut push = |c: char, column: usize, width: u8| {
        let len = c.len_utf8() as u8;
        if shape != (len, width) || next != column {
            shape = (len, width);
            runs.push(Run {
                byte: (text.len() - start) as u32,
                column: column as u32,
                len,
                width,
            });
        }
        next = column + width as usize;
        if len == 1 {
            text.push(c as u8);
        } else {
            text.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    };
    for (column, cell) in cells.iter().enumerate().skip(plain) {
        if cell.flags.intersects(SPACERS) {
            continue;
        }
        if plain_cell(cell) {
            push(cell.c, column, 1);
            continue;
        }
        let hidden = cell.flags.contains(Flags::HIDDEN);
        let c = if hidden || cell.c.is_control() || ignorable(cell.c) {
            ' '
        } else {
            cell.c
        };
        push(c, column, 1 + wide(row, column) as u8);
        for &mark in cell.zerowidth().filter(|_| !hidden).unwrap_or_default() {
            if !ignorable(mark) {
                push(mark, column, 0);
            }
        }
    }
}

fn blank(cell: &Cell) -> bool {
    matches!(cell.c, ' ' | '\t') && cell.zerowidth().is_none_or(<[char]>::is_empty)
        || cell.flags.contains(Flags::HIDDEN)
}

/// Invisible characters: joiners, variation selectors and bidi controls. The
/// user cannot see them, so they must neither break a search nor disguise a link.
fn ignorable(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
        | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{e0000}'..='\u{e0fff}')
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Always http or https with a host. Program output chose it, so show it to
    /// the user and pass it to an opener as one argument, never through a shell.
    pub url: String,
    /// First and last cell to underline, inclusive.
    pub start: Point,
    pub end: Point,
}

/// The link under a cell of a viewport, all zero-based: `Line(0)` in the result
/// is the first row of `cells`. A bare URL that continues below the viewport is
/// not reported, since its end is unknown.
pub fn link_at(cells: &[Cell], cols: usize, row: usize, col: usize) -> Option<Link> {
    if cols == 0 || col >= cols || row >= cells.len() / cols {
        return None;
    }
    let rows = |line: Line| {
        let start = usize::try_from(line.0).ok()? * cols;
        cells.get(start..start + cols)
    };
    Rows(rows).link(Point::new(Line(row as i32), Column(col)))
}

/// The link under a point of the live grid. Unlike `link_at` it sees URLs that
/// start or end outside the viewport, so prefer it for the click itself.
pub fn link_in_grid(grid: &Grid<Cell>, point: Point) -> Option<Link> {
    let lines = grid.topmost_line()..=grid.bottommost_line();
    if !lines.contains(&point.line) || point.column >= grid.columns() {
        return None;
    }
    Rows(|line: Line| lines.contains(&line).then(|| &grid[line][..])).link(point)
}

/// Rows of cells by line, `None` outside the available area.
struct Rows<F>(F);

impl<'a, F: Fn(Line) -> Option<&'a [Cell]>> Rows<F> {
    fn cell(&self, p: Point) -> Option<&'a Cell> {
        (self.0)(p.line)?.get(p.column.0)
    }

    fn before(&self, p: Point) -> Option<Point> {
        if p.column > 0 {
            return Some(Point::new(p.line, p.column - 1));
        }
        let row = (self.0)(p.line - 1).filter(|r| wraps(r))?;
        Some(Point::new(p.line - 1, Column(row.len() - 1)))
    }

    fn after(&self, p: Point) -> Option<Point> {
        let row = (self.0)(p.line)?;
        if p.column + 1 < row.len() {
            return Some(Point::new(p.line, p.column + 1));
        }
        wraps(row).then(|| Point::new(p.line + 1, Column(0)))
    }

    /// The last accepted cell in one direction. The flag is set if the text may
    /// go on past the available area or the length limit.
    fn extend(
        &self,
        from: Point,
        step: impl Fn(Point) -> Option<Point>,
        accept: impl Fn(&Cell) -> bool,
    ) -> (Point, bool) {
        let (mut last, mut at) = (from, from);
        for _ in 0..MAX_URL {
            let Some(next) = step(at) else {
                return (last, false);
            };
            let Some(cell) = self.cell(next) else {
                return (last, true);
            };
            // Reflow adds plain spacers before a wide glyph that did not fit.
            if !cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                if !accept(cell) {
                    return (last, false);
                }
                last = next;
            }
            at = next;
        }
        (last, true)
    }

    fn link(&self, mut at: Point) -> Option<Link> {
        if self.cell(at)?.flags.contains(Flags::WIDE_CHAR_SPACER) {
            at.column = Column(at.column.0.checked_sub(1)?);
            if !wide((self.0)(at.line)?, at.column.0) {
                return None;
            }
        }
        let cell = self.cell(at)?;
        if cell.flags.contains(Flags::HIDDEN) {
            return None;
        }
        if let Some(link) = cell.hyperlink() {
            // Never fall back to the visible text: it may name another site.
            if !valid_url(link.uri()) {
                return None;
            }
            let same = |c: &Cell| c.hyperlink().as_ref() == Some(&link);
            return Some(Link {
                url: link.uri().into(),
                start: self.extend(at, |p| self.before(p), same).0,
                end: self.extend(at, |p| self.after(p), same).0,
            });
        }
        self.bare_link(at)
    }

    fn bare_link(&self, at: Point) -> Option<Link> {
        let accept = |c: &Cell| {
            !c.flags.contains(Flags::HIDDEN)
                && c.hyperlink().is_none()
                && (c.flags.contains(Flags::WIDE_CHAR_SPACER) || url_char(c.c))
        };
        if !accept(self.cell(at)?) {
            return None;
        }
        let (first, endless) = self.extend(at, |p| self.before(p), accept);
        if endless {
            return None;
        }
        let (last, open) = self.extend(at, |p| self.after(p), accept);

        // The unbroken text around the pointer, with the cell of each character.
        let mut chars = Vec::new();
        let mut p = first;
        loop {
            let cell = self.cell(p)?;
            if !cell.flags.intersects(SPACERS) {
                chars.push((cell.c, p));
                chars.extend(cell.zerowidth().unwrap_or_default().iter().map(|&c| (c, p)));
            }
            if p == last {
                break;
            }
            p = self.after(p)?;
        }

        let mut i = 0;
        while i < chars.len() {
            let inside_word = i > 0 && chars[i - 1].0.is_ascii_alphanumeric();
            if inside_word || !starts_url(&chars[i..]) {
                i += 1;
                continue;
            }
            let (end, stop) = url_end(&chars, i);
            if chars[i].1 <= at && end > i && at <= chars[end - 1].1 {
                if open && stop == chars.len() {
                    return None;
                }
                let url: String = chars[i..end].iter().map(|(c, _)| c).collect();
                let mut end = chars[end - 1].1;
                end.column += wide((self.0)(end.line)?, end.column.0) as usize;
                return valid_url(&url).then_some(Link {
                    url,
                    start: chars[i].1,
                    end,
                });
            }
            i = stop.max(i + 1);
        }
        None
    }
}

fn starts_url(chars: &[(char, Point)]) -> bool {
    ["https://", "http://"].iter().any(|scheme| {
        chars.len() >= scheme.len()
            && scheme
                .chars()
                .zip(chars)
                .all(|(s, (c, _))| c.eq_ignore_ascii_case(&s))
    })
}

/// Where the URL that starts at `start` ends, without and with the punctuation
/// that follows it in prose, quotes, Markdown or code.
fn url_end(chars: &[(char, Point)], start: usize) -> (usize, usize) {
    let quoted = start > 0 && chars[start - 1].0 == '\'';
    let (mut round, mut square) = (0, 0);
    let mut stop = start;
    while stop < chars.len() {
        match chars[stop].0 {
            '(' => round += 1,
            '[' => square += 1,
            ')' if round == 0 => break,
            ']' if square == 0 => break,
            ')' => round -= 1,
            ']' => square -= 1,
            '\'' if quoted => break,
            ',' | ';' if starts_url(&chars[stop + 1..]) => break,
            _ => {}
        }
        stop += 1;
    }
    let trailing = |c: char| ".,;:!?'*([".contains(c) || ignorable(c);
    let end = chars[start..stop]
        .iter()
        .rposition(|(c, _)| !trailing(*c))
        .map_or(start, |i| start + i + 1);
    (end, stop)
}

/// Characters that may appear in a bare URL. Borders, icons, CJK punctuation
/// and smart quotes next to a URL are not part of it.
fn url_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || "-._~:/?#[]@!$&'()*+,;=%".contains(c)
        || !c.is_ascii() && c.is_alphanumeric()
}

fn valid_url(url: &str) -> bool {
    let forbidden =
        |c: char| c.is_control() || c.is_whitespace() || ignorable(c) || "\"<>\\`".contains(c);
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if url.len() > MAX_URL
        || url.contains(forbidden)
        || !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
    {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let port = if let Some(v6) = host.strip_prefix('[') {
        let Some((address, tail)) = v6.split_once(']') else {
            return false;
        };
        if address.parse::<Ipv6Addr>().is_err() || !(tail.is_empty() || tail.starts_with(':')) {
            return false;
        }
        tail.trim_start_matches(':')
    } else {
        let (name, port) = host.split_once(':').unwrap_or((host, ""));
        if !name.contains(char::is_alphanumeric) || name.contains(['[', ']']) {
            return false;
        }
        port
    };
    port.is_empty() || port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        Term,
        event::VoidListener,
        index::Direction,
        term::{
            Config,
            search::{RegexIter, RegexSearch},
            test::TermSize,
        },
        vte::ansi::Processor,
    };

    fn sized(columns: usize, rows: usize, history: usize) -> Term<VoidListener> {
        let config = Config {
            scrolling_history: history,
            ..Config::default()
        };
        Term::new(config, &TermSize::new(columns, rows), VoidListener)
    }

    fn feed(term: &mut Term<VoidListener>, bytes: &str) {
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(term, bytes.as_bytes());
    }

    fn term(columns: usize, rows: usize, bytes: &str) -> Term<VoidListener> {
        let mut term = sized(columns, rows, 1000);
        feed(&mut term, bytes);
        term
    }

    fn search(term: &Term<VoidListener>, pattern: &str, syntax: Syntax) -> Hits {
        TextIndex::capture(term.grid()).search(&Query::new(pattern, syntax).unwrap(), 1000)
    }

    fn literal(term: &Term<VoidListener>, pattern: &str) -> Vec<(i32, usize, i32, usize)> {
        spots(&search(term, pattern, Syntax::Literal))
    }

    fn regex(term: &Term<VoidListener>, pattern: &str) -> Vec<(i32, usize, i32, usize)> {
        spots(&search(term, pattern, Syntax::Regex))
    }

    fn spots(hits: &Hits) -> Vec<(i32, usize, i32, usize)> {
        assert_eq!(hits.total, hits.list.len());
        let spot = |h: &Hit| {
            (
                h.start.line.0,
                h.start.column.0,
                h.end.line.0,
                h.end.column.0,
            )
        };
        hits.list.iter().map(spot).collect()
    }

    fn viewport(term: &Term<VoidListener>) -> Vec<Cell> {
        term.grid().display_iter().map(|i| i.cell.clone()).collect()
    }

    fn link(term: &Term<VoidListener>, row: usize, col: usize) -> Option<Link> {
        let found = link_at(&viewport(term), term.columns(), row, col);
        if term.grid().display_offset() == 0 && found.is_some() {
            let point = Point::new(Line(row as i32), Column(col));
            assert_eq!(link_in_grid(term.grid(), point), found);
        }
        found
    }

    /// The link at the first occurrence of `needle` in a wide one-row terminal.
    fn url(text: &str, needle: &str) -> Option<String> {
        let term = term(300, 2, text);
        let at = search(&term, needle, Syntax::Literal).list[0].start;
        link(&term, at.line.0 as usize, at.column.0).map(|l| l.url)
    }

    #[test]
    fn index_is_owned_and_send() {
        fn check<T: Send + Sync + 'static>() {}
        check::<TextIndex>();
        check::<Query>();
        check::<Hits>();
    }

    #[test]
    fn ascii_rows_need_no_position_data() {
        let t = term(20, 3, "one\r\n\x1b[31mtwo\x1b[0m three\r\nfour");
        let index = TextIndex::capture(t.grid());
        assert_eq!(index.text, "one\ntwo three\nfour");
        assert!(index.runs.is_empty());
        assert_eq!(literal(&t, "three"), [(1, 4, 1, 8)]);
        // Uniform wide or box-drawing rows need one run, not one per glyph.
        let t = term(40, 3, "────────────\r\n漢字漢字漢字");
        assert_eq!(TextIndex::capture(t.grid()).runs.len(), 2);
    }

    #[test]
    fn scrollback_uses_negative_lines() {
        let t = term(20, 3, "zero\r\none\r\ntwo\r\nthree\r\nfour");
        assert_eq!(literal(&t, "zero"), [(-2, 0, -2, 3)]);
        assert_eq!(literal(&t, "four"), [(2, 0, 2, 3)]);
        assert_eq!(literal(&t, "o").len(), 4);
        let hits = search(&t, "o", Syntax::Literal);
        assert_eq!(hits.within(Line(-2), Line(-1)).len(), 2);
        assert_eq!(hits.within(Line(1), Line(1)).len(), 0);
        assert_eq!(hits.within(Line(2), Line(9)).len(), 1);
        assert_eq!(hits.within(Line(5), Line(-5)).len(), 0);
    }

    #[test]
    fn full_scrollback_keeps_valid_bounds() {
        let mut t = sized(10, 3, 5);
        for i in 0..40 {
            feed(&mut t, &format!("row {i}\r\n"));
        }
        let hits = search(&t, "row", Syntax::Literal);
        assert_eq!(hits.list[0].start.line, t.grid().topmost_line());
        assert_eq!(hits.list[0].snippet, "row 33");
        assert_eq!(hits.total, 7);
    }

    #[test]
    fn soft_wraps_join_and_hard_breaks_do_not() {
        let t = term(5, 4, "abcdefgh\r\nxyz");
        assert_eq!(literal(&t, "defg"), [(0, 3, 1, 1)]);
        assert_eq!(literal(&t, "hxyz"), []);
        assert_eq!(regex(&t, r"h\s*xyz"), []);
        assert_eq!(regex(&t, r"[^q]+"), [(0, 0, 1, 2), (2, 0, 2, 2)]);
        assert_eq!(regex(&t, "^[a-z]"), [(0, 0, 0, 0), (2, 0, 2, 0)]);
        assert_eq!(regex(&t, "[a-z]$"), [(1, 2, 1, 2), (2, 2, 2, 2)]);
        // Exactly full, then a newline: no wrap.
        let t = term(5, 4, "abcde\r\nfgh");
        assert_eq!(literal(&t, "ef"), []);
        // Blanks at a wrap are part of the line.
        let t = term(5, 4, "abc  def");
        assert_eq!(literal(&t, "c  d"), [(0, 2, 1, 0)]);
    }

    #[test]
    fn wide_glyphs_cover_both_cells() {
        let t = term(10, 3, "a漢b字");
        assert_eq!(literal(&t, "漢"), [(0, 1, 0, 2)]);
        assert_eq!(literal(&t, "b"), [(0, 3, 0, 3)]);
        assert_eq!(literal(&t, "漢b字"), [(0, 1, 0, 5)]);
        // The glyph does not fit in the last column and moves to the next row.
        let t = term(4, 3, "abc漢d");
        assert_eq!(literal(&t, "c漢d"), [(0, 2, 1, 2)]);
        assert_eq!(literal(&t, "漢"), [(1, 0, 1, 1)]);
        assert_eq!(literal(&t, "c 漢"), []);
        // Without reflow, a resize can cut a glyph in half at the edge.
        let mut t = term(4, 2, "\x1b[?1049hab漢");
        t.resize(TermSize::new(3, 2));
        assert!(
            t.grid()[Line(0)][Column(2)]
                .flags
                .contains(Flags::WIDE_CHAR)
        );
        assert_eq!(literal(&t, "漢"), [(0, 2, 0, 2)]);
        // Overwriting half of a wide glyph clears the other half.
        let t = term(10, 2, "漢字x\x1b[1;2HZ");
        assert_eq!(literal(&t, " Z字x"), [(0, 0, 0, 4)]);
    }

    #[test]
    fn combining_marks_stay_on_their_cell() {
        let t = term(20, 2, "cafe\u{301} au\u{308}\u{301}x 漢\u{301}y");
        assert_eq!(literal(&t, "e\u{301}"), [(0, 3, 0, 3)]);
        assert_eq!(literal(&t, "\u{301} a"), [(0, 3, 0, 5)]);
        assert_eq!(literal(&t, "u\u{308}\u{301}"), [(0, 6, 0, 6)]);
        assert_eq!(literal(&t, "x"), [(0, 7, 0, 7)]);
        assert_eq!(literal(&t, "漢\u{301}"), [(0, 9, 0, 10)]);
        assert_eq!(literal(&t, "y"), [(0, 11, 0, 11)]);
    }

    #[test]
    fn invisible_characters_do_not_break_matches() {
        let t = term(30, 2, "\u{26a0}\u{fe0f} care ze\u{200b}ro");
        assert_eq!(literal(&t, "\u{26a0} care").len(), 1);
        assert_eq!(literal(&t, "\u{26a0}\u{fe0f} care").len(), 1);
        assert_eq!(literal(&t, "zero").len(), 1);
        assert_eq!(literal(&t, "\u{200b}"), []);
    }

    #[test]
    fn tabs_and_concealed_text_are_blank() {
        let t = term(40, 2, "a\tb \x1b[8msecret\x1b[0m end");
        assert_eq!(literal(&t, "a       b"), [(0, 0, 0, 8)]);
        assert_eq!(literal(&t, "a\tb"), [(0, 0, 0, 8)]);
        assert_eq!(literal(&t, "secret"), []);
        let hits = search(&t, "end", Syntax::Literal);
        assert!(!hits.list[0].snippet.contains("secret"));
        assert_eq!(hits.list[0].start.column, 17);
    }

    #[test]
    fn smartcase() {
        let t = term(40, 2, "Error error ERROR Straße ÉCOLE");
        assert_eq!(literal(&t, "error").len(), 3);
        assert_eq!(literal(&t, "Error").len(), 1);
        assert_eq!(literal(&t, "école").len(), 1);
        assert_eq!(literal(&t, "École").len(), 0);
        assert_eq!(regex(&t, r"\berror\b").len(), 3);
        assert_eq!(regex(&t, r"E\w+").len(), 2);
        assert_eq!(regex(&t, r"(?i)Error").len(), 3);
        for lower in [
            r"\S\W\D",
            r"\p{Lu}\pL\P{Greek}x",
            r"\x4F\x{4F}\u004F\U0000004F",
            "(?P<Name>x)(?<Other>y)",
            "(?U:a)",
            r"\\s",
            r"a\",
            "(?",
        ] {
            assert!(!has_capital(lower), "{lower}");
        }
        for upper in [r"\\S", r"\SX", "[A-Z]", "(?P<n>X)", r"\x4FA", "(?s)É"] {
            assert!(has_capital(upper), "{upper}");
        }
    }

    #[test]
    fn literals_are_not_patterns() {
        let t = term(40, 2, r"a.b axb [x]* (y) \d $5");
        for text in ["a.b", "[x]*", "(y)", r"\d", "$5"] {
            assert_eq!(literal(&t, text).len(), 1, "{text}");
        }
        assert_eq!(regex(&t, "a.b").len(), 2);
        // A pasted line keeps its text but not its line break.
        assert_eq!(literal(&t, "axb\n").len(), 1);
    }

    #[test]
    fn bad_patterns_explain_themselves() {
        let error = |p: &str| Query::new(p, Syntax::Regex).unwrap_err();
        assert_eq!(error("(foo"), "Invalid pattern: unclosed group");
        assert_eq!(
            error("*a"),
            "Invalid pattern: repetition operator missing expression"
        );
        assert!(error("(?=x)").contains("look-ahead"));
        assert_eq!(error(r"\w{900}{900}"), "This pattern is too large");
        for p in ["(foo", "[z-a]", r"\", "a{2,1}", r"\p{Nope}", "(?x)\n(\n["] {
            let e = error(p);
            assert!(
                e.starts_with("Invalid pattern: ") && !e.contains('\n'),
                "{e}"
            );
        }
        assert!(Query::new("(foo", Syntax::Literal).is_ok());
    }

    #[test]
    fn empty_queries_and_zero_width_matches_are_skipped() {
        let t = term(20, 3, "aaxx\r\n\r\nx");
        assert_eq!(literal(&t, ""), []);
        assert_eq!(regex(&t, ""), []);
        assert_eq!(regex(&t, r"^|$|\b"), []);
        assert_eq!(regex(&t, "x*"), [(0, 2, 0, 3), (2, 0, 2, 0)]);
        let blank = sized(10, 3, 0);
        assert_eq!(regex(&blank, ".*"), []);
    }

    #[test]
    fn limit_keeps_the_newest_and_counts_all() {
        let mut t = sized(20, 3, 100);
        for i in 0..50 {
            feed(&mut t, &format!("hit {i}\r\n"));
        }
        let index = TextIndex::capture(t.grid());
        for syntax in [Syntax::Literal, Syntax::Regex] {
            let query = Query::new("hit", syntax).unwrap();
            let hits = index.search(&query, 2);
            assert_eq!(hits.total, 50);
            let snippets: Vec<_> = hits.list.iter().map(|h| &*h.snippet).collect();
            assert_eq!(snippets, ["hit 48", "hit 49"]);
            assert_eq!(index.search(&query, 0).total, 50);
            assert!(index.search(&query, 0).list.is_empty());
            assert_eq!(index.search_until(&query, 9, || true), None);
        }
    }

    #[test]
    fn snippets_are_short_and_highlight_the_match() {
        let marked = |h: &Hit| h.snippet[h.highlight.clone()].to_string();
        let t = term(30, 3, "   é indented Needle here   \r\nnext");
        let hit = &search(&t, "needle", Syntax::Literal).list[0];
        assert_eq!(hit.snippet, "é indented Needle here");
        assert_eq!(marked(hit), "Needle");

        let long = format!("{}needle{}", "é".repeat(300), "漢".repeat(300));
        let t = term(30, 3, &long);
        let hit = &search(&t, "needle", Syntax::Literal).list[0];
        assert!(hit.snippet.starts_with('…') && hit.snippet.ends_with('…'));
        assert_eq!(hit.snippet.chars().count(), SNIPPET_CHARS + 2);
        assert_eq!(marked(hit), "needle");

        let hit = &search(&t, ".+", Syntax::Regex).list[0];
        assert_eq!(hit.highlight, 0..SNIPPET_CHARS * 2);
        assert_eq!(hit.end.line, t.grid().bottommost_line());
    }

    #[test]
    fn hits_resolve_after_more_output() {
        let mut t = term(8, 3, "say needle\r\n");
        let index = TextIndex::capture(t.grid());
        let hit = index
            .search(&Query::new("needle", Syntax::Literal).unwrap(), 9)
            .list
            .remove(0);
        assert_eq!(
            hit.resolve(t.grid()),
            Some(hit.start..=hit.end),
            "unchanged"
        );
        feed(&mut t, "a\r\nb\r\nc\r\n");
        let moved = hit.resolve(t.grid()).unwrap();
        assert_eq!(moved.start().line, hit.start.line - 3);
        let fresh = &search(&t, "needle", Syntax::Literal).list[0];
        assert_eq!(moved, fresh.start..=fresh.end);

        t.resize(TermSize::new(9, 3));
        assert_eq!(hit.resolve(t.grid()), None, "reflowed");
        t.resize(TermSize::new(8, 3));
        feed(&mut t, "\x1b[?1049h");
        assert_eq!(hit.resolve(t.grid()), None, "alternate screen");
        feed(&mut t, "\x1b[?1049l\x1b[2J\x1b[3J");
        assert_eq!(hit.resolve(t.grid()), None, "cleared");
    }

    #[test]
    fn reflow_keeps_matches() {
        let mut t = term(12, 4, "漢字 wrapped 漢字 needle\u{301} end\r\nlast");
        for columns in [3, 5, 7, 30, 4, 12] {
            t.resize(TermSize::new(columns, 4));
            let hits = search(&t, "漢字 needle\u{301} end", Syntax::Literal);
            assert_eq!(hits.total, 1, "{columns}");
            let (start, end) = (hits.list[0].start, hits.list[0].end);
            assert_eq!(t.grid()[start].c, '漢');
            assert_eq!(t.grid()[end].c, 'd');
        }
    }

    #[test]
    fn spans_cover_wrapped_rows() {
        let p = |l, c| Point::new(Line(l), Column(c));
        let spans: Vec<_> = row_spans(p(-1, 3), p(1, 1), 5).collect();
        assert_eq!(spans, [(Line(-1), 3..5), (Line(0), 0..5), (Line(1), 0..2)]);
        assert_eq!(
            row_spans(p(0, 2), p(0, 2), 5).collect::<Vec<_>>(),
            [(Line(0), 2..3)]
        );
    }

    /// Random output with colors, wraps, wide glyphs, marks, cursor moves,
    /// erases and resizes. Every indexed character must map back to its cell.
    #[test]
    fn random_output_maps_back_to_its_cells() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut random = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % n
        };
        let pieces = [
            "a",
            "ab",
            "b a",
            "漢",
            "字b",
            "e\u{301}",
            "─",
            "é",
            "🦀",
            "\r\n",
            "\t",
            " ",
            "\x1b[31m",
            "\x1b[0m",
            "\x1b[8m",
            "\x1b[K",
            "\x1b[1K",
            "\x1b[3D",
            "\x1b[A",
            "\x1b[5C",
            "\x1b[2@",
            "\x1b[2P",
            "\x1b[L",
            "\x1b]8;;https://a.b/\x07",
            "\x1b]8;;\x07",
        ];
        for _ in 0..400 {
            let mut t = sized(2 + random(13), 1 + random(6), random(20));
            for _ in 0..random(200) {
                feed(&mut t, pieces[random(pieces.len())]);
                if random(60) == 0 {
                    t.resize(TermSize::new(2 + random(13), 1 + random(6)));
                }
            }
            let grid = t.grid();
            let index = TextIndex::capture(grid);
            assert_eq!(index.rows.len(), grid.total_lines());
            let mut previous = Point::new(index.top, Column(0));
            for (i, c) in index.text.char_indices().filter(|(_, c)| *c != '\n') {
                let (start, end) = (index.start(i), index.end(i + c.len_utf8()));
                assert!(previous <= start && start <= end && end.column < grid.columns());
                previous = start;
                let cell = &grid[start];
                let shown = if cell.c == '\t' || cell.flags.contains(Flags::HIDDEN) {
                    ' '
                } else {
                    cell.c
                };
                assert!(shown == c || cell.zerowidth().unwrap_or_default().contains(&c));
                let wide = wide(&grid[start.line][..], start.column.0) as usize;
                assert_eq!(end.column.0, start.column.0 + wide);
            }
            // Links must never panic, wherever the pointer is.
            let cells = viewport(&t);
            for i in 0..cells.len() {
                let (row, col) = (i / grid.columns(), i % grid.columns());
                if let Some(l) = link_at(&cells, grid.columns(), row, col) {
                    let at = Point::new(Line(row as i32), Column(col));
                    assert!(l.start <= at && at <= l.end);
                }
            }
        }
    }

    #[test]
    fn agrees_with_alacritty_search() {
        let mut t = sized(17, 5, 200);
        for i in 0..90 {
            let text = "ab漢ab c─ab".repeat(i % 5);
            feed(&mut t, &format!("{i} {text}\r\n"));
        }
        for pattern in ["ab", "漢a", "b c", "─", "b漢ab c"] {
            let mut dfa = RegexSearch::new(pattern).unwrap();
            let (top, bottom) = (t.topmost_line(), t.bottommost_line());
            let theirs: Vec<Match> = RegexIter::new(
                Point::new(top, Column(0)),
                Point::new(bottom, t.last_column()),
                Direction::Right,
                &t,
                &mut dfa,
            )
            .map(|m| {
                // For a glyph pushed to the next row, Alacritty starts at the
                // blank placeholder. We start at the glyph.
                let mut start = *m.start();
                let cell = &t.grid()[start];
                if cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                    start = Point::new(start.line + 1, Column(0));
                }
                start..=*m.end()
            })
            .collect();
            let ours: Vec<Match> = search(&t, pattern, Syntax::Literal)
                .list
                .iter()
                .map(|h| h.start..=h.end)
                .collect();
            assert!(ours.len() > 50);
            assert_eq!(ours, theirs, "{pattern}");
        }
    }

    #[test]
    fn bare_links_in_prose_and_code() {
        for (text, expected) in [
            ("see https://a.com/x.", "https://a.com/x"),
            ("(https://a.com/x), ok", "https://a.com/x"),
            ("https://a.com/x_(y)?!", "https://a.com/x_(y)"),
            ("<https://a.com/?q=1&r=2#f>", "https://a.com/?q=1&r=2#f"),
            ("\"https://a.com\",", "https://a.com"),
            ("'https://a.com/x').then(y)", "https://a.com/x"),
            ("fetch(https://a.com/x).then()", "https://a.com/x"),
            ("**https://a.com/x**", "https://a.com/x"),
            ("│https://a.com/x│", "https://a.com/x"),
            ("|https://a.com/x|", "https://a.com/x"),
            ("https://a.com/x…", "https://a.com/x"),
            ("请看https://a.com/x。谢谢", "https://a.com/x"),
            ("「https://a.com/日本」", "https://a.com/日本"),
            ("HTTPS://A.com/X", "HTTPS://A.com/X"),
            ("url=https://a.com:8080/;", "https://a.com:8080/"),
            ("http://localhost:3000:", "http://localhost:3000"),
            ("http://[::1]:3000/x]", "http://[::1]:3000/x"),
            ("http://[::1].", "http://[::1]"),
            (
                "git+https://u:p@a.com/x.git@v1",
                "https://u:p@a.com/x.git@v1",
            ),
            ("https://a.com/x\u{200b}", "https://a.com/x"),
            (
                "https://w.org/web/1/https://b.com/",
                "https://w.org/web/1/https://b.com/",
            ),
        ] {
            assert_eq!(url(text, "http").as_deref(), Some(expected), "{text}");
        }
        assert_eq!(
            url("[https://a.com](https://b.com)", "b.com").as_deref(),
            Some("https://b.com")
        );
        for list in [
            "https://a.com,https://b.com",
            "'https://a.com','https://b.com'",
        ] {
            assert_eq!(url(list, "a.com").as_deref(), Some("https://a.com"));
            assert_eq!(url(list, "b.com").as_deref(), Some("https://b.com"));
        }
        assert_eq!(url("see https://a.com/x.", "see"), None);
        assert_eq!(url("(https://a.com/x)", ")"), None);
    }

    #[test]
    fn unsafe_or_incomplete_links_are_ignored() {
        for text in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "ftp://a.com",
            "xhttp://a.com",
            "http://",
            "https://...",
            "http:///path",
            "https://a.com:99999/",
            "https://a.com:12:34",
            "http://[::zz]/",
            "https://a.co\u{202e}m/x",
        ] {
            let t = term(60, 2, text);
            for col in 0..60 {
                assert_eq!(link(&t, 0, col), None, "{text}");
            }
        }
        // Concealed text is not a link either.
        let t = term(60, 2, "\x1b[8mhttps://a.com/x\x1b[0m");
        assert_eq!(link(&t, 0, 3), None);
    }

    #[test]
    fn bare_links_follow_soft_wraps_only() {
        let t = term(10, 5, "https://a.com/long/path?x=1 ok");
        for (row, col) in [(0, 0), (1, 5), (2, 6)] {
            let l = link(&t, row, col).unwrap();
            assert_eq!(l.url, "https://a.com/long/path?x=1");
            assert_eq!(l.start, Point::new(Line(0), Column(0)));
            assert_eq!(l.end, Point::new(Line(2), Column(6)));
        }
        assert_eq!(link(&t, 2, 8), None);
        let t = term(10, 5, "https://a.\r\ncom/path");
        assert_eq!(link(&t, 0, 0).unwrap().url, "https://a");
        assert_eq!(link(&t, 1, 0), None);
        // Wide glyphs inside a URL, one of them pushed to the next row.
        let t = term(15, 3, "https://a.com/漢字 x");
        let l = link(&t, 1, 1).unwrap();
        assert_eq!(l.url, "https://a.com/漢字");
        assert_eq!(l.end, Point::new(Line(1), Column(3)));
        assert_eq!(link(&t, 1, 3), Some(l));
    }

    #[test]
    fn links_cut_by_the_viewport() {
        let mut t = term(10, 2, "https://a.com/long/path?x=1\r\n");
        // The head has scrolled away: only the grid knows the whole URL.
        assert_eq!(link(&t, 0, 2), None);
        let full = link_in_grid(t.grid(), Point::new(Line(0), Column(2))).unwrap();
        assert_eq!(full.url, "https://a.com/long/path?x=1");
        assert_eq!(full.start.line, Line(-2));
        // The tail is below: opening the visible part would be wrong.
        t.scroll_display(alacritty_terminal::grid::Scroll::Top);
        assert_eq!(link_at(&viewport(&t), 10, 0, 2), None);
        let full = link_in_grid(t.grid(), Point::new(Line(-2), Column(2))).unwrap();
        assert_eq!(full.url, "https://a.com/long/path?x=1");
    }

    #[test]
    fn osc8_links() {
        let osc = |uri: &str, text: &str| format!("\x1b]8;;{uri}\x1b\\{text}\x1b]8;;\x1b\\");
        let t = term(
            10,
            4,
            &format!("go {} no", osc("https://a.com/?q=(1).", "click me now")),
        );
        let l = link(&t, 1, 1).unwrap();
        assert_eq!(l.url, "https://a.com/?q=(1).", "taken as is");
        assert_eq!(l.start, Point::new(Line(0), Column(3)));
        assert_eq!(l.end, Point::new(Line(1), Column(4)));
        assert_eq!(link(&t, 0, 1), None);
        assert_eq!(link(&t, 1, 6), None);

        // Neighbours stay separate, and a hard break ends the hit area.
        let t = term(
            20,
            4,
            &format!(
                "{}{}",
                osc("https://a.com", "one"),
                osc("https://b.com", "two\r\nmore")
            ),
        );
        assert_eq!(link(&t, 0, 2).unwrap().end.column, 2);
        let two = link(&t, 0, 3).unwrap();
        assert_eq!((two.url.as_str(), two.end.line), ("https://b.com", Line(0)));

        // A bad target never falls back to the visible URL.
        for uri in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://",
            "https://a.com\\@b.com/",
            "https://a.com/ b",
            "https://a.com/\u{202e}x",
            "//a.com",
        ] {
            let t = term(40, 2, &osc(uri, "https://good.com"));
            assert_eq!(link(&t, 0, 3), None, "{uri}");
        }

        // Reflow puts an unlinked spacer in the middle of the link.
        let mut t = term(12, 4, &osc("https://a.com", "abc漢字漢字"));
        t.resize(TermSize::new(6, 4));
        let first = search(&t, "abc", Syntax::Literal).list[0].start;
        let l = link_in_grid(t.grid(), first).unwrap();
        assert_eq!(l.start, first);
        assert_eq!(l.end, Point::new(first.line + 1, Column(5)));
        assert_eq!(link_in_grid(t.grid(), l.end), Some(l));
    }

    #[test]
    fn link_bounds_are_checked() {
        let t = term(20, 2, "https://a.com");
        let cells = viewport(&t);
        assert_eq!(link_at(&cells, 0, 0, 0), None);
        assert_eq!(link_at(&cells, 20, 2, 0), None);
        assert_eq!(link_at(&cells, 20, 0, 20), None);
        assert_eq!(link_at(&cells[..15], 20, 0, 0), None);
        assert_eq!(link_at(&[], 20, 0, 0), None);
        for (line, col) in [(-1, 0), (2, 0), (0, 20)] {
            let p = Point::new(Line(line), Column(col));
            assert_eq!(link_in_grid(t.grid(), p), None);
        }
        // Text without an end in sight costs a bounded walk and is no link.
        let t = term(100, 200, &format!("https://a.com/{}", "x".repeat(15000)));
        assert_eq!(link(&t, 0, 0), None);
        assert_eq!(link(&t, 140, 0), None);
    }
}
