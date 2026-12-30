//! The levels kept up to date as tickets come, go and move, instead of rebuilt from every ticket.
//!
//! Each chunk holds three strengths, each the largest of `source - distance` over its field's
//! sources, spread one chunk at a time to the eight neighbours:
//! - the players' field: every player's chunk is a source of `reach + 1`, so a chunk's strength
//!   says how far the nearest player is, and both of a player's levels follow from that distance
//!   (loading flat to the view distance, simulation one more a chunk);
//! - the other tickets' field: forced chunks, `PORTAL` tickets, the dragon arena and each chunk of
//!   a viewed `Ticking` area's square, each a source of `UNLOADED - level`, so that the strength
//!   is `UNLOADED` less the lowest level there. A viewed area's square is a level-31 source on
//!   every chunk of it: the nearest of them is the distance past the square that the area's level
//!   rises by;
//! - the loading-only field: a `PLAYER_SPAWN` ticket spreads like a portal but cannot lower the
//!   simulation level.
//!
//! A viewed `Loaded` area is `FULL` over its square and nothing past it: each chunk counts the
//! ones over it.
//!
//! A source added or raised spreads its strength outward. One removed or lowered clears what
//! only it held, highest strength first, so that every neighbour that is still held by
//! another source is known by the time a chunk is checked, and then the chunks around what was
//! cleared spread back in. Only the chunks whose strength changes are written, and the levels map
//! is written only where a chunk's levels changed.
use super::{
    ENTITY_TICKING, FULL, GRID_CELLS, LevelChange, Map, NONE, Sources, Tiled, UNLOADED,
    ViewedTicket, reach,
};
use crate::fast_hash::FxHashMap;

const PLAYER: usize = 0;
const OTHER: usize = 1;
const LOADING_ONLY: usize = 2;
const FIELDS: usize = 3;
/// Strengths are below this: a player's is at most `reach + 1` (35), another ticket's at most
/// `UNLOADED` (34).
const BUCKETS: usize = 64;
/// How far past the tickets a new grid reaches, so that a player walking on does not lay it out
/// again at every chunk.
const SLACK: i64 = 8;

const ENTITY_TICKING_STRENGTH: u8 = UNLOADED - ENTITY_TICKING;
const ARENA_STRENGTH: u8 = (UNLOADED as i32 - super::ARENA_LEVEL) as u8;

/// The strength of a ticket of `level` in the other tickets' field, `None` for a level that
/// leaves every chunk unloaded.
fn strength(level: i32) -> Option<u8> {
    (level < i32::from(UNLOADED))
        .then(|| (i32::from(UNLOADED) - level).min(BUCKETS as i32 - 1) as u8)
}

#[derive(Clone, Copy, Default)]
struct Cell {
    /// Each field's strength here.
    strength: [u8; FIELDS],
    /// Each field's strongest source on this chunk itself.
    source: [u8; FIELDS],
    /// How many viewed `Loaded` areas or compact-loader border rings cover it.
    loaded: u16,
    /// How many compact loaders cover it as `ENTITY_TICKING` without
    /// propagating a `BLOCK_TICKING` ring beyond their square.
    entity_ticking: u16,
    /// Changed in this update: its levels before are in `Propagated::touched`.
    touched: bool,
}

impl Cell {
    fn live(&self) -> bool {
        self.strength != [0; FIELDS]
            || self.source != [0; FIELDS]
            || self.loaded != 0
            || self.entity_ticking != 0
    }
}

/// One chunk's ticket strengths in one field, packed into a word: up to eight
/// non-zero strengths (every strength a ticket source spreads is in `1..=63`),
/// one byte each, least significant first, zero padded. A chunk a ticket sits
/// on ordinarily carries one strength (a player, a forced chunk, a portal or
/// the arena) or a few (overlapping viewed areas), so the list fits the word
/// and the map needs no allocation per source chunk, where a `Vec<u8>` per
/// entry allocated once per source. Chunks with more sources than fit spill to
/// `Propagated::overflow`, marked with every byte set: a word no packed list
/// can hold, because no strength reaches 255.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct SourceList(u64);

const SPILLED: u64 = u64::MAX;
const INLINE_SOURCES: usize = 8;

impl SourceList {
    fn one(strength: u8) -> Self {
        debug_assert!(strength > 0, "a zero strength packs as an empty slot");
        Self(u64::from(strength))
    }
    fn count(&self) -> usize {
        self.0.to_le_bytes().iter().take_while(|&&b| b != 0).count()
    }
    fn at(&self, i: usize) -> u8 {
        (self.0 >> (8 * i)) as u8
    }
    fn max(&self) -> u8 {
        self.0.to_le_bytes().iter().copied().max().unwrap_or(0)
    }
    /// Adds a strength if one more fits inline.
    fn push(&mut self, strength: u8) -> bool {
        debug_assert!(strength > 0, "a zero strength packs as an empty slot");
        let n = self.count();
        if n >= INLINE_SOURCES {
            return false;
        }
        self.0 |= u64::from(strength) << (8 * n);
        true
    }
    /// Removes one instance, swapping the last into its place.
    fn remove(&mut self, strength: u8) -> bool {
        let n = self.count();
        let Some(i) = (0..n).find(|&i| self.at(i) == strength) else {
            return false;
        };
        let last = self.at(n - 1);
        self.0 &= !(0xffu64 << (8 * (n - 1)));
        if i != n - 1 {
            // Clear the removed strength's byte first: OR-ing `last` into it
            // would merge the two strengths instead of replacing one.
            self.0 &= !(0xffu64 << (8 * i));
            self.0 |= u64::from(last) << (8 * i);
        }
        true
    }
    fn is_empty(&self) -> bool {
        self.0 == 0
    }
}

/// What turns strengths into levels: one level's distances and whether changes are recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Params {
    view: i32,
    player_sim: i32,
    reach: i32,
    recording: bool,
}

impl Params {
    pub(super) fn new(s: &Sources, recording: bool) -> Self {
        let (view, player_sim, reach) = reach(s, recording);
        Self {
            view,
            player_sim,
            reach,
            recording,
        }
    }
    /// The lowest strength a source spreads to its neighbours: a player's reaches its `reach`,
    /// another ticket's `BLOCK_TICKING`, or `FULL` while the changes are recorded. A source
    /// weaker than that still holds its own chunk.
    fn floor(&self, field: usize) -> u8 {
        if field == PLAYER || self.recording {
            1
        } else {
            2
        }
    }
    /// A chunk's (loading, simulation) levels.
    fn levels(&self, c: &Cell) -> (u8, u8) {
        let (mut loading, mut sim) = (i32::from(UNLOADED), i32::from(UNLOADED));
        if c.strength[PLAYER] > 0 {
            let d = self.reach + 1 - i32::from(c.strength[PLAYER]);
            loading = loading.min(i32::from(ENTITY_TICKING) + (d - self.view).max(0));
            sim = sim.min(self.player_sim + d);
        }
        if c.strength[OTHER] > 0 {
            let level = i32::from(UNLOADED) - i32::from(c.strength[OTHER]);
            loading = loading.min(level);
            sim = sim.min(level);
        }
        loading = loading.min(i32::from(UNLOADED - c.strength[LOADING_ONLY]));
        if c.entity_ticking > 0 {
            loading = loading.min(i32::from(ENTITY_TICKING));
            sim = sim.min(i32::from(ENTITY_TICKING));
        }
        if c.loaded > 0 {
            loading = loading.min(i32::from(FULL));
        }
        (loading as u8, sim as u8)
    }
}

struct Tile {
    key: (i32, i32),
    cells: Box<[Cell; 256]>,
    /// How many of its cells are live: none, and the tile goes.
    live: u16,
}

impl Clone for Tile {
    fn clone(&self) -> Self {
        Self {
            key: self.key,
            cells: self.cells.clone(),
            live: self.live,
        }
    }

    fn clone_from(&mut self, from: &Self) {
        self.key = from.key;
        self.cells.clone_from(&from.cells);
        self.live = from.live;
    }
}

/// The chunks' strengths in 16×16 tiles. The last tile found is kept at hand for each parity
/// of its coordinates: a spread walks from a chunk to its neighbours, in the same tile or one
/// beside it, which never takes the same place.
#[derive(Clone, Default)]
struct Cells {
    index: FxHashMap<(i32, i32), u32>,
    tiles: Vec<Tile>,
    last: [Option<((i32, i32), u32)>; 4],
}

fn parity((x, z): (i32, i32)) -> usize {
    (x & 1 | (z & 1) << 1) as usize
}

fn split((x, z): (i32, i32)) -> ((i32, i32), usize) {
    ((x >> 4, z >> 4), ((z & 15) * 16 + (x & 15)) as usize)
}

fn neighbours((x, z): (i32, i32)) -> [(i32, i32); 8] {
    let (w, e, n, s) = (
        x.wrapping_sub(1),
        x.wrapping_add(1),
        z.wrapping_sub(1),
        z.wrapping_add(1),
    );
    [
        (w, n),
        (x, n),
        (e, n),
        (w, z),
        (e, z),
        (w, s),
        (x, s),
        (e, s),
    ]
}

impl Cells {
    fn tile(&mut self, key: (i32, i32)) -> Option<usize> {
        let slot = &mut self.last[parity(key)];
        if let Some((k, i)) = *slot
            && k == key
        {
            return Some(i as usize);
        }
        let i = *self.index.get(&key)?;
        *slot = Some((key, i));
        Some(i as usize)
    }
    fn get(&mut self, pos: (i32, i32)) -> Cell {
        let (key, i) = split(pos);
        self.tile(key)
            .map_or_else(Cell::default, |t| self.tiles[t].cells[i])
    }
    /// The tile and cell of `pos`, the tile made if it has none.
    fn slot(&mut self, pos: (i32, i32)) -> (usize, usize) {
        let (key, i) = split(pos);
        let t = self.tile(key).unwrap_or_else(|| {
            let t = self.tiles.len();
            self.tiles.push(Tile {
                key,
                cells: Box::new([Cell::default(); 256]),
                live: 0,
            });
            self.index.insert(key, t as u32);
            self.last[parity(key)] = Some((key, t as u32));
            t
        });
        (t, i)
    }
    fn remove(&mut self, key: (i32, i32)) {
        let Some(i) = self.index.remove(&key) else {
            return;
        };
        self.tiles.swap_remove(i as usize);
        if let Some(moved) = self.tiles.get(i as usize) {
            self.index.insert(moved.key, i);
        }
        self.last = [None; 4];
    }
}

/// Visits the old and new elements of two sorted lists that only one holds, as many times as
/// it holds them more: `true` for an added one.
fn diff<T: Ord + Copy>(old: &[T], new: &[T], mut visit: impl FnMut(T, bool)) {
    let (mut i, mut j) = (0, 0);
    loop {
        match (old.get(i), new.get(j)) {
            (Some(a), Some(b)) if a == b => (i, j) = (i + 1, j + 1),
            (Some(&a), Some(b)) if a < *b => {
                visit(a, false);
                i += 1;
            }
            (_, Some(&b)) => {
                visit(b, true);
                j += 1;
            }
            (Some(&a), None) => {
                visit(a, false);
                i += 1;
            }
            (None, None) => break,
        }
    }
}

/// The tickets' fields, the chunks an update changed and the work lists that spread them.
#[derive(Clone)]
pub(super) struct Propagated {
    params: Params,
    cells: Cells,
    /// Each field's sources by chunk: the strengths of the tickets there.
    sources: [FxHashMap<(i32, i32), SourceList>; FIELDS],
    /// Chunks whose sources did not fit their `SourceList`, with all of them:
    /// their packed word in `sources` is `SPILLED`.
    overflow: [FxHashMap<(i32, i32), Vec<u8>>; FIELDS],
    /// The chunks whose sources changed since the last spread.
    pending: [Vec<(i32, i32)>; FIELDS],
    /// Each chunk this update changed, with its levels before.
    touched: Vec<((i32, i32), (u8, u8))>,
    /// Chunks to spread from, by their strength.
    raise: Vec<Vec<(i32, i32)>>,
    /// Chunks that may have lost what held them, by their strength.
    lower: Vec<Vec<(i32, i32)>>,
}

impl Default for Propagated {
    fn default() -> Self {
        Self::new(Params::default())
    }
}

impl Propagated {
    /// Copies the previous propagation into an idle region, reusing its tile allocations. Both
    /// fields have finished their updates, so their work lists are empty and keep their capacity.
    pub(super) fn copy_finished_from(&mut self, from: &Self) {
        self.params = from.params;
        self.cells.index.clone_from(&from.cells.index);
        self.cells.tiles.clone_from(&from.cells.tiles);
        self.cells.last = from.cells.last;
        for field in 0..FIELDS {
            self.sources[field].clone_from(&from.sources[field]);
            self.overflow[field].clone_from(&from.overflow[field]);
        }
    }

    pub(super) fn new(params: Params) -> Self {
        Self {
            params,
            cells: Cells::default(),
            sources: Default::default(),
            overflow: Default::default(),
            pending: Default::default(),
            touched: Vec::new(),
            raise: vec![Vec::new(); BUCKETS],
            lower: vec![Vec::new(); BUCKETS],
        }
    }

    /// Changes a chunk, keeping its levels before the first change of this update.
    fn edit(&mut self, pos: (i32, i32), change: impl FnOnce(&mut Cell)) {
        let (t, i) = self.cells.slot(pos);
        let tile = &mut self.cells.tiles[t];
        let cell = &mut tile.cells[i];
        if !cell.touched {
            cell.touched = true;
            self.touched.push((pos, self.params.levels(cell)));
        }
        let was = cell.live();
        change(cell);
        match (was, cell.live()) {
            (false, true) => tile.live += 1,
            (true, false) => tile.live -= 1,
            _ => {}
        }
    }

    fn source(&mut self, field: usize, pos: (i32, i32), strength: u8, added: bool) {
        if added {
            match self.sources[field].get(&pos).copied() {
                None => {
                    self.sources[field].insert(pos, SourceList::one(strength));
                }
                Some(list) if list.0 == SPILLED => {
                    self.overflow[field].entry(pos).or_default().push(strength);
                }
                Some(mut list) => {
                    if list.push(strength) {
                        self.sources[field].insert(pos, list);
                    } else {
                        // Nine or more sources on one chunk: keep them all in the
                        // overflow list the packed word now points at.
                        let mut all: Vec<u8> = (0..INLINE_SOURCES).map(|i| list.at(i)).collect();
                        all.push(strength);
                        self.overflow[field].insert(pos, all);
                        self.sources[field].insert(pos, SourceList(SPILLED));
                    }
                }
            }
            self.pending[field].push(pos);
            return;
        }
        match self.sources[field].get(&pos).copied() {
            Some(list) if list.0 == SPILLED => {
                let emptied = self.overflow[field].get_mut(&pos).and_then(|all| {
                    let i = all.iter().position(|&s| s == strength)?;
                    all.swap_remove(i);
                    Some(all.is_empty())
                });
                match emptied {
                    Some(false) => self.pending[field].push(pos),
                    Some(true) => {
                        self.sources[field].remove(&pos);
                        self.overflow[field].remove(&pos);
                        self.pending[field].push(pos);
                    }
                    None => {
                        debug_assert!(false, "removing a source that was never added at {pos:?}")
                    }
                }
            }
            Some(mut list) => {
                if list.remove(strength) {
                    if list.is_empty() {
                        self.sources[field].remove(&pos);
                    } else {
                        self.sources[field].insert(pos, list);
                    }
                    self.pending[field].push(pos);
                } else {
                    debug_assert!(false, "removing a source that was never added at {pos:?}");
                }
            }
            None => {
                debug_assert!(false, "removing a source that was never added at {pos:?}")
            }
        }
    }

    fn viewed(&mut self, t: ViewedTicket, added: bool) {
        let ((cx, cz), r) = (t.center, t.radius);
        for z in cz - r..=cz + r {
            for x in cx - r..=cx + r {
                if t.ticking {
                    self.source(OTHER, (x, z), ENTITY_TICKING_STRENGTH, added);
                } else {
                    self.edit((x, z), |c| {
                        c.loaded = if added { c.loaded + 1 } else { c.loaded - 1 }
                    });
                }
            }
        }
    }

    fn compact(&mut self, t: super::CompactTicket, added: bool) {
        let ((cx, cz), r) = (t.center, i32::from(t.radius));
        let full = t.reach();
        for dz in -full..=full {
            for dx in -full..=full {
                let pos = (cx.wrapping_add(dx), cz.wrapping_add(dz));
                if dx.abs() <= r && dz.abs() <= r {
                    self.edit(pos, |c| {
                        c.entity_ticking = if added {
                            c.entity_ticking + 1
                        } else {
                            c.entity_ticking - 1
                        };
                    });
                } else {
                    self.edit(pos, |c| {
                        c.loaded = if added { c.loaded + 1 } else { c.loaded - 1 };
                    });
                }
            }
        }
    }

    /// Turns the change from `old` tickets to `new` ones into sources added and removed. The
    /// two share their distances; `Sources::default()` as `old` adds every ticket of `new`.
    pub(super) fn apply(&mut self, old: &Sources, new: &Sources) {
        let player = (self.params.reach + 1) as u8;
        diff(&old.players, &new.players, |p, added| {
            self.source(PLAYER, p, player, added)
        });
        diff(&old.forced, &new.forced, |p, added| {
            self.source(OTHER, p, ENTITY_TICKING_STRENGTH, added)
        });
        diff(&old.compact, &new.compact, |t, added| {
            self.compact(t, added)
        });
        diff(&old.portal, &new.portal, |(p, level), added| {
            if let Some(s) = strength(level) {
                self.source(OTHER, p, s, added);
            }
        });
        diff(old.dragon.as_slice(), new.dragon.as_slice(), |p, added| {
            self.source(OTHER, p, ARENA_STRENGTH, added)
        });
        diff(&old.viewed, &new.viewed, |t, added| self.viewed(t, added));
    }

    pub(super) fn apply_spawn(&mut self, old: &[(i32, i32)], new: &[(i32, i32)]) {
        const SPAWN_STRENGTH: u8 = UNLOADED - super::PLAYER_SPAWN_LEVEL as u8;
        diff(old, new, |p, added| {
            self.source(LOADING_ONLY, p, SPAWN_STRENGTH, added)
        });
    }

    /// Spreads the sources changed since the last call.
    pub(super) fn propagate(&mut self) {
        for field in [PLAYER, OTHER, LOADING_ONLY] {
            if self.pending[field].is_empty() {
                continue;
            }
            let mut pending = std::mem::take(&mut self.pending[field]);
            let mut lowered = Vec::new();
            for &pos in &pending {
                let new = match self.sources[field].get(&pos).copied() {
                    Some(list) if list.0 == SPILLED => self.overflow[field]
                        .get(&pos)
                        .and_then(|all| all.iter().copied().max())
                        .unwrap_or(0),
                    Some(list) => list.max(),
                    None => 0,
                };
                let cell = self.cells.get(pos);
                let old = cell.source[field];
                if new == old {
                    continue;
                }
                self.edit(pos, |c| c.source[field] = new);
                if new > cell.strength[field] {
                    self.edit(pos, |c| c.strength[field] = new);
                    self.raise[usize::from(new)].push(pos);
                } else if new < old && cell.strength[field] == old {
                    lowered.push(pos);
                }
            }
            pending.clear();
            self.pending[field] = pending;
            // What the new sources give first, so that a chunk a source moved away from is
            // already held by where it went, and only what it alone held is cleared.
            self.spread(field);
            for pos in lowered {
                let cell = self.cells.get(pos);
                if cell.strength[field] > cell.source[field] {
                    self.lower[usize::from(cell.strength[field])].push(pos);
                }
            }
            self.clear(field);
            self.spread(field);
        }
    }

    /// Raises each neighbour of a queued chunk to one less than it, strongest first so that
    /// each chunk is raised once.
    fn spread(&mut self, field: usize) {
        let floor = self.params.floor(field);
        for level in (1..BUCKETS).rev() {
            while let Some(pos) = self.raise[level].pop() {
                let s = level as u8;
                if self.cells.get(pos).strength[field] != s || s - 1 < floor {
                    continue;
                }
                for n in neighbours(pos) {
                    if self.cells.get(n).strength[field] < s - 1 {
                        self.edit(n, |c| c.strength[field] = s - 1);
                        self.raise[level - 1].push(n);
                    }
                }
            }
        }
    }

    /// Clears each queued chunk that neither its own source nor a stronger neighbour holds any
    /// more, and queues what it may have held. Strongest first: every chunk stronger than one
    /// being checked is settled by then. What stays queues to spread back into the cleared ones.
    fn clear(&mut self, field: usize) {
        let floor = self.params.floor(field);
        for level in (1..BUCKETS).rev() {
            while let Some(pos) = self.lower[level].pop() {
                let s = level as u8;
                let cell = self.cells.get(pos);
                if cell.strength[field] != s {
                    continue;
                }
                let around = neighbours(pos);
                if cell.source[field] >= s
                    || (s >= floor
                        && around
                            .iter()
                            .any(|&n| self.cells.get(n).strength[field] > s))
                {
                    self.raise[level].push(pos);
                    continue;
                }
                let own = cell.source[field];
                self.edit(pos, |c| c.strength[field] = own);
                if own > 0 {
                    self.raise[usize::from(own)].push(pos);
                }
                for n in around {
                    let v = self.cells.get(n).strength[field];
                    if v == 0 {
                        continue;
                    }
                    if v + 1 == s && v >= floor {
                        self.lower[usize::from(v)].push(n);
                    } else {
                        self.raise[usize::from(v)].push(n);
                    }
                }
            }
        }
    }

    /// Writes each chunk this update changed into `map` and, with `changes`, keeps each one
    /// whose loading level changed, by chunk. Tiles nothing holds any more go.
    pub(super) fn finish(
        &mut self,
        mut map: Option<&mut Map>,
        mut changes: Option<&mut Vec<LevelChange>>,
    ) {
        let start = changes.as_deref().map_or(0, Vec::len);
        let mut emptied = Vec::new();
        let mut touched = std::mem::take(&mut self.touched);
        for &(pos, old) in &touched {
            let (key, i) = split(pos);
            let t = self.cells.tile(key).expect("a changed chunk's tile");
            let tile = &mut self.cells.tiles[t];
            tile.cells[i].touched = false;
            let new = self.params.levels(&tile.cells[i]);
            if tile.live == 0 {
                emptied.push(key);
            }
            if new == old {
                continue;
            }
            if let Some(map) = map.as_deref_mut() {
                map.set(pos, new);
            }
            if let Some(changes) = changes.as_deref_mut()
                && new.0 != old.0
            {
                changes.push(LevelChange {
                    chunk: pos,
                    old: old.0,
                    new: new.0,
                });
            }
        }
        touched.clear();
        self.touched = touched;
        if let Some(changes) = changes {
            changes[start..].sort_unstable_by_key(|c| c.chunk);
        }
        emptied.sort_unstable();
        emptied.dedup();
        for key in emptied {
            self.cells.remove(key);
            if let Some(Map::Tiled(Tiled(tiles))) = map.as_deref_mut() {
                tiles.remove(&key);
            }
        }
    }

    /// A map laid out for tickets within `bounds` (`None`: no tickets) when `current` does not
    /// suit them: a grid over the box while it is small, with room to move in, and one that
    /// shrinks again once they gather; tiles once they spread too far for one. `None` keeps
    /// `current`. Lays out what the fields hold now.
    pub(super) fn fit(
        &mut self,
        current: Option<&Map>,
        bounds: Option<(i64, i64, i64, i64)>,
    ) -> Option<Map> {
        let area = |(x0, z0, x1, z1): (i64, i64, i64, i64)| ((x1 - x0 + 1) * (z1 - z0 + 1)) as u64;
        let fits = |b: (i64, i64, i64, i64)| {
            area(b) <= GRID_CELLS
                && b.0 >= i64::from(i32::MIN)
                && b.1 >= i64::from(i32::MIN)
                && b.2 <= i64::from(i32::MAX)
                && b.3 <= i64::from(i32::MAX)
        };
        let Some(b) = bounds.filter(|&b| fits(b)) else {
            return match current {
                Some(Map::Tiled(_)) => None,
                _ => Some(self.tiled()),
            };
        };
        let roomy = (b.0 - SLACK, b.1 - SLACK, b.2 + SLACK, b.3 + SLACK);
        if let Some(&Map::Grid {
            x0,
            z0,
            width,
            depth,
            ..
        }) = current
        {
            let (gx, gz) = (i64::from(x0), i64::from(z0));
            let g = (gx, gz, gx + i64::from(width) - 1, gz + i64::from(depth) - 1);
            if g.0 <= b.0 && g.1 <= b.1 && g.2 >= b.2 && g.3 >= b.3 && area(g) <= 4 * area(roomy) {
                return None;
            }
        }
        Some(self.grid(if fits(roomy) { roomy } else { b }))
    }

    fn grid(&mut self, (x0, z0, x1, z1): (i64, i64, i64, i64)) -> Map {
        let (width, depth) = ((x1 - x0 + 1) as usize, (z1 - z0 + 1) as usize);
        let mut cells = vec![NONE; width * depth].into_boxed_slice();
        for tile in &self.cells.tiles {
            let (bx, bz) = (i64::from(tile.key.0) * 16, i64::from(tile.key.1) * 16);
            if bx + 15 < x0 || bx > x1 || bz + 15 < z0 || bz > z1 {
                continue;
            }
            for z in bz.max(z0)..=(bz + 15).min(z1) {
                for x in bx.max(x0)..=(bx + 15).min(x1) {
                    let c = &tile.cells[((z - bz) * 16 + (x - bx)) as usize];
                    cells[(z - z0) as usize * width + (x - x0) as usize] = self.params.levels(c);
                }
            }
        }
        Map::Grid {
            x0: x0 as i32,
            z0: z0 as i32,
            width: width as u32,
            depth: depth as u32,
            cells,
        }
    }

    fn tiled(&self) -> Map {
        Map::Tiled(Tiled(
            self.cells
                .tiles
                .iter()
                .map(|t| {
                    let levels = std::array::from_fn(|i| self.params.levels(&t.cells[i]));
                    (t.key, Box::new(levels))
                })
                .collect(),
        ))
    }
}
