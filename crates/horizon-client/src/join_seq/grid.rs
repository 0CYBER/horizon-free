//! A cell grid over the grid points of one entity list, for box queries that should not walk the whole list.
//!
//! It is exact by construction. Every way to a `&mut` entity goes through the list, and the list notes what it
//! lent: an unknown write marks the whole grid for a rebuild, a lent single entity (`index_mut`, `get_mut`,
//! `update`, a push) is noted by its join number and filed again from where it stands now, and a removed entity
//! is taken out of its cell at once. A query takes the candidates of the cells its box touches, grown by the
//! caller's reach, and the caller checks each against the entity as it stands, so the grid can only ever add
//! candidates, never hide one. Built at the first query; a list nobody queries pays one `Option` test per write.
//!
//! Each filed join keeps the index it was last found at. A list changes mostly at its ends, so the entity is
//! at that index or a few places before it: [`locate_near`] looks there first, and the list's own search
//! (`JoinList::locate`) answers whenever it does not find it. The hint never decides anything by itself.
use super::{JoinSeq, Joined};
use horizon_core::fast_hash::{FxHashMap, FxHashSet};

/// Edge of a cell, in blocks.
const CELL: f64 = 4.0;
/// A list at least this long asks the grid where an entity was last found before it searches for it
/// (`JoinList::locate`): a shorter one is searched as fast as the grid answers.
pub(super) const HINTED_LEN: usize = 1024;
/// A query box that touches more cells than this is answered by the caller's walk.
const MAX_QUERY_CELLS: i64 = 32768;

fn cell_of(p: [f64; 3]) -> [i32; 3] {
    p.map(|v| (v / CELL).floor() as i32)
}

/// The index of the entity `join` in `items`, looked for at `hint` and then before it in doubling steps (a list in
/// join order whose earlier entities were removed has it there). None when it is not found that way, which says
/// nothing about the list: the caller then asks the list's own search.
pub(super) fn locate_near<T: Joined>(items: &[T], join: JoinSeq, hint: usize) -> Option<usize> {
    let at = hint.min(items.len().checked_sub(1)?);
    let here = items[at].join_seq();
    if here == join {
        return Some(at);
    }
    if here < join {
        return None;
    }
    // items[at] is past it: step back 1, 2, 4, ... until an entity at or before it, then search between.
    let mut step = 1;
    let mut hi = at;
    loop {
        let lo = hi.saturating_sub(step);
        let seq = items[lo].join_seq();
        if seq == join {
            return Some(lo);
        }
        if seq < join {
            return items[lo..hi]
                .binary_search_by_key(&join, Joined::join_seq)
                .ok()
                .map(|i| lo + i);
        }
        if lo == 0 {
            return None;
        }
        hi = lo;
        step *= 2;
    }
}

#[derive(Debug, Default)]
pub(super) struct JoinGrid {
    /// Optional index over the current run of front removals.
    pub(super) front: Option<Box<super::nearby::Front>>,
    cells: FxHashMap<[i32; 3], Vec<JoinSeq>>,
    /// The cell each join is filed in, and the index it was last found at.
    at: FxHashMap<JoinSeq, ([i32; 3], usize)>,
    /// Entities lent out or pushed since the grid was last brought up to date, with their index then.
    dirty: Vec<(JoinSeq, usize)>,
    /// Entities removed since then: their notes in `dirty` name nothing any more.
    gone: FxHashSet<JoinSeq>,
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
    /// `join` was lent out or pushed at `index`: file it again at the next query. `len` is the list's length: a
    /// log longer than the list is worth less than a rebuild.
    pub(super) fn note(&mut self, join: JoinSeq, index: usize, len: usize) {
        if self.all_dirty {
            return;
        }
        // An entity put back after it left (a removal records it in `gone`) is live again: the query must not skip it.
        self.gone.remove(&join);
        // A tick lends the same entity several times in a row: one note is enough.
        if self.dirty.last().is_some_and(|last| last.0 == join) {
            return;
        }
        if self.dirty.len() >= (2 * len).max(64) {
            self.dirty.clear();
            self.gone.clear();
            self.all_dirty = true;
        } else {
            self.dirty.push((join, index));
        }
    }
    /// `join` left the list: it leaves its cell now, and a note of it is not looked up again.
    pub(super) fn removed(&mut self, join: JoinSeq) {
        if self.all_dirty {
            return;
        }
        self.unfile(join);
        if !self.dirty.is_empty() {
            self.gone.insert(join);
        }
    }
    fn rebuild<T: Joined>(&mut self, items: &[T]) {
        self.cells.clear();
        self.at.clear();
        self.dirty.clear();
        self.gone.clear();
        self.all_dirty = false;
        for (index, e) in items.iter().enumerate() {
            if let Some(p) = e.grid_point() {
                let (join, cell) = (e.join_seq(), cell_of(p));
                self.cells.entry(cell).or_default().push(join);
                self.at.insert(join, (cell, index));
            }
        }
    }
    fn unfile(&mut self, join: JoinSeq) {
        if let Some((old, _)) = self.at.remove(&join)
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
        for &(join, hint) in &dirty {
            if self.gone.contains(&join) {
                continue;
            }
            let index = locate_near(items, join, hint).or_else(|| locate(join));
            let point = index.and_then(|i| Some((i, items[i].grid_point()?)));
            let Some((index, point)) = point else {
                self.unfile(join);
                continue;
            };
            let cell = cell_of(point);
            if let Some(filed) = self.at.get_mut(&join)
                && filed.0 == cell
            {
                filed.1 = index;
                continue;
            }
            self.unfile(join);
            self.cells.entry(cell).or_default().push(join);
            self.at.insert(join, (cell, index));
        }
        self.dirty = dirty;
        self.dirty.clear();
        self.gone.clear();
    }
    /// Where the entity `join` stands in `items`, when the grid has it filed and finds it at or before the index
    /// it was last found at. None says nothing about the list: the caller searches it. The grid's unfiled notes do
    /// not matter here: an index is only ever answered for the entity that carries `join`.
    pub(super) fn hinted<T: Joined>(&mut self, items: &[T], join: JoinSeq) -> Option<usize> {
        if self.all_dirty {
            return None;
        }
        let filed = self.at.get_mut(&join)?;
        let index = locate_near(items, join, filed.1)?;
        filed.1 = index;
        Some(index)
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
                        let filed = self.at.get_mut(&join);
                        let hint = filed.as_ref().map_or(usize::MAX, |filed| filed.1);
                        match locate_near(items, join, hint).or_else(|| locate(join)) {
                            Some(i) => {
                                if let Some(filed) = filed {
                                    filed.1 = i;
                                }
                                found.push(i);
                            }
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
        grid.note(items[1].join, 1, items.len());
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
            grid.note(items[0].join, 0, items.len());
        }
        assert_eq!(grid.dirty.len(), 1);
        for k in 0..200 {
            items[k % 2].at = [if k % 4 < 2 { 10.5 } else { 70.0 }, 0.0, 0.0];
            grid.note(items[k % 2].join, k % 2, items.len());
        }
        assert!(grid.all_dirty, "a log past the list's length starts over");
        // One item ends inside the query box, so a rebuild that dropped everything would be seen.
        items[0].at = [10.5, 0.0, 0.0];
        items[1].at = [70.0, 0.0, 0.0];
        assert_eq!(query(&mut grid, &items), Some(vec![0]));
    }

    /// The hinted search finds what the list's own search finds, wherever the hint points: at the entity, past it
    /// by the entities removed before it, before it, beyond the end, and for a join that is not there.
    #[test]
    fn the_hinted_search_answers_as_the_plain_one() {
        let items: Vec<Point> = (0..300)
            .map(|n| Point {
                join: JoinSeq(10 + 3 * n),
                at: [0.0; 3],
            })
            .collect();
        for join in 0..940 {
            let join = JoinSeq(join);
            let want = items.iter().position(|p| p.join == join);
            for hint in [0, 1, 2, 7, 50, 149, 150, 151, 298, 299, 300, 5000] {
                let got = locate_near(&items, join, hint);
                // A hint before the entity says nothing; every other answer is the plain one.
                if got.is_some() || want.is_none_or(|i| i <= hint.min(299)) {
                    assert_eq!(got, want, "join {join:?} hint {hint}");
                }
            }
        }
        assert_eq!(locate_near::<Point>(&[], JoinSeq(1), 0), None);
    }

    /// A filed entity is found where it stands through the grid's hint, also after entities before it left, and
    /// an entity the grid does not know, or a grid waiting for a rebuild, answers nothing.
    #[test]
    fn the_grid_answers_where_a_filed_entity_stands() {
        let mut items = points(&[10.0, 10.5, 11.0, 11.5, 300.0]);
        let mut grid = JoinGrid::unbuilt();
        assert_eq!(grid.hinted(&items, items[2].join), None, "not built yet");
        query(&mut grid, &items);
        for (i, p) in items.iter().enumerate() {
            assert_eq!(grid.hinted(&items, p.join), Some(i));
        }
        let gone = items.remove(0).join;
        grid.removed(gone);
        assert_eq!(grid.hinted(&items, gone), None);
        for (i, p) in items.iter().enumerate() {
            assert_eq!(grid.hinted(&items, p.join), Some(i));
        }
        assert_eq!(grid.hinted(&items, JoinSeq(9999)), None);
        grid.all_dirty = true;
        assert_eq!(grid.hinted(&items, items[1].join), None);
    }

    /// A removed entity leaves its cell at once, so no query looks for it again, and the entities behind it are
    /// found one place earlier; a note of the removed entity is skipped.
    #[test]
    fn a_removal_is_filed_at_once() {
        let mut items = points(&[10.0, 10.5, 11.0, 11.5]);
        let mut grid = JoinGrid::unbuilt();
        assert_eq!(query(&mut grid, &items), Some(vec![0, 1, 2, 3]));
        grid.note(items[1].join, 1, items.len());
        let gone = items.remove(1).join;
        grid.removed(gone);
        assert!(!grid.at.contains_key(&gone));
        // The list's own search is not asked for a join that left: it would panic here.
        let locate = |join| -> Option<usize> { panic!("asked the list for {join:?}") };
        assert_eq!(
            grid.indices(&items, locate, [9.0, -1.0, -1.0], [12.0, 1.0, 1.0], 0.5),
            Some(vec![0, 1, 2])
        );
        assert!(grid.gone.is_empty() && grid.dirty.is_empty());
    }

    #[test]
    fn nearby_rows_keep_storage_order_and_forget_every_displaced_position() {
        use crate::join_seq::{JoinList, residency};

        let journal = residency::Journal::default();
        let mut list: JoinList<Point> = JoinList::default();
        let owner = residency::Owner {
            dimension: mod_api::DimensionKey::OVERWORLD,
            kind: residency::Kind::Tnt,
        };
        list.bind_residency(&journal, owner, |p| (p.join.0 as u32, p.join));
        let points = (1..=4800).map(|n| Point {
            join: JoinSeq::next(),
            at: [
                (n % 107) as f64 - 53.5,
                ((n / 107) % 17) as f64,
                (n % 7) as f64,
            ],
        });
        list.extend(points);
        let center = [-0.5, 8.0, 2.0];
        let query = |list: &JoinList<Point>| list.nearby_indices(center, 8.0);
        let check = |list: &JoinList<Point>| {
            let inside = |i: usize| {
                list[i]
                    .at
                    .iter()
                    .zip(center)
                    .map(|(v, c)| (v - c) * (v - c))
                    .sum::<f64>()
                    <= 64.0
            };
            let rows = query(list).expect("front run is indexed");
            assert!(rows.len() < list.len() / 2);
            let selected: Vec<_> = rows.into_iter().filter(|&i| inside(i)).collect();
            let expected: Vec<_> = (0..list.len()).filter(|&i| inside(i)).collect();
            assert_eq!(selected, expected);
        };
        let start = |list: &mut JoinList<Point>| {
            assert!(query(list).is_none());
            for _ in 0..3 {
                list.remove(0);
            }
            check(list);
        };
        start(&mut list);
        for i in 0..133 {
            list[0].at = center;
            list.remove(0);
            if i % 9 == 0 {
                check(&list);
            }
        }
        let before = list.stamp();
        list.update_stationary(73, |_| {});
        assert_ne!(before, list.stamp());
        check(&list);
        list.update_stationary(271, |p| p.at = center);
        start(&mut list);
        list[0].at = center;
        start(&mut list);
        list.remove(139);
        start(&mut list);
        // Removing a newly inserted first row cannot undo a move of
        // the original first row that is still present.
        list[0].at = center;
        list.insert(
            0,
            Point {
                join: JoinSeq::UNJOINED,
                at: center,
            },
        );
        list.remove(0);
        assert!(query(&list).is_none());
        start(&mut list);
        list[145].at = [-8.5, 8.0, 2.0];
        start(&mut list);
        assert!(list.nearby_indices(center, 8.01).is_none());
        assert!(list.nearby_indices([f64::NAN; 3], 8.0).is_none());
        list.retain(|_| true);
        assert!(query(&list).is_none());
    }
}
