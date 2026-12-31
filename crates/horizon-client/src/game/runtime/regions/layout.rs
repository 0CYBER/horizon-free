//! Section-grid layout and spatial clustering for region partitioning.

use crate::game::region_map::{Area, Kind};
use horizon_core::fast_hash::FxHashMap;
use std::sync::atomic::Ordering;

/// Chunks per side of a region section, as a shift: 2^2 = 4.
pub(in crate::game) const SECTION_SHIFT: i32 = 2;
/// Ticking sections this many sections apart or closer are one region.
pub(in crate::game) const MERGE_RADIUS: i32 = 2;
/// How much further apart than a merge needs a region's parts must be before it splits itself, in sections: the
/// gap between the two keeps a player who walks to and fro across the merge distance from splitting and merging
/// their region at every step, each split and merge moving all its chunks, entities and players (#16273).
pub(in crate::game) const SPLIT_SLACK: i32 = 2;

/// Which region each loaded chunk belongs to.
pub(in crate::game) struct Regions {
    /// The region of each owned section.
    pub(super) owned: FxHashMap<(i32, i32), usize>,
    /// How many regions the level has.
    pub count: usize,
    /// The sections each region owns (`owned` by region): a split restricted to one region reads only these, not
    /// the level's every chunk.
    pub(super) by_region: Vec<Vec<(i32, i32)>>,
    /// `owned` as a flat table over the sections' bounds, when that is small enough: every split of the level asks
    /// for each chunk's and entity's region (tens of thousands a tick), one array read each.
    grid: Option<Grid>,
    /// The kind of each section a region owns (`by_region` with its kinds): what a region claims in the
    /// [`SectionMap`] when it is lent.
    pub(super) kinds: Vec<Area>,
    /// Added to the number of the first part a split makes, so the regions of a split made later keep ranges of
    /// their own for sub-ticks and block entity ids ([`Game::split_level`]).
    pub(super) band: usize,
    /// While one region is split out alone: the only region that owns anything (`usize::MAX`: all of them).
    /// Read by the thread that splits only.
    pub(super) only: std::sync::atomic::AtomicUsize,
}

/// The owned sections' regions in one array over their bounding box (`u16::MAX`: no region).
struct Grid {
    x0: i32,
    z0: i32,
    w: i32,
    h: i32,
    cells: Vec<u16>,
}

impl Grid {
    /// Sections in the table at most (4 M cells, 8 MB): players spread wider than that keep the map.
    const MAX_CELLS: i64 = 1 << 22;
    fn of(owned: &FxHashMap<(i32, i32), usize>) -> Option<Self> {
        if owned.is_empty() {
            return None;
        }
        let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for &(x, z) in owned.keys() {
            x0 = x0.min(x);
            z0 = z0.min(z);
            x1 = x1.max(x);
            z1 = z1.max(z);
        }
        let (w, h) = (
            i64::from(x1) - i64::from(x0) + 1,
            i64::from(z1) - i64::from(z0) + 1,
        );
        if w * h > Self::MAX_CELLS || owned.values().any(|&r| r >= usize::from(u16::MAX)) {
            return None;
        }
        let (w, h) = (w as i32, h as i32);
        let mut cells = vec![u16::MAX; (w * h) as usize];
        for (&(x, z), &r) in owned {
            cells[((z - z0) * w + (x - x0)) as usize] = r as u16;
        }
        Some(Self {
            x0,
            z0,
            w,
            h,
            cells,
        })
    }
    #[inline]
    fn get(&self, x: i32, z: i32) -> Option<usize> {
        let (dx, dz) = (x.wrapping_sub(self.x0), z.wrapping_sub(self.z0));
        if dx < 0 || dz < 0 || dx >= self.w || dz >= self.h {
            return None;
        }
        match self.cells[(dz * self.w + dx) as usize] {
            u16::MAX => None,
            r => Some(usize::from(r)),
        }
    }
}

/// How long the server waits for what a region that is let go had queued for the disk.
pub(super) const LAST_WRITES: std::time::Duration = std::time::Duration::from_secs(5);

pub(super) const TICKING: u8 = 1;
pub(super) const VIEW: u8 = 2;

impl Regions {
    /// The regions for the chunks that tick (`ticking`) and the players' chunks (`players`), each seeing `view`
    /// chunks around it (`view <= 0`: a player stands in a ticking section and sees nothing of its own).
    ///
    /// Only regions with a player in them are kept when there are players: a region without one gets no thread, its
    /// chunks tick with the rest no region owns.
    pub(in crate::game) fn new(
        ticking: impl IntoIterator<Item = (i32, i32)>,
        players: &[(i32, i32)],
        view: i32,
    ) -> Self {
        Self::with_anchors(ticking, players, view, &[])
    }

    /// [`Regions::new`] with areas that stay whole in one region: each anchor's chunk and the chunks within its
    /// radius (a raid's area, the End's island during its fight: game/runtime/region_level_data.rs). An anchor's
    /// sections join any region whose sections touch them, so a region that reaches into a raid's area merges
    /// with the raid's; an anchor no player is near keeps nothing (its region has no player).
    pub(in crate::game) fn with_anchors(
        ticking: impl IntoIterator<Item = (i32, i32)>,
        players: &[(i32, i32)],
        view: i32,
        anchors: &[((i32, i32), i32)],
    ) -> Self {
        Self::joined_within(ticking, players, view, anchors, 0)
    }

    /// [`Regions::with_anchors`] with sections up to `slack` sections further apart than a merge needs still one
    /// region: the cut a region splits itself by ([`SPLIT_SLACK`]). The sections and their kinds are the same;
    /// only how they group differs.
    pub(in crate::game) fn joined_within(
        ticking: impl IntoIterator<Item = (i32, i32)>,
        players: &[(i32, i32)],
        view: i32,
        anchors: &[((i32, i32), i32)],
        slack: i32,
    ) -> Self {
        let mut kind: FxHashMap<(i32, i32), u8> = FxHashMap::default();
        for (x, z) in ticking {
            kind.insert((x >> SECTION_SHIFT, z >> SECTION_SHIFT), TICKING);
        }
        for &(x, z) in players {
            if view <= 0 {
                kind.insert((x >> SECTION_SHIFT, z >> SECTION_SHIFT), TICKING);
                continue;
            }
            for sx in (x - view) >> SECTION_SHIFT..=(x + view) >> SECTION_SHIFT {
                for sz in (z - view) >> SECTION_SHIFT..=(z + view) >> SECTION_SHIFT {
                    kind.entry((sx, sz)).or_insert(VIEW);
                }
            }
        }
        for &((x, z), r) in anchors {
            for sx in (x - r) >> SECTION_SHIFT..=(x + r) >> SECTION_SHIFT {
                for sz in (z - r) >> SECTION_SHIFT..=(z + r) >> SECTION_SHIFT {
                    kind.entry((sx, sz)).or_insert(VIEW);
                }
            }
        }
        // The same numbering every tick for the same sections: regions in the order of their first section.
        let mut keys: Vec<(i32, i32)> = kind.keys().copied().collect();
        keys.sort_unstable();
        let mut region: FxHashMap<(i32, i32), usize> = FxHashMap::default();
        let mut count = 0;
        for start in keys {
            if region.contains_key(&start) {
                continue;
            }
            region.insert(start, count);
            let mut stack = vec![start];
            while let Some((x, z)) = stack.pop() {
                let mine = kind[&(x, z)];
                let reach = if mine == TICKING { MERGE_RADIUS } else { 1 } + slack;
                for dx in -reach..=reach {
                    for dz in -reach..=reach {
                        let next = (x + dx, z + dz);
                        let Some(&theirs) = kind.get(&next) else {
                            continue;
                        };
                        if region.contains_key(&next) {
                            continue;
                        }
                        let apart = dx.abs().max(dz.abs());
                        let joins = if mine == TICKING && theirs == TICKING {
                            apart <= MERGE_RADIUS + slack
                        } else {
                            apart <= 1 + slack
                        };
                        if joins {
                            region.insert(next, count);
                            stack.push(next);
                        }
                    }
                }
            }
            count += 1;
        }
        if !players.is_empty() {
            let mut has_player = vec![false; count];
            for &(x, z) in players {
                if let Some(&r) = region.get(&(x >> SECTION_SHIFT, z >> SECTION_SHIFT)) {
                    has_player[r] = true;
                }
            }
            if has_player.iter().any(|p| !p) {
                let mut renumber = vec![usize::MAX; count];
                let mut kept = 0;
                for (r, _) in has_player.iter().enumerate().filter(|(_, p)| **p) {
                    renumber[r] = kept;
                    kept += 1;
                }
                region.retain(|_, r| renumber[*r] != usize::MAX);
                for r in region.values_mut() {
                    *r = renumber[*r];
                }
                count = kept;
            }
        }
        let mut owned = FxHashMap::default();
        for (&(x, z), &r) in &region {
            if kind[&(x, z)] == TICKING {
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        owned.insert((x + dx, z + dz), r);
                    }
                }
            }
        }
        for (&key, &r) in &region {
            owned.insert(key, r);
        }
        let grid = Grid::of(&owned);
        let mut by_region: Vec<Vec<(i32, i32)>> = vec![Vec::new(); count];
        let mut kinds: Vec<Area> = vec![Area::default(); count];
        for (&key, &r) in &owned {
            by_region[r].push(key);
            kinds[r].insert(
                key,
                match kind.get(&key) {
                    Some(&TICKING) => Kind::Ticking,
                    Some(_) => Kind::View,
                    None => Kind::Ring,
                },
            );
        }
        Self {
            owned,
            count,
            by_region,
            grid,
            kinds,
            band: 0,
            only: std::sync::atomic::AtomicUsize::new(usize::MAX),
        }
    }

    /// The one region that owns `area`, split out alone: the layout of a region that is lent again, or carved out
    /// of another (`band`: see [`Regions::band`]).
    pub(in crate::game) fn for_area(area: &Area, band: usize) -> Self {
        let owned: FxHashMap<(i32, i32), usize> = area.keys().map(|&s| (s, 0)).collect();
        Self {
            by_region: vec![area.keys().copied().collect()],
            kinds: vec![area.clone()],
            owned,
            count: 1,
            grid: None,
            band,
            only: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// The sections region `k` owns, with their kinds.
    pub(in crate::game) fn area_of(&self, k: usize) -> Area {
        self.kinds.get(k).cloned().unwrap_or_default()
    }

    /// The region a split is restricted to, if it is ([`Regions::for_area`]).
    pub(super) fn only_region(&self) -> Option<usize> {
        match self.only.load(Ordering::Relaxed) {
            usize::MAX => None,
            k => Some(k),
        }
    }

    /// How many parts a split makes: one while it is restricted to a region (its chunks are number 0), else every
    /// region's.
    pub(in crate::game) fn parts(&self) -> usize {
        if self.only_region().is_some() {
            1
        } else {
            self.count
        }
    }

    /// Every chunk position in the sections region `k` owns: all the chunks it can hold, loaded or not.
    pub(in crate::game) fn chunk_keys(&self, k: usize) -> Vec<(i32, i32)> {
        let side = 1 << SECTION_SHIFT;
        let mut keys =
            Vec::with_capacity(self.by_region.get(k).map_or(0, Vec::len) << (2 * SECTION_SHIFT));
        for &(sx, sz) in self.by_region.get(k).into_iter().flatten() {
            for dx in 0..side {
                for dz in 0..side {
                    keys.push(((sx << SECTION_SHIFT) + dx, (sz << SECTION_SHIFT) + dz));
                }
            }
        }
        keys
    }

    /// The region that owns chunk `(x, z)`.
    #[inline]
    pub(in crate::game) fn of_chunk(&self, (x, z): (i32, i32)) -> Option<usize> {
        let (sx, sz) = (x >> SECTION_SHIFT, z >> SECTION_SHIFT);
        let r = match &self.grid {
            Some(g) => g.get(sx, sz),
            None => self.owned.get(&(sx, sz)).copied(),
        };
        match self.only.load(Ordering::Relaxed) {
            usize::MAX => r,
            k => r.filter(|&r| r == k).map(|_| 0),
        }
    }
}
