//! Values by section, held together for each column.
//!
//! The view drops whole columns as the camera crosses a chunk boundary: 65 of them at render
//! distance 32. In a map keyed by section that is a lookup far apart in memory for each of their
//! sections, most of a slow frame's packet time (#29414); here it is one for each column.

use crate::fast_hash::FxHashMap;

#[derive(Clone, Debug)]
pub struct SectionMap<T> {
    /// Each column's sections in no order. A column without any has no entry.
    columns: FxHashMap<(i32, i32), Vec<(i32, T)>>,
}

impl<T> Default for SectionMap<T> {
    fn default() -> Self {
        Self {
            columns: FxHashMap::default(),
        }
    }
}

impl<T> SectionMap<T> {
    pub fn get(&self, &(x, y, z): &(i32, i32, i32)) -> Option<&T> {
        let column = self.columns.get(&(x, z))?;
        column.iter().find(|s| s.0 == y).map(|s| &s.1)
    }
    pub fn contains_key(&self, key: &(i32, i32, i32)) -> bool {
        self.get(key).is_some()
    }
    /// Sets the section's value; the one it had is returned.
    pub fn insert(&mut self, (x, y, z): (i32, i32, i32), value: T) -> Option<T> {
        let column = self.columns.entry((x, z)).or_default();
        if let Some(section) = column.iter_mut().find(|s| s.0 == y) {
            return Some(std::mem::replace(&mut section.1, value));
        }
        column.push((y, value));
        None
    }
    pub fn remove(&mut self, &(x, y, z): &(i32, i32, i32)) -> Option<T> {
        let column = self.columns.get_mut(&(x, z))?;
        let at = column.iter().position(|s| s.0 == y)?;
        let (_, value) = column.swap_remove(at);
        if column.is_empty() {
            self.columns.remove(&(x, z));
        }
        Some(value)
    }
    /// Removes every section of the column.
    pub fn remove_column(&mut self, column: (i32, i32)) {
        self.columns.remove(&column);
    }
    /// Keeps the columns `keep` accepts.
    pub fn retain_columns(&mut self, mut keep: impl FnMut((i32, i32)) -> bool) {
        self.columns.retain(|&column, _| keep(column));
    }
    /// How many columns hold a section.
    pub fn column_count(&self) -> usize {
        self.columns.len()
    }
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }
    pub fn clear(&mut self) {
        self.columns.clear();
    }
    /// Gives back the map's spare room; the columns' own lists are small and leave with them.
    pub fn shrink_to_fit(&mut self) {
        self.columns.shrink_to_fit();
    }
    pub fn keys(&self) -> impl Iterator<Item = (i32, i32, i32)> + '_ {
        (self.columns.iter()).flat_map(|(&(x, z), column)| column.iter().map(move |s| (x, s.0, z)))
    }
}

impl<T> FromIterator<((i32, i32, i32), T)> for SectionMap<T> {
    fn from_iter<I: IntoIterator<Item = ((i32, i32, i32), T)>>(sections: I) -> Self {
        let mut map = Self::default();
        for (key, value) in sections {
            map.insert(key, value);
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_leaves_whole_and_its_neighbours_stay() {
        let mut map = SectionMap::default();
        for (x, z) in [(0, 0), (0, 1), (1, 0), (-1, 0)] {
            for y in [5, 0, 23] {
                assert_eq!(map.insert((x, y, z), x * 100 + z * 10 + y), None);
            }
        }
        assert_eq!(map.insert((0, 5, 1), 7), Some(15));
        assert_eq!(map.get(&(0, 5, 1)), Some(&7));
        assert_eq!(map.get(&(0, 6, 1)), None);
        assert_eq!(map.remove(&(1, 0, 0)), Some(100));
        assert_eq!(map.remove(&(1, 0, 0)), None);

        map.remove_column((0, 0));
        let mut left: Vec<_> = map.keys().collect();
        left.sort_unstable();
        assert_eq!(
            left,
            [
                (-1, 0, 0),
                (-1, 5, 0),
                (-1, 23, 0),
                (0, 0, 1),
                (0, 5, 1),
                (0, 23, 1),
                (1, 5, 0),
                (1, 23, 0)
            ]
        );

        // The last sections of a column take its entry with them.
        map.remove(&(1, 5, 0));
        map.remove(&(1, 23, 0));
        assert_eq!(map.column_count(), 2);
        map.retain_columns(|column| column == (0, 1));
        assert_eq!(map.keys().count(), 3);
        assert_eq!(map.get(&(0, 23, 1)), Some(&33));
    }
}
