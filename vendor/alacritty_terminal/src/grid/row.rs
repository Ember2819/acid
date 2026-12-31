//! Defines the Row type which makes up lines in the grid.

use std::cmp::{max, min};
use std::ops::{Index, IndexMut, Range, RangeFrom, RangeFull, RangeTo, RangeToInclusive};
use std::{iter, slice};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::grid::GridCell;
use crate::index::Column;
use crate::term::cell::ResetDiscriminant;
use crate::vte::ansi::SemanticPrompt;

/// Columns of the semantic prompt marks in a row.
///
/// A column may equal the number of columns in the row, if the cursor was about to wrap. The text
/// written at that mark then starts on the next line.
///
/// Zero means there is no such mark, so columns are stored with an offset of one.
#[derive(Default, Copy, Clone, Debug, PartialEq, Eq)]
pub struct Marks([u16; 3]);

impl Marks {
    #[inline]
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    /// Column of the latest mark of this kind.
    #[inline]
    pub fn get(self, kind: SemanticPrompt) -> Option<Column> {
        self.0[kind as usize].checked_sub(1).map(|column| Column(column.into()))
    }

    /// Add a mark, which replaces everything that used to follow it in this row.
    pub(crate) fn set(&mut self, kind: SemanticPrompt, column: Column) {
        let value = Self::encode(column.0);
        for (i, mark) in self.0.iter_mut().enumerate() {
            // At the same position, output starts and ends before the next prompt.
            let follows = *mark == value && Self::order(i) > Self::order(kind as usize);
            if *mark > value || follows {
                *mark = 0;
            }
        }
        self.0[kind as usize] = value;
    }

    /// Order of marks at the same position.
    fn order(kind: usize) -> usize {
        // The prompt comes last.
        (kind + 2) % 3
    }

    fn encode(column: usize) -> u16 {
        min(column + 1, u16::MAX.into()) as u16
    }

    /// Remove and return the marks from a column on, relative to that column.
    pub(super) fn split_off(&mut self, at: usize) -> Self {
        let mut tail = Self::default();
        for (mark, tail) in self.0.iter_mut().zip(&mut tail.0) {
            if usize::from(*mark) > at {
                *tail = *mark - at as u16;
                *mark = 0;
            }
        }
        tail
    }

    /// Add the marks of text that was appended at a column.
    pub(super) fn append(&mut self, tail: Self, at: usize) {
        for (mark, tail) in self.0.iter_mut().zip(tail.0) {
            if tail != 0 {
                *mark = Self::encode(at + usize::from(tail) - 1);
            }
        }
    }

    /// Marks after text was inserted at the start of the row.
    pub(super) fn shifted(self, by: usize) -> Self {
        let mut marks = Self::default();
        marks.append(self, by);
        marks
    }

    /// Move marks beyond a column to that column.
    pub(super) fn clamp(&mut self, column: usize) {
        for mark in &mut self.0 {
            *mark = min(*mark, Self::encode(column));
        }
    }
}

/// A row in the grid.
#[derive(Default, Clone, Debug)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct Row<T> {
    inner: Vec<T>,

    /// Maximum number of occupied entries.
    ///
    /// This is the upper bound on the number of elements in the row, which have been modified
    /// since the last reset. All cells after this point are guaranteed to be equal.
    pub(crate) occ: usize,

    /// Semantic prompt marks. These move along with the row, and are gone once it is reset.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) marks: Marks,
}

impl<T: PartialEq> PartialEq for Row<T> {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl<T: Default> Row<T> {
    /// Create a new terminal row.
    pub fn new(columns: usize) -> Row<T> {
        let inner = iter::repeat_with(T::default).take(columns).collect();
        Row { inner, occ: 0, marks: Marks::default() }
    }

    /// Increase the number of columns in the row.
    #[inline]
    pub fn grow(&mut self, columns: usize) {
        if self.inner.len() >= columns {
            return;
        }

        // The existing cells may have a different background than the new ones, so the last cell no
        // longer tells `reset` anything about them.
        self.occ = self.inner.len();
        self.inner.resize_with(columns, T::default);
    }

    /// Reduce the number of columns in the row.
    ///
    /// This will return all non-empty cells that were removed.
    pub fn shrink(&mut self, columns: usize) -> Option<Vec<T>>
    where
        T: GridCell,
    {
        if self.inner.len() <= columns {
            return None;
        }

        // Split off cells for a new row.
        let mut new_row = self.inner.split_off(columns);
        let index = new_row.iter().rposition(|c| !c.is_empty()).map_or(0, |i| i + 1);
        new_row.truncate(index);

        self.occ = min(self.occ, columns);

        if new_row.is_empty() { None } else { Some(new_row) }
    }

    /// Reset all cells in the row to the `template` cell.
    #[inline]
    pub fn reset<D>(&mut self, template: &T)
    where
        T: ResetDiscriminant<D> + GridCell,
        D: PartialEq,
    {
        debug_assert!(!self.inner.is_empty());

        // Mark all cells as dirty if template cell changed.
        let len = self.inner.len();
        if self.inner[len - 1].discriminant() != template.discriminant() {
            self.occ = len;
        }

        // Reset every dirty cell in the row.
        for item in &mut self.inner[0..self.occ] {
            item.reset(template);
        }

        self.occ = 0;
        self.marks = Marks::default();
    }
}

#[allow(clippy::len_without_is_empty)]
impl<T> Row<T> {
    #[inline]
    pub fn from_vec(vec: Vec<T>, occ: usize) -> Row<T> {
        Row { inner: vec, occ, marks: Marks::default() }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Semantic prompt marks in this row.
    #[inline]
    pub fn marks(&self) -> Marks {
        self.marks
    }

    #[inline]
    pub fn last(&self) -> Option<&T> {
        self.inner.last()
    }

    #[inline]
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.occ = self.inner.len();
        self.inner.last_mut()
    }

    #[inline]
    pub fn append(&mut self, vec: &mut Vec<T>)
    where
        T: GridCell,
    {
        self.occ += vec.len();
        self.inner.append(vec);
    }

    #[inline]
    pub fn append_front(&mut self, mut vec: Vec<T>) {
        self.occ += vec.len();

        vec.append(&mut self.inner);
        self.inner = vec;
    }

    /// Check if all cells in the row are empty.
    #[inline]
    pub fn is_clear(&self) -> bool
    where
        T: GridCell,
    {
        self.inner.iter().all(GridCell::is_empty)
    }

    #[inline]
    pub fn front_split_off(&mut self, at: usize) -> Vec<T> {
        self.occ = self.occ.saturating_sub(at);

        let mut split = self.inner.split_off(at);
        std::mem::swap(&mut split, &mut self.inner);
        split
    }
}

impl<'a, T> IntoIterator for &'a Row<T> {
    type IntoIter = slice::Iter<'a, T>;
    type Item = &'a T;

    #[inline]
    fn into_iter(self) -> slice::Iter<'a, T> {
        self.inner.iter()
    }
}

impl<'a, T> IntoIterator for &'a mut Row<T> {
    type IntoIter = slice::IterMut<'a, T>;
    type Item = &'a mut T;

    #[inline]
    fn into_iter(self) -> slice::IterMut<'a, T> {
        self.occ = self.len();
        self.inner.iter_mut()
    }
}

impl<T> Index<Column> for Row<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: Column) -> &T {
        &self.inner[index.0]
    }
}

impl<T> IndexMut<Column> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Column) -> &mut T {
        self.occ = max(self.occ, *index + 1);
        &mut self.inner[index.0]
    }
}

impl<T> Index<Range<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: Range<Column>) -> &[T] {
        &self.inner[(index.start.0)..(index.end.0)]
    }
}

impl<T> IndexMut<Range<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Range<Column>) -> &mut [T] {
        self.occ = max(self.occ, *index.end);
        &mut self.inner[(index.start.0)..(index.end.0)]
    }
}

impl<T> Index<RangeTo<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeTo<Column>) -> &[T] {
        &self.inner[..(index.end.0)]
    }
}

impl<T> IndexMut<RangeTo<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeTo<Column>) -> &mut [T] {
        self.occ = max(self.occ, *index.end);
        &mut self.inner[..(index.end.0)]
    }
}

impl<T> Index<RangeFrom<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeFrom<Column>) -> &[T] {
        &self.inner[(index.start.0)..]
    }
}

impl<T> IndexMut<RangeFrom<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeFrom<Column>) -> &mut [T] {
        self.occ = self.len();
        &mut self.inner[(index.start.0)..]
    }
}

impl<T> Index<RangeFull> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, _: RangeFull) -> &[T] {
        &self.inner[..]
    }
}

impl<T> IndexMut<RangeFull> for Row<T> {
    #[inline]
    fn index_mut(&mut self, _: RangeFull) -> &mut [T] {
        self.occ = self.len();
        &mut self.inner[..]
    }
}

impl<T> Index<RangeToInclusive<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeToInclusive<Column>) -> &[T] {
        &self.inner[..=(index.end.0)]
    }
}

impl<T> IndexMut<RangeToInclusive<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeToInclusive<Column>) -> &mut [T] {
        self.occ = max(self.occ, *index.end + 1);
        &mut self.inner[..=(index.end.0)]
    }
}
