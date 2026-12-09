//! The rows of a [`GuestList`](super::GuestList) by where their boxes
//! (`Guest::bounds`) stand, for a box query that would otherwise test every row: the cramming check
//! (`LivingEntity.pushEntities`) asks it once for every player each tick, which made a crowd of n players
//! cost n² box tests.
//!
//! The index answers exactly what the walk answers: every row whose box meets the area, by the same test
//! (`Aabb::intersects` on the box `Guest::bounds` gives), only in no set order. It is built by the first query
//! after the rows' set or order changed (the list's `layout`), and brought up to date at each query from the
//! rows the list lent out for writing since the last one ([`GuestBoxes::note`], from `update` and `motion_mut`).
//! A row's box is made of its position, its sleeping, gliding, sneaking and flying flags and its body's pose,
//! dimensions and scale; the list lends none of those out mutably in any other way: `update_fields` (and
//! `update_fields_unseen`) must leave the position and the box's width and height as they are (a debug build checks
//! both), and its other borrows reach the inbox, the record, the typed acts, the anticheat state, the saved data, the
//! attachments, the menus, the advancements, the tracker, the still move and the hidden-from-tab set. A row that was
//! not noted still has the box it was filed with.
//!
//! A box is filed in the column (`CELL` wide along x and z) of its minimum corner; a query reads the columns
//! from its own minimum corner less the widest box filed (`reach`) to its maximum corner. A box wider than a
//! column, beyond `FAR` or not a number is kept apart and tested at every query, and an area beyond `FAR`, not a
//! number or wider than the rows are many is answered by the walk.
use super::Guest;
use crate::fast_hash::FxHashMap;
use horizon_core::geometry::{Aabb, Axis};

/// The edge of a column, in blocks: a power of two, so a coordinate's column is worked out exactly.
const CELL: f64 = 1.0;
/// Boxes and areas further out than this (or not numbers) are not filed in columns.
const FAR: f64 = 1.0e9;
/// Added to the reach so that the rounding of `min - reach` can never leave a column out.
const SLACK: f64 = 1.0e-3;
/// Up to this many rows a query tests each of them: building an index would cost more.
pub(super) const FEW: usize = 16;

/// Where a row is filed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Filed {
    Column(i32, i32),
    Apart,
}

/// The column a box is filed in, or `Apart`.
fn filed(b: Aabb) -> Filed {
    let (x0, z0) = (b.min(Axis::X), b.min(Axis::Z));
    let (x1, z1) = (b.max(Axis::X), b.max(Axis::Z));
    let near = |v: f64| v.abs() <= FAR;
    if !(near(x0) && near(z0) && near(x1) && near(z1)) || x1 - x0 > CELL || z1 - z0 > CELL {
        return Filed::Apart;
    }
    Filed::Column((x0 / CELL).floor() as i32, (z0 / CELL).floor() as i32)
}

/// How far a filed box reaches past its minimum corner along x or z.
fn width(b: Aabb) -> f64 {
    (b.max(Axis::X) - b.min(Axis::X)).max(b.max(Axis::Z) - b.min(Axis::Z))
}

/// Hands `f` every row whose box meets `area`, testing each one (what the index stands in for).
pub(super) fn walk(rows: &[Guest], area: Aabb, f: &mut impl FnMut(usize, &Guest)) {
    for (i, g) in rows.iter().enumerate() {
        if g.bounds().intersects(area) {
            f(i, g);
        }
    }
}

thread_local! {
    /// Whether this thread is inside a query, holding an index: a query from inside it must not wait for one.
    static QUERYING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether this thread is inside a query.
pub(super) fn querying() -> bool {
    QUERYING.get()
}

/// This thread is inside a query until the value is dropped (on an unwind too).
pub(super) struct Querying(bool);
impl Querying {
    pub(super) fn enter() -> Self {
        Self(QUERYING.replace(true))
    }
}
impl Drop for Querying {
    fn drop(&mut self) {
        QUERYING.set(self.0);
    }
}

/// The index of a list's rows by their boxes (see the module's text).
#[derive(Default)]
pub(super) struct GuestBoxes {
    /// The list's layout the index was built at; None: not built, and nothing is noted.
    built: Option<u64>,
    /// Each row's box as it was filed.
    boxes: Vec<Aabb>,
    /// Where each row is filed.
    filed: Vec<Filed>,
    columns: FxHashMap<(i32, i32), Vec<u32>>,
    apart: Vec<u32>,
    /// The widest box filed in a column since the index was built.
    reach: f64,
    /// How many columns hold each number of rows (`lens[k]`: the columns of `k` rows), and the most rows a column
    /// holds now: a bound on what a query can find without reading a column.
    lens: Vec<u32>,
    most: usize,
    /// The rows lent out for writing since the last query, once each.
    noted: Vec<u32>,
    seen: Vec<bool>,
}

impl GuestBoxes {
    /// Row `row` is lent out for writing: its box may change. Nothing to note before the index is built.
    #[inline]
    pub(super) fn note(&mut self, row: usize) {
        if self.built.is_none() {
            return;
        }
        if self.seen.len() <= row {
            self.seen.resize(row + 1, false);
        }
        if !std::mem::replace(&mut self.seen[row], true) {
            self.noted.push(row as u32);
        }
    }

    /// The index must be built again (it may be half-updated: a query panicked).
    pub(super) fn forget(&mut self) {
        self.built = None;
    }

    #[cfg(test)]
    fn is_built(&self) -> bool {
        self.built.is_some()
    }

    /// Hands `f` every row of `rows` (the list at `layout`) whose box meets `area`, in no set order: the rows
    /// [`walk`] hands it.
    pub(super) fn each_meeting(
        &mut self,
        rows: &[Guest],
        layout: u64,
        area: Aabb,
        f: &mut impl FnMut(usize, &Guest),
    ) {
        if rows.len() <= FEW {
            walk(rows, area, f);
            return;
        }
        self.refresh(rows, layout);
        let Some(((x0, z0), (x1, z1))) = self.span(area, rows.len()) else {
            walk(rows, area, f);
            return;
        };
        for x in x0..=x1 {
            for z in z0..=z1 {
                if let Some(list) = self.columns.get(&(x, z)) {
                    for &r in list {
                        let r = r as usize;
                        if self.boxes[r].intersects(area) {
                            f(r, &rows[r]);
                        }
                    }
                }
            }
        }
        for &r in &self.apart {
            let r = r as usize;
            if self.boxes[r].intersects(area) {
                f(r, &rows[r]);
            }
        }
    }

    /// At least as many rows as [`Self::each_meeting`] hands over for `area`, without reading a column: the
    /// columns it reads times the most rows a column holds, and the rows kept apart; all the rows where it walks.
    pub(super) fn at_most(&mut self, rows: &[Guest], layout: u64, area: Aabb) -> usize {
        if rows.len() <= FEW {
            return rows.len();
        }
        self.refresh(rows, layout);
        let Some(((x0, z0), (x1, z1))) = self.span(area, rows.len()) else {
            return rows.len();
        };
        // `span` keeps the columns to at most as many as the rows.
        let columns = (i64::from(x1) - i64::from(x0) + 1) * (i64::from(z1) - i64::from(z0) + 1);
        (columns as usize)
            .saturating_mul(self.most)
            .saturating_add(self.apart.len())
            .min(rows.len())
    }

    /// The columns a query of `area` reads, as `((x0, z0), (x1, z1))`; None when the walk answers instead.
    /// A filed box meets `area` only when its minimum corner is below the area's maximum and above the area's
    /// minimum less the box's width (at most `reach`).
    fn span(&self, area: Aabb, rows: usize) -> Option<((i32, i32), (i32, i32))> {
        let margin = self.reach + SLACK;
        let (lo_x, lo_z) = (area.min(Axis::X) - margin, area.min(Axis::Z) - margin);
        let (hi_x, hi_z) = (area.max(Axis::X), area.max(Axis::Z));
        let near = |v: f64| v.abs() <= FAR;
        if !(near(lo_x) && near(lo_z) && near(hi_x) && near(hi_z)) {
            return None;
        }
        let column = |v: f64| (v / CELL).floor() as i32;
        let (x0, z0, x1, z1) = (column(lo_x), column(lo_z), column(hi_x), column(hi_z));
        let (nx, nz) = (
            i64::from(x1) - i64::from(x0) + 1,
            i64::from(z1) - i64::from(z0) + 1,
        );
        if nx < 1 || nz < 1 || nx.saturating_mul(nz) > rows as i64 {
            return None;
        }
        Some(((x0, z0), (x1, z1)))
    }

    /// Builds the index afresh for a new layout, or files the noted rows again from their boxes now.
    fn refresh(&mut self, rows: &[Guest], layout: u64) {
        if self.built != Some(layout) || self.boxes.len() != rows.len() {
            self.build(rows, layout);
            return;
        }
        if self.noted.is_empty() {
            return;
        }
        let mut noted = std::mem::take(&mut self.noted);
        for &r in &noted {
            let r = r as usize;
            self.seen[r] = false;
            if r < rows.len() {
                self.file(r, rows[r].bounds());
            }
        }
        noted.clear();
        self.noted = noted;
    }

    fn build(&mut self, rows: &[Guest], layout: u64) {
        self.columns.clear();
        self.apart.clear();
        self.boxes.clear();
        self.filed.clear();
        self.noted.clear();
        self.seen.clear();
        self.lens.clear();
        self.most = 0;
        self.reach = 0.0;
        for (r, g) in rows.iter().enumerate() {
            let b = g.bounds();
            let at = filed(b);
            if let Filed::Column(..) = at {
                self.reach = self.reach.max(width(b));
            }
            self.put(r as u32, at);
            self.boxes.push(b);
            self.filed.push(at);
        }
        self.built = Some(layout);
    }

    /// Row `r`'s box is now `b`.
    fn file(&mut self, r: usize, b: Aabb) {
        let at = filed(b);
        self.boxes[r] = b;
        if let Filed::Column(..) = at {
            self.reach = self.reach.max(width(b));
        }
        let was = std::mem::replace(&mut self.filed[r], at);
        if was != at {
            self.take(r as u32, was);
            self.put(r as u32, at);
        }
    }

    /// Files row `row` at `at`.
    fn put(&mut self, row: u32, at: Filed) {
        match at {
            Filed::Column(x, z) => {
                let list = self.columns.entry((x, z)).or_default();
                list.push(row);
                let n = list.len();
                self.counted(n - 1, n);
            }
            Filed::Apart => self.apart.push(row),
        }
    }

    /// Takes row `row` out of `at`.
    fn take(&mut self, row: u32, at: Filed) {
        match at {
            Filed::Column(x, z) => {
                let Some(list) = self.columns.get_mut(&(x, z)) else {
                    return;
                };
                let Some(k) = list.iter().position(|&o| o == row) else {
                    return;
                };
                list.swap_remove(k);
                let n = list.len();
                if n == 0 {
                    self.columns.remove(&(x, z));
                }
                self.counted(n + 1, n);
            }
            Filed::Apart => {
                if let Some(k) = self.apart.iter().position(|&o| o == row) {
                    self.apart.swap_remove(k);
                }
            }
        }
    }

    /// A column went from `from` rows to `to` (one more or one fewer).
    fn counted(&mut self, from: usize, to: usize) {
        if self.lens.len() <= from.max(to) {
            self.lens.resize(from.max(to) + 1, 0);
        }
        if from > 0 {
            self.lens[from] -= 1;
        }
        if to > 0 {
            self.lens[to] += 1;
        }
        if to > self.most {
            self.most = to;
        }
        // Only one column lost one row: the most is then at most one fewer.
        if self.most > 0 && self.lens[self.most] == 0 {
            self.most -= 1;
        }
    }

    #[cfg(test)]
    fn check_counts(&self) {
        let most = self.columns.values().map(Vec::len).max().unwrap_or(0);
        assert_eq!(self.most, most, "the most rows a column holds");
        for (k, &n) in self.lens.iter().enumerate().skip(1) {
            let counted = self.columns.values().filter(|l| l.len() == k).count();
            assert_eq!(n as usize, counted, "columns of {k} rows");
        }
        let filed: usize = self.columns.values().map(Vec::len).sum::<usize>() + self.apart.len();
        assert_eq!(filed, self.boxes.len(), "every row filed once");
    }
}

#[cfg(test)]
mod tests {
    use super::super::GuestList;
    use super::*;
    use horizon_core::geometry::Vec3;

    fn guest(conn: u32, at: [f64; 3]) -> Guest {
        let (tx, _) = std::sync::mpsc::channel();
        Guest::new(
            super::super::super::Joined {
                conn,
                uuid: u128::from(conn) + 100,
                name: format!("guest{conn}"),
                properties: vec![],
                info: horizon_protocol::packets::configuration::ClientInformation::new(8),
                brand: "horizon".into(),
                sender: super::super::super::PlayerSender::new(tx, Default::default()),
                latency: Default::default(),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            conn as i32 + 10,
            at,
            8,
        )
    }

    /// A small deterministic generator (xorshift), so a failure repeats.
    struct Rng(u64);
    impl Rng {
        fn step(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.step() % n
        }
        fn unit(&mut self) -> f64 {
            (self.step() >> 11) as f64 / (1u64 << 53) as f64
        }
        /// A coordinate in a small crowded square, often on a column's edge.
        fn coord(&mut self) -> f64 {
            match self.below(10) {
                0 => (self.below(13) as f64) - 6.0,
                1 => (self.below(13) as f64) - 6.0 - 0.3,
                2 => (self.below(13) as f64) - 6.0 + 0.3,
                _ => self.unit() * 12.0 - 6.0,
            }
        }
        fn position(&mut self) -> [f64; 3] {
            match self.below(60) {
                0 => [f64::NAN, 64.0, 0.0],
                1 => [f64::INFINITY, 64.0, f64::NEG_INFINITY],
                2 => [2.0e9, 64.0, -3.0e9],
                3 => [-1.0e9 + 0.1, 64.0, 1.0e9 - 0.2],
                4 => [self.coord(), f64::NAN, self.coord()],
                _ => [self.coord(), 64.0 + self.below(3) as f64, self.coord()],
            }
        }
        fn area(&mut self) -> Aabb {
            if self.below(40) == 0 {
                let p = self.position();
                return Aabb::new(
                    Vec3::new(p[0], p[1], p[2]),
                    Vec3::new(p[0] + 0.6, p[1] + 1.8, p[2] + 0.6),
                );
            }
            let (x, y, z) = (self.coord(), 64.0 + self.unit() * 3.0, self.coord());
            let (w, h) = match self.below(6) {
                0 => (self.unit() * 8.0, self.unit() * 4.0),
                1 => (0.0, 0.0),
                _ => (0.6, 1.8),
            };
            Aabb::new(
                Vec3::new(x - w / 2.0, y, z - w / 2.0),
                Vec3::new(x + w / 2.0, y + h, z + w / 2.0),
            )
        }
    }

    fn answer(list: &GuestList, area: Aabb) -> Vec<usize> {
        let mut found = Vec::new();
        list.each_meeting(area, |i, g| {
            assert!(
                std::ptr::eq(g, &list[i]),
                "the guest handed over is the row's"
            );
            found.push(i);
        });
        found.sort_unstable();
        let before = found.len();
        found.dedup();
        assert_eq!(before, found.len(), "a row is handed over once");
        assert!(list.meeting_at_most(area) >= found.len(), "the bound holds");
        // Not while an outer query holds the index (a query inside a query).
        if let Ok(index) = list.boxes.try_lock()
            && index.built == Some(list.layout())
        {
            index.check_counts();
        }
        found
    }

    fn walked(list: &GuestList, area: Aabb) -> Vec<usize> {
        (list.iter().enumerate())
            .filter(|(_, g)| g.bounds().intersects(area))
            .map(|(i, _)| i)
            .collect()
    }

    /// Many guests moving, crouching, sleeping, gliding, flying, joining, leaving and being reordered, some far
    /// away or not at numbers, written through every way the list lends a row (and some writes that change
    /// nothing a box is made of): after each change, every query finds the rows the walk finds.
    #[test]
    fn the_index_finds_what_the_walk_finds_through_every_change() {
        for seed in 1..=12_u64 {
            let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ seed.wrapping_mul(0x2545_f491_4f6c_dd1d));
            let mut list = GuestList::default();
            let mut next = 0_u32;
            for _ in 0..(40 + rng.below(80)) {
                list.push(guest(next, rng.position()));
                next += 1;
            }
            for step in 0..600 {
                match rng.below(20) {
                    0 if list.len() > 2 => {
                        let i = rng.below(list.len() as u64) as usize;
                        let _ = list.remove(i);
                    }
                    1 => {
                        list.push(guest(next, rng.position()));
                        next += 1;
                    }
                    2 if list.len() > 2 => {
                        let i = list.len() - 1;
                        let _ = list.take_for_save(i);
                    }
                    3 if list.len() > 2 => {
                        let (a, b) = (rng.below(list.len() as u64), rng.below(list.len() as u64));
                        list.swap(a as usize, b as usize);
                    }
                    4 => {
                        // A write that changes no box.
                        let i = rng.below(list.len() as u64) as usize;
                        list.update(i, |g| g.food = g.food.wrapping_add(1) % 20);
                    }
                    5 => {
                        let i = rng.below(list.len() as u64) as usize;
                        list.update(i, |g| g.sleeping = !g.sleeping);
                    }
                    6 => {
                        let i = rng.below(list.len() as u64) as usize;
                        list.update(i, |g| g.fall_flying = !g.fall_flying);
                    }
                    7 => {
                        let i = rng.below(list.len() as u64) as usize;
                        list.update(i, |g| g.sneaking = !g.sneaking);
                    }
                    8 => {
                        let i = rng.below(list.len() as u64) as usize;
                        list.update(i, |g| g.abilities.flying = !g.abilities.flying);
                    }
                    9 => {
                        let i = rng.below(list.len() as u64) as usize;
                        list.update(i, |g| g.dead = !g.dead);
                    }
                    10 => {
                        // Lends that reach no field a box is made of.
                        let i = rng.below(list.len() as u64) as usize;
                        let conn = list[i].conn;
                        let _ = list.inbox_mut(i);
                        let _ = list.saved_data_mut(conn);
                        let _ = list.ender_items_mut(i);
                    }
                    11 => {
                        let i = rng.below(list.len() as u64) as usize;
                        let conn = list[i].conn;
                        let _ = list.motion_mut(conn);
                    }
                    12 => {
                        // A crowd walks: most rows move a little.
                        for i in 0..list.len() {
                            if rng.below(3) != 0 {
                                let d = [rng.unit() - 0.5, 0.0, rng.unit() - 0.5];
                                list.update(i, |g| {
                                    g.position =
                                        [g.position[0] + d[0], g.position[1], g.position[2] + d[2]]
                                });
                            }
                        }
                    }
                    _ => {
                        let i = rng.below(list.len() as u64) as usize;
                        let to = rng.position();
                        list.update(i, |g| g.position = to);
                    }
                }
                for _ in 0..4 {
                    let area = rng.area();
                    assert_eq!(
                        answer(&list, area),
                        walked(&list, area),
                        "seed {seed} step {step} area {area:?}"
                    );
                }
            }
        }
    }

    /// A list of a few rows is walked, and grows into an index that keeps answering as the walk does.
    #[test]
    fn a_small_list_is_walked_and_a_grown_one_indexed() {
        let mut list = GuestList::default();
        let area = Aabb::new(Vec3::new(-0.3, 64.0, -0.3), Vec3::new(0.3, 65.8, 0.3));
        for conn in 0..(FEW as u32 + 8) {
            list.push(guest(conn, [f64::from(conn % 3) * 0.25, 64.0, 0.0]));
            assert_eq!(answer(&list, area), walked(&list, area));
            assert_eq!(list.boxes.lock().unwrap().is_built(), list.len() > FEW);
        }
        list.update(3, |g| g.position = [40.0, 64.0, 40.0]);
        assert_eq!(answer(&list, area), walked(&list, area));
        assert!(!answer(&list, area).contains(&3));
    }

    /// A query from inside a query (or from another thread meanwhile) is answered by the walk, not a deadlock.
    #[test]
    fn a_query_inside_a_query_walks() {
        let mut list = GuestList::default();
        for conn in 0..40 {
            list.push(guest(conn, [f64::from(conn) * 0.1, 64.0, 0.0]));
        }
        let area = Aabb::new(Vec3::new(0.0, 64.0, -0.3), Vec3::new(1.0, 65.0, 0.3));
        let mut inner = Vec::new();
        list.each_meeting(area, |_, _| inner.push(answer(&list, area)));
        assert!(!inner.is_empty());
        for found in inner {
            assert_eq!(found, walked(&list, area));
        }
    }
}
