//! A table with a row per index in which equal rows are kept once.
//!
//! The per-state tables of a modded registry (a million block states) hold,
//! for most states, the very row their neighbours hold: a stair's forty states
//! differ in a few facts, not in the dozens the rest of the row carries. This
//! keeps each distinct row once, and a `u32` per index that names it. Reading
//! is `table[i]` / `table.get(i)` / `table.iter()` as it was for a `Vec<T>`,
//! with one more load (from a table small enough to stay in the cache).
use crate::fast_hash::FxHashMap;
use std::{fmt, hash::Hash, ops::Index};

/// A row that tells what makes it equal to another.
pub trait Interned {
    /// Rows with equal keys are interchangeable: one is kept for all of them.
    type Key: Eq + Hash;
    fn key(&self) -> Self::Key;
}

/// The rows of every index, in order, equal rows stored once.
#[derive(Clone)]
pub struct InternedTable<T> {
    unique: Vec<T>,
    /// Per row of `unique`, how many indices name it.
    sharers: Vec<u32>,
    /// Per index, its row in `unique`.
    index: Vec<u32>,
}

impl<T> Default for InternedTable<T> {
    fn default() -> Self {
        Self {
            unique: Vec::new(),
            sharers: Vec::new(),
            index: Vec::new(),
        }
    }
}

impl<T> InternedTable<T> {
    pub fn len(&self) -> usize {
        self.index.len()
    }
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }
    /// The row of index `i`, if the table has it.
    #[inline]
    pub fn get(&self, i: usize) -> Option<&T> {
        let &row = self.index.get(i)?;
        Some(&self.unique[row as usize])
    }
    /// The row of every index, in order.
    pub fn iter(&self) -> Iter<'_, T> {
        Iter {
            unique: &self.unique,
            index: self.index.iter(),
        }
    }
    /// How many distinct rows the table holds.
    pub fn distinct(&self) -> usize {
        self.unique.len()
    }
    /// Heap bytes of the table itself (rows and indices, not what the rows point to).
    pub fn heap_bytes(&self) -> usize {
        self.unique.capacity() * std::mem::size_of::<T>()
            + (self.sharers.capacity() + self.index.capacity()) * 4
    }
}

impl<T> InternedTable<T> {
    /// A table from its distinct rows and, per index, the row it reads; the
    /// caller made equal rows one.
    pub fn from_parts(unique: Vec<T>, index: Vec<u32>) -> Self {
        let mut sharers = vec![0; unique.len()];
        for &row in &index {
            sharers[row as usize] += 1;
        }
        Self {
            unique,
            sharers,
            index,
        }
    }
}

impl<T: Clone> InternedTable<T> {
    /// The row of index `i` to change: an index shares its row with the
    /// indices that have an equal one, so it gets a row of its own first.
    pub fn make_mut(&mut self, i: usize) -> &mut T {
        let mut row = self.index[i] as usize;
        if self.sharers[row] > 1 {
            self.sharers[row] -= 1;
            self.unique.push(self.unique[row].clone());
            self.sharers.push(1);
            row = self.unique.len() - 1;
            self.index[i] = row as u32;
        }
        &mut self.unique[row]
    }
}

impl<T> Index<usize> for InternedTable<T> {
    type Output = T;
    #[inline]
    fn index(&self, i: usize) -> &T {
        &self.unique[self.index[i] as usize]
    }
}

/// The rows of an [`InternedTable`], in index order.
pub struct Iter<'a, T> {
    unique: &'a [T],
    index: std::slice::Iter<'a, u32>,
}
impl<T> Clone for Iter<'_, T> {
    fn clone(&self) -> Self {
        Self {
            unique: self.unique,
            index: self.index.clone(),
        }
    }
}
impl<'a, T> Iterator for Iter<'a, T> {
    type Item = &'a T;
    #[inline]
    fn next(&mut self) -> Option<&'a T> {
        let &row = self.index.next()?;
        Some(&self.unique[row as usize])
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.index.size_hint()
    }
}
impl<T> ExactSizeIterator for Iter<'_, T> {}
impl<T> DoubleEndedIterator for Iter<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let &row = self.index.next_back()?;
        Some(&self.unique[row as usize])
    }
}

impl<'a, T> IntoIterator for &'a InternedTable<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;
    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<T: fmt::Debug> fmt::Debug for InternedTable<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T: Interned> From<Vec<T>> for InternedTable<T> {
    fn from(rows: Vec<T>) -> Self {
        rows.into_iter().collect()
    }
}

impl<T: Interned> FromIterator<T> for InternedTable<T> {
    fn from_iter<I: IntoIterator<Item = T>>(rows: I) -> Self {
        let rows = rows.into_iter();
        let mut builder = InternedBuilder::with_capacity(rows.size_hint().0);
        for row in rows {
            builder.push(row);
        }
        builder.finish()
    }
}

/// Builds an [`InternedTable`], one row at a time in index order.
pub struct InternedBuilder<T: Interned> {
    table: InternedTable<T>,
    seen: FxHashMap<T::Key, u32>,
}

impl<T: Interned> Default for InternedBuilder<T> {
    fn default() -> Self {
        Self {
            table: InternedTable::default(),
            seen: FxHashMap::default(),
        }
    }
}

impl<T: Interned> InternedBuilder<T> {
    pub fn with_capacity(rows: usize) -> Self {
        let mut builder = Self::default();
        builder.table.index.reserve_exact(rows);
        builder
    }
    /// The next index's row: one equal to an earlier row is not kept again.
    pub fn push(&mut self, row: T) {
        let key = row.key();
        let at = match self.seen.get(&key) {
            Some(&at) => at,
            None => {
                let at = self.table.unique.len() as u32;
                self.table.unique.push(row);
                self.table.sharers.push(0);
                self.seen.insert(key, at);
                at
            }
        };
        self.table.sharers[at as usize] += 1;
        self.table.index.push(at);
    }
    pub fn finish(mut self) -> InternedTable<T> {
        self.table.unique.shrink_to_fit();
        self.table.sharers.shrink_to_fit();
        self.table
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    struct Row {
        block: &'static str,
        hardness: f32,
        ticks: bool,
    }
    impl Interned for Row {
        type Key = (&'static str, u32, bool);
        fn key(&self) -> Self::Key {
            (self.block, self.hardness.to_bits(), self.ticks)
        }
    }
    fn row(block: &'static str, hardness: f32) -> Row {
        Row {
            block,
            hardness,
            ticks: false,
        }
    }

    #[test]
    fn equal_rows_are_kept_once_and_read_back_per_index() {
        let rows = vec![
            row("a", 1.0),
            row("a", 1.0),
            row("a", 2.0),
            row("b", 1.0),
            row("a", 1.0),
            row("a", -0.0),
            row("a", 0.0),
        ];
        let table: InternedTable<Row> = rows.clone().into();
        assert_eq!(table.len(), 7);
        // 0.0 and -0.0 are different facts: they stay two rows.
        assert_eq!(table.distinct(), 5);
        for (i, want) in rows.iter().enumerate() {
            assert_eq!(&table[i], want);
            assert_eq!(table.get(i), Some(want));
        }
        assert!(table.get(7).is_none());
        assert!(table.iter().eq(rows.iter()));
        assert!(table.iter().rev().eq(rows.iter().rev()));
        assert_eq!((&table).into_iter().len(), 7);
        assert_eq!(format!("{table:?}"), format!("{rows:?}"));
    }

    #[test]
    fn changing_one_index_leaves_the_indices_that_shared_its_row() {
        let mut table: InternedTable<Row> =
            vec![row("a", 1.0), row("a", 1.0), row("a", 1.0)].into();
        assert_eq!(table.distinct(), 1);
        table.make_mut(1).ticks = true;
        assert!(!table[0].ticks);
        assert!(table[1].ticks);
        assert!(!table[2].ticks);
        assert_eq!(table.distinct(), 2);
        // A row no other index shares is edited where it is.
        table.make_mut(1).hardness = 2.0;
        assert_eq!(table.distinct(), 2);
        assert_eq!(table[1].hardness, 2.0);
    }
}
