//! A cell grid over the grid points of one entity list, for box queries that should not walk the whole list.
//!
//! It is exact by construction. Every way to a `&mut` entity goes through the list, and the list notes what it
//! lent: an unknown write marks the whole grid for a rebuild, a lent single entity (`index_mut`, `get_mut`,
//! `update`, a push) is noted by its join number and filed again from where it stands now, and a removal needs no
//! note (a removed join is dropped when a query meets it). A query takes the candidates of the cells its box
//! touches, grown by the caller's reach, and the caller checks each against the entity as it stands, so the grid
//! can only ever add candidates, never hide one. Built at the first query; a list nobody queries pays one
//! `Option` test per write.
use super::{JoinSeq, Joined};
use horizon_core::fast_hash::FxHashMap;

/// Edge of a cell, in blocks.
const CELL: f64 = 4.0;
/// A query box that touches more cells than this is answered by the caller's walk.
const MAX_QUERY_CELLS: i64 = 32768;

fn cell_of(p: [f64; 3]) -> [i32; 3] {
    p.map(|v| (v / CELL).floor() as i32)
}

#[derive(Debug, Default)]
pub(super) struct JoinGrid {
    cells: FxHashMap<[i32; 3], Vec<JoinSeq>>,
    at: FxHashMap<JoinSeq, [i32; 3]>,
    /// Entities lent out or pushed since the grid was last brought up to date.
    dirty: Vec<JoinSeq>,
    /// Something the grid cannot name was written: the next query starts over.
    pub(super) all_dirty: bool,
}

impl JoinGrid {
    /// A grid that has to be built at its first query.
    pub(super) fn unbuilt() -> Self {
        Self {
            all_dirty: true,
            ..Self::default()
        }
    }
    /// `join` was lent out or pushed: file it again at the next query. `len` is the list's length: a log longer
    /// than the list is worth less than a rebuild.
    pub(super) fn note(&mut self, join: JoinSeq, len: usize) {
        if self.all_dirty {
            return;
        }
        // A tick lends the same entity several times in a row: one note is enough.
        if self.dirty.last() == Some(&join) {
            return;
        }
        if self.dirty.len() >= (2 * len).max(64) {
            self.dirty.clear();
            self.all_dirty = true;
        } else {
            self.dirty.push(join);
        }
    }
    fn rebuild<T: Joined>(&mut self, items: &[T]) {
        self.cells.clear();
        self.at.clear();
        self.dirty.clear();
        self.all_dirty = false;
        for e in items {
            if let Some(p) = e.grid_point() {
                let (join, cell) = (e.join_seq(), cell_of(p));
                self.cells.entry(cell).or_default().push(join);
                self.at.insert(join, cell);
            }
        }
    }
    fn unfile(&mut self, join: JoinSeq) {
        if let Some(old) = self.at.remove(&join)
            && let Some(cell) = self.cells.get_mut(&old)
        {
            if let Some(i) = cell.iter().position(|j| *j == join) {
                cell.swap_remove(i);
            }
            if cell.is_empty() {
                self.cells.remove(&old);
            }
        }
    }
    /// Bring the grid up to date with `items`, `locate` finding a join number in them.
    fn sync<T: Joined>(&mut self, items: &[T], locate: impl Fn(JoinSeq) -> Option<usize>) {
        if self.all_dirty {
            self.rebuild(items);
            return;
        }
        let dirty = std::mem::take(&mut self.dirty);
        for &join in &dirty {
            let point = locate(join).and_then(|i| items[i].grid_point());
            let Some(point) = point else {
                self.unfile(join);
                continue;
            };
            let cell = cell_of(point);
            if self.at.get(&join) == Some(&cell) {
                continue;
            }
            self.unfile(join);
            self.cells.entry(cell).or_default().push(join);
            self.at.insert(join, cell);
        }
        self.dirty = dirty;
        self.dirty.clear();
    }
    /// The indices, ascending, of the entities whose grid point is within `reach` of the box `lo..hi`
    /// (so a superset of those whose own box meets it, when `reach` is the largest distance from a
    /// point to the edge of its box). None when the box touches too many cells.
    pub(super) fn indices<T: Joined>(
        &mut self,
        items: &[T],
        locate: impl Fn(JoinSeq) -> Option<usize>,
        lo: [f64; 3],
        hi: [f64; 3],
        reach: f64,
    ) -> Option<Vec<usize>> {
        self.sync(items, &locate);
        let (from, to) = (
            cell_of(lo.map(|v| v - reach)),
            cell_of(hi.map(|v| v + reach)),
        );
        // A huge finite box can overflow the product: that is a box too big for the grid as well.
        let cells = (0..3).try_fold(1_i64, |cells, k| {
            cells.checked_mul(i64::from(to[k]) - i64::from(from[k]) + 1)
        })?;
        if !(1..=MAX_QUERY_CELLS).contains(&cells) {
            return None;
        }
        let mut found = Vec::new();
        let mut dead = Vec::new();
        for x in from[0]..=to[0] {
            for y in from[1]..=to[1] {
                for z in from[2]..=to[2] {
                    for &join in self.cells.get(&[x, y, z]).into_iter().flatten() {
                        match locate(join) {
                            Some(i) => found.push(i),
                            None => dead.push(join),
                        }
                    }
                }
            }
        }
        for join in dead {
            self.unfile(join);
        }
        // Each join stands in one cell only: no duplicates to drop, only the list order to restore.
        found.sort_unstable();
        Some(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Point {
        join: JoinSeq,
        at: [f64; 3],
    }
    impl Joined for Point {
        fn join_seq(&self) -> JoinSeq {
            self.join
        }
        fn set_join_seq(&mut self, seq: JoinSeq) {
            self.join = seq;
        }
        fn grid_point(&self) -> Option<[f64; 3]> {
            Some(self.at)
        }
    }

    fn points(xs: &[f64]) -> Vec<Point> {
        (1..)
            .zip(xs)
            .map(|(n, &x)| Point {
                join: JoinSeq(n),
                at: [x, 0.0, 0.0],
            })
            .collect()
    }

    fn query(grid: &mut JoinGrid, items: &[Point]) -> Option<Vec<usize>> {
        let locate = |join| items.iter().position(|p| p.join == join);
        grid.indices(items, locate, [9.0, -1.0, -1.0], [12.0, 1.0, 1.0], 0.5)
    }

    #[test]
    fn a_box_query_follows_the_list_through_moves_and_removals() {
        let mut items = points(&[0.0, 10.0, 11.0, 100.0]);
        let mut grid = JoinGrid::unbuilt();
        // The two points near the box, in list order.
        assert_eq!(query(&mut grid, &items), Some(vec![1, 2]));
        // A lent entity that moved away is filed again from where it stands.
        items[1].at = [50.0, 0.0, 0.0];
        grid.note(items[1].join, items.len());
        assert_eq!(query(&mut grid, &items), Some(vec![2]));
        // A removal needs no note: the removed join is dropped when a query meets it.
        items.remove(2);
        assert_eq!(query(&mut grid, &items), Some(vec![]));
        // A box that touches too many cells is the caller's walk, also when the cell count overflows.
        let locate = |join| items.iter().position(|p| p.join == join);
        assert_eq!(
            grid.indices(&items, locate, [-1.0e6; 3], [1.0e6; 3], 0.5),
            None
        );
        let locate = |join| items.iter().position(|p| p.join == join);
        assert_eq!(
            grid.indices(
                &items,
                locate,
                [-2.0, -17_180_393_464.0, -34_358_689_800.0],
                [2.0, 17_180_393_480.0, 34_358_689_800.0],
                0.5
            ),
            None
        );
    }

    /// A lent entity noted again and again in a row costs one note, and a log longer than the list turns into a
    /// rebuild: either way the query still finds what stands in the box.
    #[test]
    fn repeated_notes_and_a_long_log_still_answer_the_box() {
        let mut items = points(&[10.0, 11.0]);
        let mut grid = JoinGrid::unbuilt();
        assert_eq!(query(&mut grid, &items), Some(vec![0, 1]));
        for _ in 0..10 {
            grid.note(items[0].join, items.len());
        }
        assert_eq!(grid.dirty.len(), 1);
        for k in 0..200 {
            items[k % 2].at = [if k % 4 < 2 { 10.5 } else { 70.0 }, 0.0, 0.0];
            grid.note(items[k % 2].join, items.len());
        }
        assert!(grid.all_dirty, "a log past the list's length starts over");
        // One item ends inside the query box, so a rebuild that dropped everything would be seen.
        items[0].at = [10.5, 0.0, 0.0];
        items[1].at = [70.0, 0.0, 0.0];
        assert_eq!(query(&mut grid, &items), Some(vec![0]));
    }
}
