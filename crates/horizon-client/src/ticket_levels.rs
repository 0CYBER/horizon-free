//! Which chunks tick, from the chunk tickets of `DistanceManager`.
//!
//! Every player holds two kinds of ticket:
//! - `PLAYER_LOADING` at level 31 (`ENTITY_TICKING`) on every chunk within
//!   the server's view distance (Chebyshev), from `PlayerTicketTracker`;
//! - `PLAYER_SIMULATION` at level `31 - simulationDistance` on its own chunk.
//!
//! A `/forceload`ed chunk holds a `FORCED` ticket at level 31 of both kinds.
//! An entity that came through a portal leaves a `PORTAL` ticket of radius 3
//! (`Entity.placePortalTicket`: level 30 of both kinds, for 300 ticks) on the
//! chunk it arrived in; it keeps that level running with no player in it.
//! A saved one comes back with the level and the ticks it had left.
//! The dragon fight holds a `DRAGON` ticket of radius 9 for as long as a player
//! watches it (`EnderDragonFight.tick`: level 24 of both kinds on the arena,
//! so its island ticks out to 7 chunks whatever the watcher's simulation
//! distance), and drops it when the last watcher goes.
//! A viewed area (arismoko/horizon#3716, `lan::viewed_levels`) is a ticket of its own, never a
//! player's: a `Loaded` one is `PLAYER_LOADING` alone, `FULL` (33) over its
//! square and no simulation; a `Ticking` one is `PLAYER_SIMULATION` too,
//! entity ticking (31) over its square, rising by one a ring outward.
//! Levels rise by one per chunk away from a ticket (`ChunkTracker`) and each
//! chunk takes the lowest. The loading level gives the chunk's
//! `FullChunkStatus` (`ChunkLevel.fullStatus`: 31 entity ticking, 32 block
//! ticking, 33 full) and the simulation level gives what
//! `inEntityTickingRange` (31 or less) and `inBlockTickingRange` (32 or less)
//! answer. Vanilla needs both:
//! - entities tick where both levels are entity ticking (`ServerLevel.tick`,
//!   and `EntityTickList` holds only the entities of entity-ticking chunks);
//! - random ticks run in the simulation tracker's entity-ticking chunks that
//!   have a ticking chunk (`ChunkMap.forEachBlockTickingChunk`);
//! - scheduled ticks, block events and block entities run where both are
//!   block ticking (`isPositionTickingWithEntitiesLoaded`,
//!   `shouldTickBlocksAt`, `LevelChunk.isTicking`).
//!
//! Whoever the players are (the local player, LAN guests, a dedicated
//! server's players), they count the same.
//!
//! On a level with a chunk alias (`horizon_core::chunk_alias`) the tickets propagate where they
//! were placed, as on any level, and each stored chunk then takes the lowest level of the
//! positions that name it: a player beside an aliased edge ticks the chunks across it, and a
//! chunk is asked for, and its changes reported, by its stored position.
use crate::fast_hash::{FxHashMap, FxHashSet};
use horizon_core::chunk_alias::LevelAlias;
use std::sync::Arc;

mod field;

/// `ChunkLevel`'s levels.
pub const ENTITY_TICKING: u8 = 31;
pub const BLOCK_TICKING: u8 = 32;
/// `ChunkLevel.FULL_CHUNK_LEVEL`: loaded, and no longer ticking.
pub const FULL: u8 = BLOCK_TICKING + 1;
/// The level of a chunk no ticket keeps `FULL` or better: unloaded as far as
/// the tickets go. Horizon keeps no level for the statuses below `FULL`, so
/// every level past it is this one.
pub const UNLOADED: u8 = FULL + 1;
/// What a chunk with no ticket near it has.
const NONE: (u8, u8) = (UNLOADED, UNLOADED);

/// `TicketType.PORTAL`'s timeout, in ticks.
const PORTAL_TIMEOUT: i64 = 300;
/// `Entity.placePortalTicket`'s radius: the ticket's level is `FULL` (33)
/// minus it.
const PORTAL_RADIUS: i32 = 3;
const PORTAL_LEVEL: i32 = FULL as i32 - PORTAL_RADIUS;
/// `TicketType.ENDER_PEARL`'s timeout, in ticks.
const ENDER_PEARL_TIMEOUT: i64 = 40;
/// `ServerPlayer.placeEnderPearlTicket`'s radius: `addTicketWithRadius(ENDER_PEARL, chunk, 2)`,
/// level `FULL` (33) minus it, so the pearl's chunk entity ticks.
const ENDER_PEARL_RADIUS: i32 = 2;
const ENDER_PEARL_LEVEL: i32 = FULL as i32 - ENDER_PEARL_RADIUS;
/// `TicketType.PLAYER_SPAWN`'s timeout, in ticks.
const PLAYER_SPAWN_TIMEOUT: i64 = 20;
/// `PrepareSpawnTask.Ready.keepAlive`'s radius: `addTicketWithRadius(PLAYER_SPAWN, chunk, 3)`,
/// level `FULL` (33) minus it.
const PLAYER_SPAWN_RADIUS: i32 = 3;
const PLAYER_SPAWN_LEVEL: i32 = FULL as i32 - PLAYER_SPAWN_RADIUS;
/// `EnderDragonFight.tick`'s radius on the arena it holds a ticket on:
/// `addTicketWithRadius(TicketType.DRAGON, new ChunkPos(0, 0), 9)`, whose level
/// is `FULL` (33) minus the radius.
const ARENA_RADIUS: i32 = 9;
const ARENA_LEVEL: i32 = FULL as i32 - ARENA_RADIUS;

/// The tickets of one level: where its players are, its forced chunks, its
/// portal tickets, the dragon fight's arena while a player watches it, and the
/// server's view and simulation distances.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sources {
    pub players: Vec<(i32, i32)>,
    pub forced: Vec<(i32, i32)>,
    /// Compact mod chunk-loader tickets: exact `ENTITY_TICKING` square plus a
    /// 1-chunk `FULL` loaded-only border, skipping the `BLOCK_TICKING` ring.
    pub compact: Vec<CompactTicket>,
    /// Each `PORTAL` and `ENDER_PEARL` ticket's chunk and level.
    pub portal: Vec<((i32, i32), i32)>,
    /// The arena the dragon fight holds a `TicketType.DRAGON` ticket on while
    /// its boss bar has a watcher (`EnderDragonFight.tick`), `None` once none
    /// has (its `removeTicketWithRadius`).
    pub dragon: Option<(i32, i32)>,
    /// The viewed areas' tickets (arismoko/horizon#3716): never in `players` or `forced`.
    pub viewed: Vec<ViewedTicket>,
    pub view_distance: i32,
    pub simulation_distance: i32,
}

/// A compact mod chunk-loader ticket: `ENTITY_TICKING` within `radius` chunks (Chebyshev)
/// of `center` (`radius = 0` for 1×1, `radius = 1` for 3×3) and `FULL` (loaded only,
/// skipping `BLOCK_TICKING`) on the outer ring at `radius + 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CompactTicket {
    pub center: (i32, i32),
    pub radius: u8,
}

impl CompactTicket {
    fn reach(&self) -> i32 {
        i32::from(self.radius) + 1
    }
    #[cfg(test)]
    fn level(&self, d: i32) -> (i32, i32) {
        if d <= i32::from(self.radius) {
            (i32::from(ENTITY_TICKING), i32::from(ENTITY_TICKING))
        } else {
            (i32::from(FULL), i32::from(UNLOADED))
        }
    }
}

/// A viewed area's ticket: the chunks within `radius` of `center`, loaded only, or ticking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ViewedTicket {
    pub center: (i32, i32),
    pub radius: i32,
    pub ticking: bool,
}

impl ViewedTicket {
    /// How far from its centre it lowers a level: a `Ticking` area's block-ticking ring, and its
    /// `FULL` ring while the changes are recorded, past its square.
    fn reach(&self, recording: bool) -> i32 {
        if self.ticking {
            self.radius + 1 + i32::from(recording)
        } else {
            self.radius
        }
    }
    /// The (loading, simulation) level it gives a chunk `d` chunks (Chebyshev) from its centre.
    fn level(&self, d: i32) -> (i32, i32) {
        if self.ticking {
            let level = i32::from(ENTITY_TICKING) + (d - self.radius).max(0);
            (level, level)
        } else {
            (i32::from(FULL), i32::from(UNLOADED))
        }
    }
}

/// Each chunk's (loading, simulation) level, for the chunks where either is
/// block ticking or lower; `None` ticks everywhere (a game with no server and
/// no player: the headless fixtures). With them sits the box
/// `(min_x, min_z, max_x, max_z)` that holds every chunk that can random tick,
/// so a scan of the residents need not ask each one of them. On an aliased level the map and the
/// box are by stored chunk, and the alias beside them takes each lookup there.
#[derive(Clone, Default)]
pub struct Levels(
    Option<Arc<Map>>,
    Option<(i32, i32, i32, i32)>,
    LevelAlias,
    Option<Arc<Paused>>,
);

/// Chunks that do not tick whatever their level, by section (`1 << shift` chunks a side): a region of a level
/// ticked by regions keeps its sections next to another region's still until the two merge, so a block update
/// never reaches a chunk only the other holds (docs/hosting.md). They stay loaded at their level.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Paused {
    pub shift: i32,
    pub sections: FxHashSet<(i32, i32)>,
}

/// The levels by chunk: a grid over the tickets' bounding box while it is
/// small (players near each other, the usual case), sparse 16×16 tiles otherwise.
/// Every block entity, mob and ticking chunk asks each tick. An update writes the
/// chunks whose levels changed into it in place.
#[derive(Clone)]
enum Map {
    Grid {
        x0: i32,
        z0: i32,
        width: u32,
        depth: u32,
        cells: Box<[(u8, u8)]>,
    },
    #[cfg(test)]
    Sparse(FxHashMap<(i32, i32), (u8, u8)>),
    Tiled(Tiled),
}

/// The largest grid, in chunks: 1 MiB of levels, a box 724 chunks wide.
const GRID_CELLS: u64 = 1 << 19;

impl Map {
    fn get(&self, x: i32, z: i32) -> (u8, u8) {
        match self {
            Self::Grid {
                x0,
                z0,
                width,
                depth,
                cells,
            } => {
                let (dx, dz) = (x.wrapping_sub(*x0) as u32, z.wrapping_sub(*z0) as u32);
                if dx < *width && dz < *depth {
                    cells[(dz * width + dx) as usize]
                } else {
                    NONE
                }
            }
            #[cfg(test)]
            Self::Sparse(map) => map.get(&(x, z)).copied().unwrap_or(NONE),
            Self::Tiled(map) => map.get(x, z),
        }
    }
    /// Sets one chunk's levels. A grid holds every chunk a ticket reaches: any other is `NONE`.
    fn set(&mut self, (x, z): (i32, i32), levels: (u8, u8)) {
        match self {
            Self::Grid {
                x0,
                z0,
                width,
                depth,
                cells,
            } => {
                let (dx, dz) = (x.wrapping_sub(*x0) as u32, z.wrapping_sub(*z0) as u32);
                if dx < *width && dz < *depth {
                    cells[(dz * *width + dx) as usize] = levels;
                } else {
                    debug_assert_eq!(levels, NONE, "({x}, {z}) is outside the grid");
                }
            }
            #[cfg(test)]
            Self::Sparse(map) => {
                map.insert((x, z), levels);
            }
            Self::Tiled(Tiled(tiles)) => {
                let i = ((z & 15) * 16 + (x & 15)) as usize;
                match tiles.get_mut(&(x >> 4, z >> 4)) {
                    Some(tile) => tile[i] = levels,
                    None if levels != NONE => {
                        let mut tile = Box::new([NONE; 256]);
                        tile[i] = levels;
                        tiles.insert((x >> 4, z >> 4), tile);
                    }
                    None => {}
                }
            }
        }
    }
    /// Appends to `out` every chunk where random ticks run (`Levels::random_ticking`), ascending
    /// by `(x, z)`: the grid by a counting sort on x (its cells come z first), the tiles by x
    /// across each run of tiles in a column. Nothing is hashed per chunk and nothing is sorted by
    /// comparison. `bounds` clips the grid to the chunks a ticket can make random tick; the grid
    /// keeps `SLACK` chunks of room around the tickets so moving them does not rebuild it, and
    /// only the bounds can hold a ticking chunk. False, and `out` untouched, for a grid that
    /// wraps past the `i32` range.
    fn push_random_ticking(
        &self,
        out: &mut Vec<(i32, i32)>,
        bounds: Option<(i32, i32, i32, i32)>,
    ) -> bool {
        let ticks = |&(loading, sim): &(u8, u8)| loading <= BLOCK_TICKING && sim <= ENTITY_TICKING;
        match self {
            Self::Grid {
                x0,
                z0,
                width,
                depth,
                cells,
            } => {
                if x0.checked_add(*width as i32).is_none()
                    || z0.checked_add(*depth as i32).is_none()
                {
                    return false;
                }
                let (x1, z1) = (x0 + *width as i32 - 1, z0 + *depth as i32 - 1);
                let (bx0, bz0, bx1, bz1) = bounds.unwrap_or((*x0, *z0, x1, z1));
                let (cx0, cz0) = ((*x0).max(bx0), (*z0).max(bz0));
                let (cx1, cz1) = (x1.min(bx1), z1.min(bz1));
                if cx0 > cx1 || cz0 > cz1 {
                    return true;
                }
                let w = (cx1 - cx0 + 1) as usize;
                let h = (cz1 - cz0 + 1) as usize;
                let grid_width = *width as usize;
                let column_start = (cx0 - *x0) as usize;
                let row_start = (cz0 - *z0) as usize;
                let mut at = vec![0usize; w + 1];
                // The cell's column is a running counter, not `i % w`: an integer divide per
                // cell, twice a tick, was 15% of an idle level's tick for a grid of a few hundred
                // cells. `dz` wraps with it, so the row is a counter too where it was `i / w`.
                for dz in 0..h {
                    let row = (row_start + dz) * grid_width + column_start;
                    for dx in 0..w {
                        if ticks(&cells[row + dx]) {
                            at[dx + 1] += 1;
                        }
                    }
                }
                for dx in 0..w {
                    at[dx + 1] += at[dx];
                }
                let start = out.len();
                out.resize(start + at[w], (0, 0));
                for dx in 0..w {
                    let column = column_start + dx;
                    for dz in 0..h {
                        if ticks(&cells[(row_start + dz) * grid_width + column]) {
                            out[start + at[dx]] = (cx0 + dx as i32, cz0 + dz as i32);
                            at[dx] += 1;
                        }
                    }
                }
                true
            }
            #[cfg(test)]
            Self::Sparse(map) => {
                let start = out.len();
                out.extend(map.iter().filter(|(_, c)| ticks(c)).map(|(&k, _)| k));
                out[start..].sort_unstable();
                true
            }
            Self::Tiled(Tiled(tiles)) => {
                let mut keys: Vec<(i32, i32)> = tiles.keys().copied().collect();
                keys.sort_unstable();
                for column in keys.chunk_by(|a, b| a.0 == b.0) {
                    for lx in 0..16 {
                        for key in column {
                            let tile = &tiles[key];
                            for lz in 0..16 {
                                if ticks(&tile[lz * 16 + lx]) {
                                    out.push((key.0 * 16 + lx as i32, key.1 * 16 + lz as i32));
                                }
                            }
                        }
                    }
                }
                true
            }
        }
    }
    /// Each chunk with either level below `UNLOADED`, with its levels.
    fn for_each_set(&self, mut visit: impl FnMut(i32, i32, (u8, u8))) {
        match self {
            Self::Grid {
                x0,
                z0,
                width,
                cells,
                ..
            } => {
                for (i, &levels) in cells.iter().enumerate() {
                    if levels != NONE {
                        let (dx, dz) = (i as u32 % width, i as u32 / width);
                        visit(
                            x0.wrapping_add(dx as i32),
                            z0.wrapping_add(dz as i32),
                            levels,
                        );
                    }
                }
            }
            #[cfg(test)]
            Self::Sparse(map) => {
                for (&(x, z), &levels) in map {
                    if levels != NONE {
                        visit(x, z, levels);
                    }
                }
            }
            Self::Tiled(Tiled(tiles)) => {
                for (&(tx, tz), tile) in tiles {
                    for (i, &levels) in tile.iter().enumerate() {
                        if levels != NONE {
                            visit(tx * 16 + (i as i32 & 15), tz * 16 + (i as i32 >> 4), levels);
                        }
                    }
                }
            }
        }
    }
    /// The levels of `placed` at the stored chunks their positions name (`LevelAlias::chunk`):
    /// each stored chunk takes the lowest loading and the lowest simulation level of the
    /// positions naming it. With them, the box of the stored chunks that random tick.
    fn fold(placed: &Map, alias: &LevelAlias) -> (Map, (i32, i32, i32, i32)) {
        let mut cells = Vec::new();
        let (mut lo_x, mut lo_z, mut hi_x, mut hi_z) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        placed.for_each_set(|x, z, levels| {
            let (x, z) = alias.chunk(x, z);
            (lo_x, lo_z, hi_x, hi_z) = (lo_x.min(x), lo_z.min(z), hi_x.max(x), hi_z.max(z));
            cells.push(((x, z), levels));
        });
        let area = if cells.is_empty() {
            0
        } else {
            (i64::from(hi_x) - i64::from(lo_x) + 1) as u64
                * (i64::from(hi_z) - i64::from(lo_z) + 1) as u64
        };
        let mut map = if cells.is_empty() || area > GRID_CELLS {
            Self::Tiled(Tiled(FxHashMap::default()))
        } else {
            let (width, depth) = ((hi_x - lo_x + 1) as u32, (hi_z - lo_z + 1) as u32);
            Self::Grid {
                x0: lo_x,
                z0: lo_z,
                width,
                depth,
                cells: vec![NONE; area as usize].into_boxed_slice(),
            }
        };
        let mut ticks = (1, 1, 0, 0);
        for (at, (loading, sim)) in cells {
            let (was_loading, was_sim) = map.get(at.0, at.1);
            let levels = (loading.min(was_loading), sim.min(was_sim));
            map.set(at, levels);
            if levels.0 <= BLOCK_TICKING && levels.1 <= ENTITY_TICKING {
                ticks = if ticks.0 > ticks.2 {
                    (at.0, at.1, at.0, at.1)
                } else {
                    (
                        ticks.0.min(at.0),
                        ticks.1.min(at.1),
                        ticks.2.max(at.0),
                        ticks.3.max(at.1),
                    )
                };
            }
        }
        (map, ticks)
    }
    /// Each chunk whose loading level is `FULL` or better, with that level.
    fn for_each_loaded(&self, mut visit: impl FnMut(i32, i32, u8)) {
        match self {
            Self::Grid {
                x0,
                z0,
                width,
                cells,
                ..
            } => {
                for (i, &(loading, _)) in cells.iter().enumerate() {
                    if loading < UNLOADED {
                        let (dx, dz) = (i as u32 % width, i as u32 / width);
                        visit(
                            x0.wrapping_add(dx as i32),
                            z0.wrapping_add(dz as i32),
                            loading,
                        );
                    }
                }
            }
            #[cfg(test)]
            Self::Sparse(map) => {
                for (&(x, z), &(loading, _)) in map {
                    if loading < UNLOADED {
                        visit(x, z, loading);
                    }
                }
            }
            Self::Tiled(Tiled(tiles)) => {
                for (&(tx, tz), tile) in tiles {
                    for (i, &(loading, _)) in tile.iter().enumerate() {
                        if loading < UNLOADED {
                            visit(
                                tx * 16 + (i as i32 & 15),
                                tz * 16 + (i as i32 >> 4),
                                loading,
                            );
                        }
                    }
                }
            }
        }
    }
}

/// A chunk's ticket level changing (`ChunkTicketLevelUpdatedEvent`), on
/// `ChunkLevel`'s scale: `ENTITY_TICKING` and lower tick, `BLOCK_TICKING`
/// runs blocks only, `FULL` is loaded and still, and `UNLOADED` is where no
/// ticket reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelChange {
    /// Chunk coordinates.
    pub chunk: (i32, i32),
    pub old: u8,
    pub new: u8,
}

/// The chunks whose loading level differs between two maps (`None`: no
/// tickets, every chunk unloaded), by chunk.
fn level_changes(old: Option<&Map>, new: Option<&Map>) -> Vec<LevelChange> {
    let level = |map: Option<&Map>, x, z| map.map_or(UNLOADED, |m| m.get(x, z).0);
    let mut changes = Vec::new();
    if let Some(old) = old {
        old.for_each_loaded(|x, z, was| {
            let now = level(new, x, z);
            if now != was {
                changes.push(LevelChange {
                    chunk: (x, z),
                    old: was,
                    new: now,
                });
            }
        });
    }
    if let Some(new) = new {
        new.for_each_loaded(|x, z, now| {
            // A chunk the old map held was compared above.
            if level(old, x, z) == UNLOADED {
                changes.push(LevelChange {
                    chunk: (x, z),
                    old: UNLOADED,
                    new: now,
                });
            }
        });
    }
    changes.sort_unstable_by_key(|change| change.chunk);
    changes
}

type Tile = Box<[(u8, u8); 256]>;

/// Sparse tiles keep each nearby run of levels contiguous. A lookup hashes
/// once per tile rather than once per chunk.
#[derive(Clone)]
struct Tiled(FxHashMap<(i32, i32), Tile>);
impl Tiled {
    /// The same levels as the grid, for tickets too far apart for one.
    #[cfg(test)]
    fn new(s: &Sources, recording: bool) -> Self {
        let mut map = Self(FxHashMap::default());
        let (view, sim, reach) = reach(s, recording);
        for &p in &s.players {
            map.add(p, reach, i32::from(ENTITY_TICKING), view, sim);
        }
        for &p in &s.forced {
            map.add(
                p,
                1 + i32::from(recording),
                i32::from(ENTITY_TICKING),
                0,
                i32::from(ENTITY_TICKING),
            );
        }
        for t in &s.compact {
            map.add_with(t.center, t.reach(), |d| t.level(d));
        }
        for &(p, level) in &s.portal {
            map.add(p, ticket_radius(level, recording), level, 0, level);
        }
        if let Some(arena) = s.dragon {
            map.add(
                arena,
                ticket_radius(ARENA_LEVEL, recording),
                ARENA_LEVEL,
                0,
                ARENA_LEVEL,
            );
        }
        for t in &s.viewed {
            map.add_with(t.center, t.reach(recording), |d| t.level(d));
        }
        map
    }
    fn get(&self, x: i32, z: i32) -> (u8, u8) {
        self.0
            .get(&(x >> 4, z >> 4))
            .map_or(NONE, |tile| tile[((z & 15) * 16 + (x & 15)) as usize])
    }
    /// Lower each cell to the minimum of its level and the source plus distance;
    /// loading stays flat within the view distance.
    #[cfg(test)]
    fn add(&mut self, p: (i32, i32), r: i32, loading: i32, flat: i32, sim: i32) {
        self.add_with(p, r, |d| (loading + (d - flat).max(0), sim + d));
    }
    /// Lower each cell within `r` of `(px, pz)` to the minimum of its levels and `level` at its
    /// distance.
    #[cfg(test)]
    fn add_with(&mut self, (px, pz): (i32, i32), r: i32, level: impl Fn(i32) -> (i32, i32)) {
        let (x0, z0, x1, z1) = (px - r, pz - r, px + r, pz + r);
        for tz in z0 >> 4..=z1 >> 4 {
            for tx in x0 >> 4..=x1 >> 4 {
                let tile = self
                    .0
                    .entry((tx, tz))
                    .or_insert_with(|| Box::new([NONE; 256]));
                let (bx, bz) = (tx * 16, tz * 16);
                for z in z0.max(bz)..=z1.min(bz + 15) {
                    for x in x0.max(bx)..=x1.min(bx + 15) {
                        let (loading, sim) = level((x - px).abs().max((z - pz).abs()));
                        let e = &mut tile[((z - bz) * 16 + (x - bx)) as usize];
                        e.0 = e.0.min(loading.min(i32::from(NONE.0)) as u8);
                        e.1 = e.1.min(sim.min(i32::from(NONE.1)) as u8);
                    }
                }
            }
        }
    }
}

impl Levels {
    /// Chunk coordinates.
    fn get(&self, x: i32, z: i32) -> Option<(u8, u8)> {
        let map = self.0.as_ref()?;
        let (x, z) = self.2.chunk(x, z);
        let (loading, simulation) = map.get(x, z);
        if self.paused(x, z) {
            return Some((loading, UNLOADED));
        }
        Some((loading, simulation))
    }
    /// Whether stored chunk `(x, z)` is kept still ([`Paused`]).
    fn paused(&self, x: i32, z: i32) -> bool {
        self.3
            .as_ref()
            .is_some_and(|p| p.sections.contains(&(x >> p.shift, z >> p.shift)))
    }
    /// `DistanceManager.inEntityTickingRange`, in an entity-ticking chunk:
    /// where entities tick.
    pub fn entity_ticking(&self, x: i32, z: i32) -> bool {
        self.get(x, z)
            .is_none_or(|(l, s)| l <= ENTITY_TICKING && s <= ENTITY_TICKING)
    }
    /// `DistanceManager.inEntityTickingRange` alone: the simulation level,
    /// whatever the chunk's own status. `ChunkMap.tick` sends an entity's
    /// changes there only (or when it changed section or needs sync).
    pub fn in_entity_ticking_range(&self, x: i32, z: i32) -> bool {
        self.get(x, z).is_none_or(|(_, s)| s <= ENTITY_TICKING)
    }
    /// `inBlockTickingRange` in a block-ticking chunk: where scheduled ticks,
    /// block events and block entities run.
    pub fn block_ticking(&self, x: i32, z: i32) -> bool {
        self.get(x, z)
            .is_none_or(|(l, s)| l <= BLOCK_TICKING && s <= BLOCK_TICKING)
    }
    /// `inEntityTickingRange` in a block-ticking chunk: where random ticks run.
    pub fn random_ticking(&self, x: i32, z: i32) -> bool {
        self.get(x, z)
            .is_none_or(|(l, s)| l <= BLOCK_TICKING && s <= ENTITY_TICKING)
    }
    /// Fills `out` with the chunks where [`Self::random_ticking`] holds, ascending by `(x, z)`,
    /// and says so. False (`out` untouched) with no tickets, where it holds everywhere, or for a
    /// map this cannot enumerate: the caller scans its own chunks then.
    pub fn random_ticking_sorted(&self, out: &mut Vec<(i32, i32)>) -> bool {
        let start = out.len();
        let listed = self
            .0
            .as_ref()
            .is_some_and(|map| map.push_random_ticking(out, self.1));
        if listed && self.3.is_some() {
            let mut k = start;
            for i in start..out.len() {
                let (x, z) = out[i];
                if !self.paused(x, z) {
                    out[k] = (x, z);
                    k += 1;
                }
            }
            out.truncate(k);
        }
        listed
    }
    /// The box that holds every chunk `random_ticking` can answer for, or
    /// `None` with no tickets at all, where it ticks everywhere. A box whose
    /// minimum is past its maximum holds nothing: the tickets hold no player,
    /// no forced chunk and no `PORTAL` one, so nothing random ticks.
    pub fn random_tick_bounds(&self) -> Option<(i32, i32, i32, i32)> {
        self.1
    }
    /// The loading track has `FullChunkStatus.ENTITY_TICKING`, independently
    /// of whether the simulation tracker also permits entities to tick.
    pub fn loaded_entity_ticking(&self, x: i32, z: i32) -> bool {
        self.get(x, z)
            .is_none_or(|(loading, _)| loading <= ENTITY_TICKING)
    }
    /// `ChunkHolder.getFullStatus` is block ticking or more: the chunk's
    /// ticking future can complete (its saved ticks unpack then).
    pub fn loaded_ticking(&self, x: i32, z: i32) -> bool {
        self.get(x, z).is_none_or(|(l, _)| l <= BLOCK_TICKING)
    }
    /// The simulation level (`inEntityTickingRange` and `inBlockTickingRange` read it): 0 with no
    /// tickets, where everything ticks.
    pub fn simulation_level(&self, x: i32, z: i32) -> u8 {
        self.get(x, z).map_or(0, |(_, s)| s)
    }
    /// The same as [`Self::entity_ticking`] at a block position.
    pub fn entity_ticking_at(&self, x: i32, z: i32) -> bool {
        self.entity_ticking(x >> 4, z >> 4)
    }
    /// The same as [`Self::block_ticking`] at a block position.
    pub fn block_ticking_at(&self, x: i32, z: i32) -> bool {
        self.block_ticking(x >> 4, z >> 4)
    }
}

/// A timed ticket: a `TicketType.PORTAL` one, as `chunk_tickets.dat` saves it,
/// or an `ENDER_PEARL` or `PLAYER_SPAWN` one, never saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortalTicket {
    pub chunk: (i32, i32),
    pub level: i32,
    pub ticks_left: i64,
}

/// The levels, updated when their sources change (a player crossing into
/// another chunk, a forced chunk or a portal ticket coming or going): only the
/// chunks whose levels change are touched. A distance changing, the tickets
/// starting or stopping (`None`), or a listener coming or going rebuilds them.
#[derive(Clone, Default)]
pub struct ChunkTickets {
    sources: Option<Sources>,
    levels: Levels,
    /// What the levels are kept from, for the held sources.
    fields: field::Propagated,
    /// Keep the original timed tickets for streaming, expiry and saves. Only their
    /// scheduler strength (including what mods see) is capped at FULL.
    travel_only: bool,
    portal: Vec<PortalTicket>,
    /// The `TicketType.ENDER_PEARL` tickets: timed as `PORTAL` ones are, but not saved
    /// (`TicketType`'s flags 14 have no `FLAG_PERSIST`).
    ender_pearl: Vec<PortalTicket>,
    /// The `TicketType.PLAYER_SPAWN` tickets: timed as `PORTAL` ones are, never saved, and with
    /// `FLAG_LOADING` only (flags 2), so they hold their chunks loaded and give no simulation
    /// level: kept out of [`Self::timed`].
    player_spawn: Vec<PortalTicket>,
    /// Spawn sources at the last propagation. Refreshing a timeout leaves these unchanged.
    spawn_sources: Vec<(i32, i32)>,
    /// Whether [`Self::update`] keeps the level changes it makes.
    recording: bool,
    /// The level changes since the game last took them, in the order the
    /// updates made them.
    changes: Vec<LevelChange>,
    /// The level's chunk alias: with one, `levels` holds the levels where the tickets were placed
    /// and `stored` the levels by stored chunk, which everything outside asks.
    alias: LevelAlias,
    stored: Levels,
    /// Sections kept still ([`Paused`]).
    paused: Option<Arc<Paused>>,
    /// [`Self::revision`].
    revision: u64,
}

/// A process-wide number, never 0: tickets swapped between levels never share one by chance.
fn next_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl ChunkTickets {
    /// Give these tickets their level's chunk alias (`horizon_core::chunk_alias`). A different
    /// alias computes the levels again now, from the sources held (if any).
    pub fn set_alias(&mut self, alias: &LevelAlias) {
        if !self.alias.same(alias) {
            self.alias = alias.clone();
            if self.sources.is_some() {
                let sources = self.sources.take();
                self.rebuild(sources, self.recording);
            }
        }
    }
    /// Set when opening a level, before any tickets propagate.
    pub fn with_travel_only_tickets(mut self, travel_only: bool) -> Self {
        self.travel_only = travel_only;
        self
    }

    fn timed_level(&self, ticket: &PortalTicket) -> i32 {
        if self.travel_only {
            ticket.level.max(i32::from(FULL))
        } else {
            ticket.level
        }
    }

    /// `None`: tick everywhere.
    pub fn update(&mut self, mut sources: Option<Sources>) {
        let spawn_changed = self
            .player_spawn
            .iter()
            .map(|t| t.chunk)
            .ne(self.spawn_sources.iter().copied());
        // The game submits a fresh `Sources` value every tick even when no
        // player or ticket moved.  The normalized vectors are already held
        // in `self.sources`; when the caller preserves their order, avoid
        // sorting/deduplicating them and rebuilding the portal list just to
        // discover that the levels are unchanged.  If a caller supplies the
        // same set in another order, the existing normalization path below
        // remains authoritative.
        if let (Some(next), Some(old)) = (&sources, &self.sources)
            && next.view_distance == old.view_distance
            && next.simulation_distance == old.simulation_distance
            && next.players == old.players
            && next.forced == old.forced
            && next.compact == old.compact
            && next.dragon == old.dragon
            && next.viewed == old.viewed
            && !spawn_changed
            && self.portal_matches(old)
        {
            return;
        }
        if let Some(s) = sources.as_mut() {
            s.players.sort_unstable();
            s.players.dedup();
            s.forced.sort_unstable();
            s.compact.sort_unstable();
            s.compact.dedup();
            s.viewed.sort_unstable();
            s.portal = self
                .timed()
                .map(|t| (t.chunk, self.timed_level(t)))
                .collect();
            s.portal.sort_unstable();
        }
        if sources == self.sources && (!spawn_changed || sources.is_none()) {
            return;
        }
        let previous_spawn = spawn_changed.then(|| {
            let next = self.player_spawn.iter().map(|t| t.chunk).collect();
            std::mem::replace(&mut self.spawn_sources, next)
        });
        match (self.sources.take(), sources) {
            (Some(old), Some(new))
                if field::Params::new(&old, self.recording)
                    == field::Params::new(&new, self.recording) =>
            {
                if let Some(old) = previous_spawn {
                    self.fields.apply_spawn(&old, &self.spawn_sources);
                }
                self.advance(&old, new);
            }
            (old, new) => {
                self.sources = old;
                self.rebuild(new, self.recording);
            }
        }
    }

    /// Moves the levels from the `old` tickets to the `new` ones, which share their distances.
    fn advance(&mut self, old: &Sources, new: Sources) {
        self.revision = next_revision();
        self.fields.apply(old, &new);
        self.fields.propagate();
        if let Some(map) = self.fields.fit(
            self.levels.0.as_deref(),
            source_box(&new, &self.spawn_sources, self.recording),
        ) {
            self.levels.0 = Some(Arc::new(map));
        }
        // No copy of the levels outlives the tick that took it, so this writes in place.
        let map = Arc::make_mut(self.levels.0.as_mut().expect("levels for held tickets"));
        // An aliased level's changes are the stored chunks', taken from the folded levels.
        let aliased = self.alias.is_some();
        self.fields.finish(
            Some(map),
            (self.recording && !aliased).then_some(&mut self.changes),
        );
        self.levels.1 = Some(new_bounds(&new));
        self.sources = Some(new);
        if aliased {
            self.fold(self.recording);
        }
    }

    /// The levels by stored chunk from the levels where the tickets were placed, and with `emit`
    /// the stored chunks' changes from the folded levels before.
    fn fold(&mut self, emit: bool) {
        let stored = match self.levels.0.as_deref() {
            Some(placed) => {
                let (map, ticks) = Map::fold(placed, &self.alias);
                Levels(Some(Arc::new(map)), Some(ticks), self.alias.clone(), None)
            }
            None => Levels(None, None, self.alias.clone(), None),
        };
        if emit {
            self.changes
                .extend(level_changes(self.stored.0.as_deref(), stored.0.as_deref()));
        }
        self.stored = stored;
    }

    /// The levels of `sources` from nothing, and with `emit` the changes from the levels before.
    fn rebuild(&mut self, sources: Option<Sources>, emit: bool) {
        self.revision = next_revision();
        let levels = match &sources {
            Some(s) => {
                self.fields = field::Propagated::new(field::Params::new(s, self.recording));
                self.fields.apply(&Sources::default(), s);
                self.fields.apply_spawn(&[], &self.spawn_sources);
                self.fields.propagate();
                self.fields.finish(None, None);
                let map = self
                    .fields
                    .fit(None, source_box(s, &self.spawn_sources, self.recording))
                    .expect("a map for new tickets");
                Levels(
                    Some(Arc::new(map)),
                    Some(new_bounds(s)),
                    LevelAlias::default(),
                    None,
                )
            }
            None => {
                self.fields = field::Propagated::default();
                Levels::default()
            }
        };
        // What was asked before: the stored levels when they were kept (an alias then), the
        // placed ones otherwise; an alias set or dropped compares across the two.
        let before = if self.stored.2.is_some() {
            self.stored.0.clone()
        } else {
            self.levels.0.clone()
        };
        self.levels = levels;
        self.sources = sources;
        if self.alias.is_some() {
            self.fold(false);
        } else {
            self.stored = Levels::default();
        }
        if emit {
            let after = self.levels();
            self.changes
                .extend(level_changes(before.as_deref(), after.0.as_deref()));
        }
    }

    fn portal_matches(&self, sources: &Sources) -> bool {
        if self.portal.len() + self.ender_pearl.len() != sources.portal.len() {
            return false;
        }
        // A portal and a pearl can both map to FULL at the same position. If one
        // moves, checking only that every old position still exists misses the new one.
        let key = |t: &PortalTicket| (t.chunk, self.timed_level(t));
        sources
            .portal
            .iter()
            .all(|old| self.timed().any(|t| key(t) == *old))
            && (!self.travel_only
                || self
                    .timed()
                    .all(|t| sources.portal.binary_search(&key(t)).is_ok()))
    }
    /// The timed tickets that give both levels: `PORTAL`, then `ENDER_PEARL`.
    fn timed(&self) -> impl Iterator<Item = &PortalTicket> {
        self.portal.iter().chain(&self.ender_pearl)
    }
    /// Keep (or stop keeping) each chunk's level changes, for a
    /// `chunk_ticket_level_updated` listener. With `false`, updates omit the
    /// extra FULL ring and the change scan. Switching modes rebuilds the
    /// baseline without emitting changes; unchanged modes do no work.
    pub fn record_changes(&mut self, on: bool) {
        if self.recording != on {
            self.recording = on;
            if self.sources.is_some() {
                let sources = self.sources.take();
                self.rebuild(sources, false);
            }
        }
        if !on {
            self.changes.clear();
        }
    }
    /// The level changes kept since the last call, in order: each update's by
    /// chunk, one entry for each update that changed the chunk, so that one
    /// chunk's entries chain from the old level of the first to the new of
    /// the last. A game with no tickets (`update(None)`) holds every chunk
    /// unloaded.
    pub fn take_changes(&mut self) -> Vec<LevelChange> {
        std::mem::take(&mut self.changes)
    }
    /// Changes whenever [`Self::levels`] may answer differently.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn levels(&self) -> Levels {
        let mut levels = if self.alias.is_some() {
            self.stored.clone()
        } else {
            self.levels.clone()
        };
        levels.3.clone_from(&self.paused);
        levels
    }
    /// The levels as the tickets alone give them, with no section kept still ([`Paused`]): where chunks would
    /// tick, for the code that decides which sections a region needs.
    pub fn levels_unpaused(&self) -> Levels {
        if self.alias.is_some() {
            self.stored.clone()
        } else {
            self.levels.clone()
        }
    }
    /// Whether the last propagation put `(x, z)` at an entity-ticking loading level. Unlike
    /// [`Levels::loaded_entity_ticking`], a level that has propagated nothing yet holds nothing:
    /// vanilla's `ChunkHolder` of a just-forced chunk reaches `ENTITY_TICKING` only when the
    /// next tick runs the ticket update.
    pub fn propagated_entity_ticking(&self, x: i32, z: i32) -> bool {
        self.loading_level(x, z) <= ENTITY_TICKING
    }

    /// The last propagated loading level, with the FULL ring even when no listener is
    /// recording level changes. The unrecorded map keeps every block-ticking chunk and
    /// every direct FULL source. Any omitted level 33 is one step from a level 32.
    pub fn loading_level(&self, x: i32, z: i32) -> u8 {
        let levels = self.levels();
        let Some(map) = levels.0.as_deref() else {
            return UNLOADED;
        };
        let at = |x: i32, z: i32| {
            let (x, z) = levels.2.chunk(x, z);
            map.get(x, z).0
        };
        let level = at(x, z);
        if level <= FULL || self.recording {
            return level;
        }
        for dz in -1..=1 {
            for dx in -1..=1 {
                if (dx != 0 || dz != 0)
                    && at(x.saturating_add(dx), z.saturating_add(dz)) == BLOCK_TICKING
                {
                    return FULL;
                }
            }
        }
        UNLOADED
    }

    /// Visit direct scheduler tickets at this chunk. The player, dragon and viewed
    /// areas use the inputs to the last propagation. Timed tickets use their live stores.
    /// The caller reads the owners of the forced chunks from streaming instead.
    pub fn visit_direct_tickets(
        &self,
        chunk: (i32, i32),
        mut visit: impl FnMut(&'static str, i32),
    ) {
        // On an aliased level a ticket at any position naming this chunk is on it.
        let alias = &self.alias;
        let chunk = alias.chunk(chunk.0, chunk.1);
        let on = |at: (i32, i32)| alias.chunk(at.0, at.1) == chunk;
        for ticket in self.portal.iter().filter(|ticket| on(ticket.chunk)) {
            visit("portal", self.timed_level(ticket));
        }
        for ticket in self.ender_pearl.iter().filter(|ticket| on(ticket.chunk)) {
            visit("ender_pearl", self.timed_level(ticket));
        }
        for ticket in self
            .player_spawn
            .iter()
            .filter(|ticket| ticket.chunk == chunk)
        {
            visit("player_spawn", ticket.level);
        }
        let Some(s) = &self.sources else {
            return;
        };
        let (view, simulation, _) = reach(s, false);
        // The nearest position naming this chunk, seen from where the ticket's position is
        // stored: the alias moves the neighbourhood with it (`ChunkAlias::stored`).
        let far = s.viewed.iter().map(|area| area.radius).fold(view, i32::max);
        let distance = |at: (i32, i32)| {
            let from = alias.chunk(at.0, at.1);
            let d = |c: (i32, i32)| c.0.abs_diff(from.0).max(c.1.abs_diff(from.1));
            let mut nearest = d(chunk);
            alias.aliases_near(chunk.0, chunk.1, far, |c| nearest = nearest.min(d(c)));
            nearest
        };
        if s.players
            .iter()
            .any(|&player| distance(player) <= view as u32)
        {
            visit("player_loading", i32::from(ENTITY_TICKING));
        }
        // Without an alias only the chunk itself names it: the sorted players are searched.
        let has_player = if alias.is_some() {
            s.players.iter().any(|&player| on(player))
        } else {
            s.players.binary_search(&chunk).is_ok()
        };
        if has_player {
            visit("player_simulation", simulation);
        }
        if s.dragon.is_some_and(on) {
            visit("dragon", ARENA_LEVEL);
        }
        for area in s
            .viewed
            .iter()
            .filter(|area| distance(area.center) <= area.radius as u32)
        {
            visit("viewed", area.level(0).0);
        }
    }
    /// Keeps the chunks of these sections still ([`Paused`]); `None` or an empty set ticks them all again.
    pub fn set_paused(&mut self, paused: Option<Paused>) {
        let paused = paused.filter(|p| !p.sections.is_empty());
        if self.paused.as_deref() != paused.as_ref() {
            self.paused = paused.map(Arc::new);
            self.revision = next_revision();
        }
    }
    /// A level's tickets as `TicketStorage.activateAllDeactivatedTickets`
    /// leaves its saved `PORTAL` ones: each keeps its level and the ticks it
    /// had left, as `addTicket` adds them in turn.
    pub fn with_saved_portal(saved: Vec<PortalTicket>) -> Self {
        let mut tickets = Self::default();
        for ticket in saved {
            tickets.add(ticket);
        }
        tickets
    }
    /// `TicketStorage.addTicket`: one of the same level already on the chunk
    /// only starts its timeout again.
    fn add(&mut self, ticket: PortalTicket) {
        add_timed(&mut self.portal, ticket, PORTAL_TIMEOUT);
    }
    /// `Entity.placePortalTicket`: a `PORTAL` ticket of radius 3.
    pub fn add_portal(&mut self, chunk: (i32, i32)) {
        self.add(PortalTicket {
            chunk,
            level: PORTAL_LEVEL,
            ticks_left: PORTAL_TIMEOUT,
        });
    }
    /// `ServerPlayer.placeEnderPearlTicket`: an `ENDER_PEARL` ticket of radius 2,
    /// which starts the timeout of one already on the chunk again.
    pub fn add_ender_pearl(&mut self, chunk: (i32, i32)) {
        add_timed(
            &mut self.ender_pearl,
            PortalTicket {
                chunk,
                level: ENDER_PEARL_LEVEL,
                ticks_left: ENDER_PEARL_TIMEOUT,
            },
            ENDER_PEARL_TIMEOUT,
        );
    }
    /// `PrepareSpawnTask.Ready.keepAlive`: a `PLAYER_SPAWN` ticket of radius 3, which starts
    /// the timeout of one already on the chunk again.
    pub fn add_player_spawn(&mut self, chunk: (i32, i32)) {
        add_timed(
            &mut self.player_spawn,
            PortalTicket {
                chunk,
                level: PLAYER_SPAWN_LEVEL,
                ticks_left: PLAYER_SPAWN_TIMEOUT,
            },
            PLAYER_SPAWN_TIMEOUT,
        );
        self.player_spawn.sort_unstable_by_key(|t| t.chunk);
    }
    /// `TicketStorage.purgeStaleTickets` for the `PORTAL`, `ENDER_PEARL` and
    /// `PLAYER_SPAWN` tickets, once a tick: a ticket counts down only where `can_expire`
    /// (`canTicketExpire`: none of the types has `FLAG_CAN_EXPIRE_IF_UNLOADED`, so
    /// each waits for its chunk to finish loading) and goes below zero, its
    /// timeout + 1 counted ticks after it was placed.
    pub fn tick_portal(&mut self, mut can_expire: impl FnMut(&PortalTicket) -> bool) {
        let mut tick = |t: &mut PortalTicket| {
            if !can_expire(t) {
                return true;
            }
            // `Ticket.decreaseTicksLeft`: a long, which wraps.
            t.ticks_left = t.ticks_left.wrapping_sub(1);
            t.ticks_left >= 0
        };
        self.portal.retain_mut(&mut tick);
        self.ender_pearl.retain_mut(&mut tick);
        self.player_spawn.retain_mut(tick);
    }
    /// The `PORTAL` tickets, which `chunk_tickets.dat` saves.
    pub fn portal_tickets(&self) -> &[PortalTicket] {
        &self.portal
    }
    /// The `ENDER_PEARL` tickets.
    pub fn ender_pearl_tickets(&self) -> &[PortalTicket] {
        &self.ender_pearl
    }
    /// The `PORTAL` and `ENDER_PEARL` tickets, each with its chunk and level.
    pub fn timed_tickets(&self) -> impl Iterator<Item = &PortalTicket> {
        self.timed()
    }
    /// The `PLAYER_SPAWN` tickets, each with its chunk and level.
    pub fn player_spawn_tickets(&self) -> &[PortalTicket] {
        &self.player_spawn
    }
    /// While a `PORTAL` or `ENDER_PEARL` ticket is held, it keeps its level
    /// active (`TicketType.shouldKeepDimensionActive`: flag 8 on both).
    pub fn keeps_dimension_active(&self) -> bool {
        !self.portal.is_empty() || !self.ender_pearl.is_empty()
    }
}

/// `TicketStorage.addTicket` of a timed ticket: one of the same type and
/// level already on the chunk only starts its timeout again.
fn add_timed(tickets: &mut Vec<PortalTicket>, ticket: PortalTicket, timeout: i64) {
    match tickets
        .iter_mut()
        .find(|t| t.chunk == ticket.chunk && t.level == ticket.level)
    {
        Some(t) => t.ticks_left = timeout,
        None => tickets.push(ticket),
    }
}

/// How far a ticket of `level` reaches with levels of `FULL` or
/// lower: one more a chunk away; levels above `FULL` count as unloaded.
fn ticket_radius(level: i32, recording: bool) -> i32 {
    (i32::from(BLOCK_TICKING) + i32::from(recording) - level).max(0)
}

/// The box that holds every chunk `random_ticking` can answer for: a player's
/// simulation ticket reaches its simulation distance, a forced chunk only ever
/// random ticks in the chunk itself, and a `PORTAL` ticket inside its whole
/// area. Each is a superset of that ticket's random-ticking chunks, so the box
/// never rejects a chunk that random ticks.
fn random_bounds(s: &Sources) -> Option<(i32, i32, i32, i32)> {
    let sim = s.simulation_distance.clamp(0, 32);
    let boxes = s
        .players
        .iter()
        .map(|&p| (p, sim))
        .chain(s.forced.iter().map(|&f| (f, 0)))
        .chain(s.compact.iter().map(|t| (t.center, i32::from(t.radius))))
        .chain(
            s.portal
                .iter()
                .filter(|&&(_, level)| level <= i32::from(ENTITY_TICKING))
                .map(|&(p, level)| (p, i32::from(ENTITY_TICKING) - level)),
        )
        .chain(s.dragon.map(|arena| (arena, ARENA_RADIUS)))
        .chain(
            s.viewed
                .iter()
                .filter(|t| t.ticking)
                .map(|t| (t.center, t.radius)),
        );
    boxes.fold(None, |b, ((x, z), r)| {
        let (lo_x, lo_z, hi_x, hi_z) = (x - r, z - r, x + r, z + r);
        Some(match b {
            None => (lo_x, lo_z, hi_x, hi_z),
            Some((a, b, c, d)) => (lo_x.min(a), lo_z.min(b), hi_x.max(c), hi_z.max(d)),
        })
    })
}

/// The random-tick box of a level with tickets: tickets with no random tick of
/// their own still get one, an empty one, as `None` is for a game with no
/// tickets at all.
fn new_bounds(s: &Sources) -> (i32, i32, i32, i32) {
    random_bounds(s).unwrap_or((1, 1, 0, 0))
}

/// How far a player's tickets reach, and the simulation ticket's level.
fn reach(s: &Sources, recording: bool) -> (i32, i32, i32) {
    let view = s.view_distance.clamp(0, 32);
    let simulation = s.simulation_distance.clamp(0, 32);
    // PLAYER_LOADING within the view distance, PLAYER_SIMULATION at the
    // player's chunk (`getPlayerTicketLevel`: never below 0).
    let player_sim = (i32::from(ENTITY_TICKING) - simulation).max(0);
    let reach = (view + 1 + i32::from(recording))
        .max(i32::from(BLOCK_TICKING) + i32::from(recording) - player_sim);
    (view, player_sim, reach)
}

/// The box that holds every chunk a ticket gives a level of `FULL` or lower,
/// `None` with no tickets.
fn source_box(s: &Sources, spawn: &[(i32, i32)], recording: bool) -> Option<(i64, i64, i64, i64)> {
    let (_, _, reach) = reach(s, recording);
    let boxes = s
        .players
        .iter()
        .map(|&p| (p, reach))
        .chain(s.forced.iter().map(|&f| (f, 1 + i32::from(recording))))
        .chain(s.compact.iter().map(|t| (t.center, t.reach())))
        .chain(
            spawn
                .iter()
                .map(|&p| (p, ticket_radius(PLAYER_SPAWN_LEVEL, recording))),
        )
        .chain(
            s.portal
                .iter()
                .map(|&(p, level)| (p, ticket_radius(level, recording))),
        )
        .chain(
            s.dragon
                .map(|arena| (arena, ticket_radius(ARENA_LEVEL, recording))),
        )
        .chain(s.viewed.iter().map(|t| (t.center, t.reach(recording))));
    boxes.fold(None, |b, ((x, z), r)| {
        let (lo_x, lo_z, hi_x, hi_z) = (
            i64::from(x) - i64::from(r),
            i64::from(z) - i64::from(r),
            i64::from(x) + i64::from(r),
            i64::from(z) + i64::from(r),
        );
        Some(match b {
            None => (lo_x, lo_z, hi_x, hi_z),
            Some((a, b, c, d)) => (lo_x.min(a), lo_z.min(b), hi_x.max(c), hi_z.max(d)),
        })
    })
}

/// Every level from scratch: the reference the kept levels are tested against.
#[cfg(test)]
fn compute(s: &Sources, recording: bool) -> Map {
    let (view, player_sim, reach) = reach(s, recording);
    let Some((x0, z0, x1, z1)) = source_box(s, &[], recording) else {
        return Map::Tiled(Tiled(FxHashMap::default()));
    };
    let (width, depth) = ((x1 - x0 + 1) as u64, (z1 - z0 + 1) as u64);
    if width * depth > GRID_CELLS {
        return Map::Tiled(Tiled::new(s, recording));
    }
    let (x0, z0, width, depth) = (x0 as i32, z0 as i32, width as u32, depth as u32);
    let mut cells = vec![NONE; (width * depth) as usize].into_boxed_slice();
    let mut lower = |x: i32, z: i32, loading: i32, sim: i32| {
        let i = ((z - z0) as u32 * width + (x - x0) as u32) as usize;
        let e = &mut cells[i];
        e.0 = e.0.min(loading.min(i32::from(NONE.0)) as u8);
        e.1 = e.1.min(sim.min(i32::from(NONE.1)) as u8);
    };
    for &(px, pz) in &s.players {
        for dz in -reach..=reach {
            for dx in -reach..=reach {
                let d = dx.abs().max(dz.abs());
                lower(
                    px + dx,
                    pz + dz,
                    i32::from(ENTITY_TICKING) + (d - view).max(0),
                    player_sim + d,
                );
            }
        }
    }
    for &(fx, fz) in &s.forced {
        for dz in -(1 + i32::from(recording))..=1 + i32::from(recording) {
            for dx in -(1 + i32::from(recording))..=1 + i32::from(recording) {
                let level = i32::from(ENTITY_TICKING) + dx.abs().max(dz.abs());
                lower(fx + dx, fz + dz, level, level);
            }
        }
    }
    for t in &s.compact {
        let ((cx, cz), r) = (t.center, t.reach());
        for dz in -r..=r {
            for dx in -r..=r {
                let (loading, sim) = t.level(dx.abs().max(dz.abs()));
                lower(cx + dx, cz + dz, loading, sim);
            }
        }
    }
    for &((cx, cz), base) in &s.portal {
        let r = ticket_radius(base, recording);
        for dz in -r..=r {
            for dx in -r..=r {
                let level = base + dx.abs().max(dz.abs());
                lower(cx + dx, cz + dz, level, level);
            }
        }
    }
    if let Some((ax, az)) = s.dragon {
        let r = ticket_radius(ARENA_LEVEL, recording);
        for dz in -r..=r {
            for dx in -r..=r {
                let level = ARENA_LEVEL + dx.abs().max(dz.abs());
                lower(ax + dx, az + dz, level, level);
            }
        }
    }
    for t in &s.viewed {
        let ((cx, cz), r) = (t.center, t.reach(recording));
        for dz in -r..=r {
            for dx in -r..=r {
                let (loading, sim) = t.level(dx.abs().max(dz.abs()));
                lower(cx + dx, cz + dz, loading, sim);
            }
        }
    }
    Map::Grid {
        x0,
        z0,
        width,
        depth,
        cells,
    }
}

/// The old per-chunk map: the reference the grid and tiles are tested against.
#[cfg(test)]
fn compute_sparse(s: &Sources) -> FxHashMap<(i32, i32), (u8, u8)> {
    let recording = true;
    let (view, player_sim, reach) = reach(s, recording);
    let mut levels: FxHashMap<(i32, i32), (u8, u8)> = FxHashMap::default();
    let mut lower = |key, loading: i32, sim: i32| {
        let e = levels.entry(key).or_insert(NONE);
        e.0 = e.0.min(loading.min(i32::from(NONE.0)) as u8);
        e.1 = e.1.min(sim.min(i32::from(NONE.1)) as u8);
    };
    for &(px, pz) in &s.players {
        for dz in -reach..=reach {
            for dx in -reach..=reach {
                let d = dx.abs().max(dz.abs());
                lower(
                    (px + dx, pz + dz),
                    i32::from(ENTITY_TICKING) + (d - view).max(0),
                    player_sim + d,
                );
            }
        }
    }
    for &(fx, fz) in &s.forced {
        for dz in -(1 + i32::from(recording))..=1 + i32::from(recording) {
            for dx in -(1 + i32::from(recording))..=1 + i32::from(recording) {
                let level = i32::from(ENTITY_TICKING) + dx.abs().max(dz.abs());
                lower((fx + dx, fz + dz), level, level);
            }
        }
    }
    for t in &s.compact {
        let ((cx, cz), r) = (t.center, t.reach());
        for dz in -r..=r {
            for dx in -r..=r {
                let (loading, sim) = t.level(dx.abs().max(dz.abs()));
                lower((cx + dx, cz + dz), loading, sim);
            }
        }
    }
    for &((cx, cz), base) in &s.portal {
        let r = ticket_radius(base, recording);
        for dz in -r..=r {
            for dx in -r..=r {
                let level = base + dx.abs().max(dz.abs());
                lower((cx + dx, cz + dz), level, level);
            }
        }
    }
    if let Some((ax, az)) = s.dragon {
        for dz in -ARENA_RADIUS..=ARENA_RADIUS {
            for dx in -ARENA_RADIUS..=ARENA_RADIUS {
                let level = ARENA_LEVEL + dx.abs().max(dz.abs());
                lower((ax + dx, az + dz), level, level);
            }
        }
    }
    for t in &s.viewed {
        let ((cx, cz), r) = (t.center, t.reach(recording));
        for dz in -r..=r {
            for dx in -r..=r {
                let (loading, sim) = t.level(dx.abs().max(dz.abs()));
                lower((cx + dx, cz + dz), loading, sim);
            }
        }
    }
    levels.retain(|_, l| *l != NONE);
    levels
}

#[cfg(test)]
mod tests {
    use horizon_core::chunk_alias::RepeatX;
    fn repeat_x(chunks: i32) -> LevelAlias {
        LevelAlias::new(Some(Arc::new(RepeatX(chunks))))
    }

    /// On an aliased level a player beside the aliased edge ticks the chunks across it, at their
    /// stored positions, as an endless level would, and a player at any alias counts as at the
    /// position it names: the levels by stored chunk are the same.
    #[test]
    fn tickets_reach_across_an_aliased_edge() {
        let alias = repeat_x(1024);
        let at = |x: i32| {
            let mut tickets = ChunkTickets::default();
            tickets.set_alias(&alias);
            tickets.update(Some(Sources {
                players: vec![(x, 0)],
                view_distance: 8,
                simulation_distance: 4,
                ..Sources::default()
            }));
            tickets
        };
        let (here, there) = (at(1), at(1024 + 1));
        for tickets in [&here, &there] {
            let levels = tickets.levels();
            assert!(levels.entity_ticking(1, 0) && levels.entity_ticking(1023, 0));
            assert!(levels.entity_ticking(-1, 0) && levels.entity_ticking(2047, 0));
            assert!(!levels.entity_ticking(512, 0));
            let mut ticking = Vec::new();
            assert!(levels.random_ticking_sorted(&mut ticking));
            assert!(
                ticking.contains(&(1023, 0))
                    && ticking.iter().all(|&(x, _)| (0..1024).contains(&x))
            );
            let (x0, _, x1, _) = levels.random_tick_bounds().unwrap();
            assert!(x0 >= 0 && x1 < 1024);
            assert_eq!(tickets.loading_level(-3, 0), tickets.loading_level(1021, 0));
        }
        for x in -20..20 {
            for z in -12..12 {
                assert_eq!(
                    here.loading_level(x, z),
                    there.loading_level(x, z),
                    "({x}, {z})"
                );
            }
        }
    }

    /// An aliased level reports its level changes by stored chunk: a player stepping over the
    /// aliased edge changes the levels as one step on an endless level does, and no more.
    #[test]
    fn an_aliased_levels_changes_are_by_stored_chunk() {
        let sources = |x: i32| {
            Some(Sources {
                players: vec![(x, 0)],
                view_distance: 6,
                simulation_distance: 4,
                ..Sources::default()
            })
        };
        let mut endless = ChunkTickets::default();
        let mut ring = ChunkTickets::default();
        ring.set_alias(&repeat_x(64));
        for tickets in [&mut endless, &mut ring] {
            tickets.record_changes(true);
            tickets.update(sources(63));
            tickets.take_changes();
            tickets.update(sources(64));
        }
        let mut stored: Vec<_> = endless
            .take_changes()
            .into_iter()
            .map(|c| LevelChange {
                chunk: (c.chunk.0.rem_euclid(64), c.chunk.1),
                ..c
            })
            .collect();
        stored.sort_unstable_by_key(|c| c.chunk);
        assert!(!stored.is_empty());
        assert_eq!(ring.take_changes(), stored);
    }

    #[test]
    fn recording_controls_reach_and_baseline() {
        for (sources, off_cells, on_cells, edge) in [
            (
                Sources {
                    players: vec![(0, 0)],
                    view_distance: 32,
                    ..Sources::default()
                },
                4489,
                4761,
                34,
            ),
            (
                Sources {
                    forced: vec![(0, 0)],
                    ..Sources::default()
                },
                9,
                25,
                2,
            ),
            (
                Sources {
                    portal: vec![((0, 0), 30)],
                    ..Sources::default()
                },
                25,
                49,
                3,
            ),
        ] {
            for recording in [false, true] {
                let map = compute(&sources, recording);
                let Map::Grid { ref cells, .. } = map else {
                    panic!("expected grid")
                };
                assert_eq!(cells.len(), if recording { on_cells } else { off_cells });
                assert_eq!(map.get(edge, 0).0, if recording { FULL } else { UNLOADED });
                if !recording {
                    assert!(cells.iter().all(|&(loading, _)| loading <= BLOCK_TICKING));
                }
                let tiled = Tiled::new(&sources, recording);
                for z in -36..=36 {
                    for x in -36..=36 {
                        assert_eq!(map.get(x, z), tiled.get(x, z));
                    }
                }
            }
        }
        let boundary = Sources {
            forced: vec![(14, 14)],
            ..Sources::default()
        };
        assert_eq!(Tiled::new(&boundary, false).0.len(), 1);
        assert_eq!(Tiled::new(&boundary, true).0.len(), 4);
        let mut tickets = ChunkTickets::default();
        let sources = Some(Sources {
            forced: vec![(15, 15)],
            ..Sources::default()
        });
        tickets.update(sources.clone());
        assert_eq!(tickets.levels.0.as_ref().unwrap().get(17, 15).0, UNLOADED);
        tickets.record_changes(true);
        assert_eq!(tickets.levels.0.as_ref().unwrap().get(17, 15).0, FULL);
        tickets.update(sources.clone());
        assert!(tickets.take_changes().is_empty());
        tickets.record_changes(false);
        assert_eq!(tickets.levels.0.as_ref().unwrap().get(17, 15).0, UNLOADED);
        tickets.update(sources);
        assert!(tickets.take_changes().is_empty());
        tickets.record_changes(true);
        tickets.update(Some(Sources {
            forced: vec![(16, 15)],
            ..Sources::default()
        }));
        assert_eq!(tickets.levels.0.as_ref().unwrap().get(18, 15).0, FULL);
        assert!(
            tickets
                .take_changes()
                .iter()
                .any(|c| c.chunk == (18, 15) && c.new == FULL)
        );
    }

    #[test]
    fn recording_preserves_ticking_predicates() {
        for view in [2, 4, 8, 16, 32] {
            for sim in [2, 4, 8, 16, 32] {
                for combo in 0..5 {
                    let s = Sources {
                        players: vec![(0, 0)],
                        forced: if combo >= 1 { vec![(50, 0)] } else { vec![] },
                        portal: if combo >= 2 {
                            vec![((0, 50), 30)]
                        } else {
                            vec![]
                        },
                        dragon: (combo >= 3).then_some((50, 50)),
                        view_distance: view,
                        simulation_distance: sim,
                        ..Sources::default()
                    };
                    let a = Levels(
                        Some(Arc::new(compute(&s, false))),
                        random_bounds(&s),
                        LevelAlias::default(),
                        None,
                    );
                    let b = Levels(
                        Some(Arc::new(compute(&s, true))),
                        random_bounds(&s),
                        LevelAlias::default(),
                        None,
                    );
                    assert_eq!(a.random_tick_bounds(), b.random_tick_bounds());
                    for z in -36..=60 {
                        for x in -36..=60 {
                            for predicate in [
                                Levels::entity_ticking,
                                Levels::in_entity_ticking_range,
                                Levels::block_ticking,
                                Levels::random_ticking,
                                Levels::loaded_entity_ticking,
                                Levels::loaded_ticking,
                            ] {
                                assert_eq!(predicate(&a, x, z), predicate(&b, x, z));
                            }
                        }
                    }
                    assert!(a.entity_ticking(0, 0));
                    assert!(!a.entity_ticking(100, 100));
                }
            }
        }
    }

    use super::*;

    fn levels(players: &[(i32, i32)], forced: &[(i32, i32)], view: i32, sim: i32) -> Levels {
        let mut t = ChunkTickets::default();
        t.update(Some(Sources {
            players: players.to_vec(),
            forced: forced.to_vec(),
            view_distance: view,
            simulation_distance: sim,
            ..Sources::default()
        }));
        t.levels()
    }

    /// A forced chunk (strength 3) and a `PORTAL` ticket (strength 4) on the same chunk pack
    /// two unequal strengths in the other field, in that order. Removing the forced source
    /// must leave the portal's strength intact (not OR into it), and removing the portal
    /// afterwards must still find and remove it.
    #[test]
    fn removing_one_of_two_unequal_sources_on_a_chunk_keeps_the_other() {
        let mut tickets = ChunkTickets::default();
        tickets.add_portal((0, 0));
        let sources = |forced: Vec<(i32, i32)>| {
            Some(Sources {
                forced,
                view_distance: 10,
                simulation_distance: 10,
                ..Sources::default()
            })
        };
        tickets.update(sources(vec![(0, 0)]));
        assert_eq!(tickets.loading_level(0, 0), PORTAL_LEVEL as u8);
        tickets.update(sources(Vec::new()));
        assert_eq!(
            tickets.loading_level(0, 0),
            PORTAL_LEVEL as u8,
            "the portal source alone still gives its level"
        );
        for _ in 0..=PORTAL_TIMEOUT {
            tickets.tick_portal(|_| true);
        }
        tickets.update(sources(Vec::new()));
        assert!(
            !tickets.levels().loaded_ticking(0, 0),
            "with both sources gone the chunk is unloaded"
        );
    }

    /// A viewed `Ticking` area entity-ticks its square and block-ticks the ring past it; a
    /// `Loaded` one is loaded and ticks nothing. Neither is a player's or a forced chunk's
    /// ticket, and the grid and the tiles agree.
    #[test]
    fn viewed_areas_tick_by_their_mode_only() {
        let s = Sources {
            viewed: vec![
                ViewedTicket {
                    center: (0, 0),
                    radius: 2,
                    ticking: true,
                },
                ViewedTicket {
                    center: (100, 0),
                    radius: 2,
                    ticking: false,
                },
            ],
            ..Sources::default()
        };
        let mut t = ChunkTickets::default();
        t.update(Some(s.clone()));
        let l = t.levels();
        assert!(l.entity_ticking(2, -2) && l.random_ticking(-2, 2));
        assert!(!l.entity_ticking(3, 0) && l.block_ticking(3, 3) && !l.random_ticking(3, 0));
        assert!(!l.block_ticking(4, 0));
        assert!(l.loaded_ticking(3, 3) && !l.loaded_ticking(4, 4));
        for (x, z) in [(100, 0), (102, 2), (98, -2)] {
            assert!(!l.block_ticking(x, z) && !l.entity_ticking(x, z), "{x} {z}");
            assert_eq!(l.get(x, z), Some((FULL, UNLOADED)));
        }
        assert_eq!(l.get(103, 0), Some(NONE));
        assert!(s.players.is_empty() && s.forced.is_empty());
        for recording in [false, true] {
            let tiled = Map::Tiled(Tiled::new(&s, recording));
            let grid = compute(&s, recording);
            for z in -6..=6 {
                for x in -6..=106 {
                    assert_eq!(tiled.get(x, z), grid.get(x, z), "{x} {z} {recording}");
                }
            }
        }
    }

    /// A compact ticket entity-ticks its exact square (`±radius`) and keeps only a 1-chunk
    /// `FULL` border around it, with no `BLOCK_TICKING` ring. Grid, sparse, and tiled agree.
    #[test]
    fn compact_tickets_entity_tick_their_square_with_full_border_only() {
        let s = Sources {
            compact: vec![
                CompactTicket {
                    center: (0, 0),
                    radius: 0,
                },
                CompactTicket {
                    center: (20, 0),
                    radius: 1,
                },
            ],
            ..Sources::default()
        };
        let mut t = ChunkTickets::default();
        t.record_changes(true);
        t.update(Some(s.clone()));
        let l = t.levels();

        // Compact 1x1 at (0, 0): center is ENTITY_TICKING, ±1 is FULL (no BLOCK_TICKING), ±2 is UNLOADED.
        assert_eq!(l.get(0, 0), Some((ENTITY_TICKING, ENTITY_TICKING)));
        assert!(l.entity_ticking(0, 0) && l.random_ticking(0, 0));
        for dz in -1..=1 {
            for dx in -1..=1 {
                if (dx, dz) != (0, 0) {
                    assert_eq!(l.get(dx, dz), Some((FULL, UNLOADED)), "({dx}, {dz})");
                    assert!(!l.block_ticking(dx, dz) && !l.entity_ticking(dx, dz));
                }
            }
        }
        assert_eq!(l.get(2, 0), Some(NONE));
        assert_eq!(l.get(0, -2), Some(NONE));

        // Compact 3x3 at (20, 0): ±1 is ENTITY_TICKING, ±2 is FULL (25 chunks total), ±3 is UNLOADED.
        for dz in -1..=1 {
            for dx in -1..=1 {
                assert_eq!(
                    l.get(20 + dx, dz),
                    Some((ENTITY_TICKING, ENTITY_TICKING)),
                    "({x}, {dz})",
                    x = 20 + dx
                );
                assert!(l.entity_ticking(20 + dx, dz) && l.random_ticking(20 + dx, dz));
            }
        }
        for dz in -2i32..=2 {
            for dx in -2i32..=2 {
                if dx.abs() == 2 || dz.abs() == 2 {
                    assert_eq!(
                        l.get(20 + dx, dz),
                        Some((FULL, UNLOADED)),
                        "({x}, {dz})",
                        x = 20 + dx
                    );
                    assert!(!l.block_ticking(20 + dx, dz));
                }
            }
        }
        assert_eq!(l.get(23, 0), Some(NONE));
        assert_eq!(l.get(17, 0), Some(NONE));

        // Random-tick bounds and sorted list cover exactly the 1 + 9 entity-ticking chunks.
        let mut random = Vec::new();
        assert!(l.random_ticking_sorted(&mut random));
        assert_eq!(random.len(), 10);
        assert_eq!(l.random_tick_bounds(), Some((0, -1, 21, 1)));

        // Grid, sparse, and tiled all agree both with and without change recording.
        let sparse = Map::Sparse(compute_sparse(&s));
        for recording in [false, true] {
            let tiled = Map::Tiled(Tiled::new(&s, recording));
            let grid = compute(&s, recording);
            for z in -4..=4 {
                for x in -4..=24 {
                    assert_eq!(tiled.get(x, z), grid.get(x, z), "{x} {z} {recording}");
                    if recording {
                        assert_eq!(grid.get(x, z), sparse.get(x, z), "{x} {z}");
                    }
                }
            }
        }

        // Removing the compact tickets unloads every chunk cleanly.
        let _ = t.take_changes();
        t.update(Some(Sources::default()));
        let unloaded = t.take_changes();
        assert_eq!(unloaded.len(), 9 + 25);
        assert!(unloaded.iter().all(|c| c.new == UNLOADED));
    }

    #[test]
    fn simulation_distance_inside_the_view() {
        // view 8, simulation 4: entities and random ticks out to 4 chunks,
        // scheduled ticks out to 5.
        let l = levels(&[(0, 0)], &[], 8, 4);
        assert!(l.entity_ticking(4, -4) && !l.entity_ticking(5, 0));
        assert!(l.random_ticking(-4, 4) && !l.random_ticking(0, 5));
        assert!(l.block_ticking(5, 5) && !l.block_ticking(6, 0));
        assert!(l.loaded_ticking(9, 9) && !l.loaded_ticking(10, 0));
        // A command asks the loading status, not the smaller simulation area.
        assert!(l.loaded_entity_ticking(8, 8));
        assert!(!l.loaded_entity_ticking(9, 0));
    }

    #[test]
    fn view_distance_inside_the_simulation() {
        // view 4, simulation 10: what isn't loaded at entity ticking (beyond
        // the view distance) runs no entities, and block ticks stop where the
        // chunk is only full (beyond the view distance + 1).
        let l = levels(&[(0, 0)], &[], 4, 10);
        assert!(l.entity_ticking(4, 0) && !l.entity_ticking(5, 0));
        assert!(l.random_ticking(5, 0) && !l.random_ticking(6, 0));
        assert!(l.block_ticking(5, 5) && !l.block_ticking(6, 0));
        assert!(l.loaded_entity_ticking(4, 0));
        assert!(!l.loaded_entity_ticking(5, 0));
        // ChunkMap.tick's sendChanges reads the simulation level alone.
        assert!(l.in_entity_ticking_range(10, 0) && !l.in_entity_ticking_range(11, 0));
    }

    #[test]
    fn every_player_and_forced_chunk() {
        let l = levels(&[(0, 0), (40, 0)], &[(-100, 7)], 4, 4);
        assert!(l.entity_ticking(44, 0) && l.entity_ticking(0, -4));
        assert!(!l.entity_ticking(20, 0));
        // A forced chunk entity ticks, its neighbours only block tick.
        assert!(l.entity_ticking(-100, 7) && !l.entity_ticking(-101, 7));
        assert!(l.block_ticking(-101, 8) && !l.block_ticking(-102, 7));
        assert!(!l.random_ticking(-101, 7));
        assert!(l.entity_ticking_at(-1600, 112) && !l.block_ticking_at(-1617, 112));
    }

    #[test]
    fn no_tickets_tick_nothing_and_no_sources_everything() {
        let none = levels(&[], &[], 10, 10);
        assert!(!none.block_ticking(0, 0) && !none.entity_ticking(0, 0));
        let everywhere = ChunkTickets::default().levels();
        assert!(everywhere.random_ticking(1000, -1000));
    }

    /// `EnderDragonFight.tick` holds the arena's `TicketType.DRAGON` ticket
    /// (radius 9, level 24) for as long as a player watches the fight, so the
    /// island ticks with its watcher far outside their simulation distance,
    /// and drops it when the last watcher goes.
    #[test]
    fn a_watched_dragon_arena_ticks_beyond_the_watchers_simulation_distance() {
        let mut t = ChunkTickets::default();
        // A watcher 12 chunks out whose simulation distance is 2: nothing
        // around (0, 0) ticks for it.
        let sources = |dragon| {
            Some(Sources {
                players: vec![(12, 0)],
                dragon,
                view_distance: 12,
                simulation_distance: 2,
                ..Sources::default()
            })
        };
        t.update(sources(None));
        let lonely = t.levels();
        assert!(!lonely.entity_ticking(0, 0) && !lonely.block_ticking(0, 0));
        assert!(!lonely.random_ticking(3, 3));
        t.update(sources(Some((0, 0))));
        let watched = t.levels();
        // Level 24 on the arena rising one a chunk away: entities out to 7
        // chunks, block ticks and scheduled ticks out to 8.
        assert!(watched.entity_ticking(0, 0) && watched.entity_ticking(-7, 7));
        assert!(!watched.entity_ticking(8, 0) && watched.block_ticking(8, -8));
        assert!(watched.random_ticking(-7, 7) && !watched.random_ticking(8, 0));
        assert!(watched.loaded_ticking(8, 0) && !watched.block_ticking(9, 9));
        // The watcher's own tickets are what they were.
        assert!(watched.entity_ticking(12, 0) && !watched.entity_ticking(15, 0));
        // No watcher: the arena goes back to nobody's ticket.
        t.update(sources(None));
        assert!(!t.levels().block_ticking(0, 0));
    }

    #[test]
    fn rebuilt_only_when_sources_change() {
        let mut t = ChunkTickets::default();
        let s = |players: Vec<(i32, i32)>| {
            Some(Sources {
                players,
                view_distance: 2,
                simulation_distance: 2,
                ..Sources::default()
            })
        };
        t.update(s(vec![(0, 0), (5, 5)]));
        let first = t.levels();
        t.update(s(vec![(5, 5), (0, 0)]));
        assert!(Arc::ptr_eq(
            first.0.as_ref().unwrap(),
            t.levels().0.as_ref().unwrap()
        ));
        t.update(s(vec![(1, 0), (5, 5)]));
        assert!(t.levels().entity_ticking(3, 0) && !first.entity_ticking(3, 0));
        t.update(None);
        assert!(t.levels().0.is_none());
    }

    /// The grid answers as the map does, everywhere around the tickets.
    #[test]
    #[ignore = "daily"]
    fn grid_matches_the_map() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: i32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % (2 * n as u64 + 1)) as i32 - n
        };
        for case in 0..200 {
            let spread = [3, 20, 80][case % 3];
            let players: Vec<_> = (0..1 + case % 12)
                .map(|_| (next(spread), next(spread)))
                .collect();
            let forced: Vec<_> = (0..case % 4)
                .map(|_| (next(spread), next(spread)))
                .collect();
            let s = Sources {
                players,
                forced,
                // Tiled maps hold the arena too.
                dragon: (case % 3 == 0).then(|| (next(spread), next(spread))),
                view_distance: 2 + next(12).abs(),
                simulation_distance: 2 + next(12).abs(),
                ..Sources::default()
            };
            let Map::Grid { .. } = compute(&s, true) else {
                panic!("case {case} fell back to the map");
            };
            let (grid, map) = (compute(&s, true), Map::Sparse(compute_sparse(&s)));
            let r = spread + 50;
            for z in -r..=r {
                for x in -r..=r {
                    assert_eq!(grid.get(x, z), map.get(x, z), "case {case} at ({x}, {z})");
                }
            }
        }
    }

    #[test]
    fn far_apart_tickets_tick_only_their_neighbourhoods() {
        let l = levels(
            &[(0, 0), (100_000, -100_000)],
            &[(i32::MAX - 2, i32::MIN + 2)],
            10,
            10,
        );
        assert!(matches!(**l.0.as_ref().unwrap(), Map::Tiled(_)));
        assert!(l.entity_ticking(100_010, -100_010) && !l.block_ticking(50_000, 0));
        assert!(l.entity_ticking(i32::MAX - 2, i32::MIN + 2));
    }

    /// `tick_blocks` filters its candidates with the bounds box before it asks
    /// `random_ticking`: whatever random ticks is inside it, every ticket's
    /// own area, a `PORTAL` ticket's with no player near it included.
    #[test]
    fn random_tick_bounds_cover_every_random_ticking_chunk() {
        // A saved ticket of a lower level random ticks further out.
        let mut t = ChunkTickets::with_saved_portal(vec![PortalTicket {
            chunk: (-60, 200),
            level: 20,
            ticks_left: 1,
        }]);
        // A view distance shorter than the simulation one, two players far
        // apart, a forced chunk, `PORTAL` tickets that outlive them, and the
        // dragon fight's arena, which random ticks with nobody near it.
        let sources = || {
            Some(Sources {
                players: vec![(60, 40), (80, 80)],
                forced: vec![(-30, 17)],
                dragon: Some((0, 0)),
                view_distance: 4,
                simulation_distance: 12,
                ..Sources::default()
            })
        };
        t.update(sources());
        for portal in [(0, 0), (25, -25), (300, 300), (-80, 95)] {
            t.add_portal(portal);
            t.update(sources());
            let levels = t.levels();
            let (min_x, min_z, max_x, max_z) = levels.random_tick_bounds().unwrap();
            for z in -100..=310 {
                for x in -100..=310 {
                    if levels.random_ticking(x, z) {
                        assert!(
                            x >= min_x && x <= max_x && z >= min_z && z <= max_z,
                            "({x}, {z}) random ticks outside the box"
                        );
                    }
                }
            }
        }
    }

    /// `random_ticking_sorted` is the chunks `random_ticking` holds for, ascending by `(x, z)`:
    /// the list `random_tick_chunks` used to make by scanning the resident chunks and sorting
    /// them. Random tickets, near each other (a grid) and far apart (tiles).
    #[test]
    fn random_ticking_sorted_is_the_chunks_that_random_tick_in_order() {
        let mut seed = 0x9e37_79b9_u32;
        let mut next = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed % n) as i32
        };
        let (mut grids, mut tiles) = (0, 0);
        for round in 0..300 {
            let spread = if round % 3 == 0 { 3000 } else { 60 };
            let at = |next: &mut dyn FnMut(u32) -> i32| {
                (
                    next(2 * spread as u32 + 1) - spread,
                    next(2 * spread as u32 + 1) - spread,
                )
            };
            let players: Vec<(i32, i32)> = (0..next(6) + 1).map(|_| at(&mut next)).collect();
            let forced: Vec<(i32, i32)> = (0..next(3)).map(|_| at(&mut next)).collect();
            let sources = Sources {
                players: players.clone(),
                forced: forced.clone(),
                dragon: (next(4) == 0).then(|| at(&mut next)),
                view_distance: next(12) + 2,
                simulation_distance: next(12) + 2,
                ..Sources::default()
            };
            let mut t = ChunkTickets::with_saved_portal(Vec::new());
            t.update(Some(sources.clone()));
            let with_portals = next(3) == 0;
            if with_portals {
                t.add_portal(at(&mut next));
                t.update(Some(sources.clone()));
            }
            let levels = t.levels();
            match &**levels.0.as_ref().unwrap() {
                Map::Grid { .. } => grids += 1,
                Map::Tiled(_) => tiles += 1,
                #[cfg(test)]
                Map::Sparse(_) => {}
            }
            let mut got = vec![(7, 7)];
            assert!(levels.random_ticking_sorted(&mut got));
            assert_eq!(got.remove(0), (7, 7), "the list is appended to");
            assert!(
                got.windows(2).all(|w| w[0] < w[1]),
                "round {round}: sorted, no repeat"
            );
            for &(x, z) in &got {
                assert!(levels.random_ticking(x, z), "round {round}: ({x}, {z})");
            }
            // Players and forced chunks alone: the list is exactly what a scan of their areas
            // finds. With the arena or portal tickets, whose areas are elsewhere, it holds
            // at least that.
            let mut expected = Vec::new();
            for &(px, pz) in players.iter().chain(&forced) {
                for z in pz - 40..=pz + 40 {
                    for x in px - 40..=px + 40 {
                        if levels.random_ticking(x, z) {
                            expected.push((x, z));
                        }
                    }
                }
            }
            expected.sort_unstable();
            expected.dedup();
            if sources.dragon.is_none() && !with_portals {
                assert_eq!(got, expected, "round {round}");
            } else {
                assert!(
                    expected.iter().all(|c| got.binary_search(c).is_ok()),
                    "round {round}"
                );
            }
        }
        assert!(grids > 20 && tiles > 20, "grids {grids}, tiles {tiles}");
    }

    /// A saved `PORTAL` ticket keeps its own level, one more a chunk away
    /// (`ChunkTracker`): 28 entity ticks out to three chunks (31) and block
    /// ticks at four (32); 32 block ticks its own chunk only.
    #[test]
    fn saved_portal_tickets_keep_their_level() {
        let ticket = |chunk, level| PortalTicket {
            chunk,
            level,
            ticks_left: 5,
        };
        let mut t = ChunkTickets::with_saved_portal(vec![ticket((0, 0), 28), ticket((40, 0), 32)]);
        t.update(Some(Sources::default()));
        let l = t.levels();
        assert!(l.entity_ticking(3, -3) && !l.entity_ticking(4, 0));
        assert!(l.block_ticking(4, 4) && !l.block_ticking(5, 0));
        assert!(l.block_ticking(40, 0) && !l.entity_ticking(40, 0));
        assert!(!l.block_ticking(41, 0));
    }

    #[test]
    fn moving_a_pearl_off_a_travel_only_portal_loads_its_new_chunk() {
        let mut tickets = ChunkTickets::default().with_travel_only_tickets(true);
        tickets.add_portal((0, 0));
        tickets.add_ender_pearl((0, 0));
        tickets.update(Some(Sources::default()));
        for _ in 0..41 {
            tickets.tick_portal(|_| true);
        }
        tickets.add_ender_pearl((8, 0));
        tickets.update(Some(Sources::default()));
        assert_eq!(tickets.loading_level(0, 0), FULL);
        assert_eq!(tickets.loading_level(8, 0), FULL);
    }

    #[test]
    fn travel_only_tickets_load_without_running_unattended_chunks() {
        let saved = PortalTicket {
            chunk: (0, 0),
            level: 28,
            ticks_left: 9,
        };
        let mut tickets =
            ChunkTickets::with_saved_portal(vec![saved]).with_travel_only_tickets(true);
        tickets.add_portal((10, 0));
        tickets.add_ender_pearl((10, 0));
        tickets.update(Some(Sources::default()));
        for x in [0, 10] {
            assert_eq!(tickets.loading_level(x, 0), FULL);
            let levels = tickets.levels();
            assert!(!levels.entity_ticking(x, 0));
            assert!(!levels.random_ticking(x, 0));
            assert!(!levels.block_ticking(x, 0));
            assert!(!levels.block_ticking(x + 1, 0));
        }
        let mut direct = Vec::new();
        tickets.visit_direct_tickets((10, 0), |kind, level| direct.push((kind, level)));
        assert_eq!(direct, [("portal", 33), ("ender_pearl", 33)]);
        assert_eq!(tickets.portal_tickets()[0].level, 28);

        // Independent player and forced tickets still run their chunks. Once
        // they leave, refreshing the portal cannot sustain the machinery.
        tickets.update(Some(Sources {
            players: vec![(0, 0)],
            forced: vec![(10, 0)],
            ..Sources::default()
        }));
        assert!(tickets.levels().entity_ticking(0, 0));
        assert!(tickets.levels().entity_ticking(10, 0));
        for _ in 0..350 {
            tickets.tick_portal(|_| true);
            tickets.add_portal((10, 0));
            tickets.update(Some(Sources::default()));
            assert!(!tickets.levels().block_ticking(10, 0));
        }
        assert_eq!(tickets.loading_level(0, 0), UNLOADED);
        assert_eq!(tickets.loading_level(10, 0), FULL);
        for _ in 0..301 {
            tickets.tick_portal(|_| true);
        }
        tickets.update(Some(Sources::default()));
        assert_eq!(tickets.loading_level(10, 0), UNLOADED);
        assert!(!tickets.keeps_dimension_active());
    }

    /// `placeEnderPearlTicket`'s `ENDER_PEARL` ticket of radius 2 (level 31): the
    /// pearl's chunk entity ticks, its neighbours block tick; it holds the
    /// level active for 41 counted ticks (timeout 40) and is not saved.
    #[test]
    fn an_ender_pearl_ticket_entity_ticks_its_chunk_for_forty_ticks() {
        let mut t = ChunkTickets::default();
        t.add_ender_pearl((100, -7));
        t.update(Some(Sources::default()));
        let direct = |t: &ChunkTickets, x| {
            let mut tickets = Vec::new();
            t.visit_direct_tickets((x, -7), |kind, level| tickets.push((kind, level)));
            tickets
        };
        assert_eq!(direct(&t, 100), [("ender_pearl", 31)]);
        assert!(direct(&t, 101).is_empty());
        let l = t.levels();
        assert!(l.entity_ticking(100, -7) && !l.entity_ticking(101, -7));
        assert!(l.block_ticking(101, -6) && !l.block_ticking(102, -7));
        assert!(
            t.portal_tickets().is_empty(),
            "chunk_tickets.dat saves none"
        );
        assert!(t.keeps_dimension_active());
        // Not yet loaded: the timeout waits.
        t.tick_portal(|_| false);
        for _ in 0..40 {
            t.tick_portal(|_| true);
        }
        assert!(t.keeps_dimension_active(), "40 counted ticks in");
        t.tick_portal(|_| true);
        assert!(!t.keeps_dimension_active(), "gone at the 41st");
        assert!(direct(&t, 100).is_empty());
        t.update(Some(Sources::default()));
        assert!(!t.levels().block_ticking(100, -7));
    }

    /// `PrepareSpawnTask.Ready.keepAlive`'s `PLAYER_SPAWN` ticket of radius 3 (level 30,
    /// `FLAG_LOADING` only): it counts 20 ticks and is gone at the 21st, waits while its
    /// chunk cannot expire, is not saved and gives no simulation level.
    #[test]
    fn a_player_spawn_ticket_holds_its_chunk_for_twenty_counted_ticks() {
        let mut t = ChunkTickets::default();
        t.update(Some(Sources::default()));
        t.add_player_spawn((3, -2));
        assert_eq!(
            t.player_spawn_tickets(),
            [PortalTicket {
                chunk: (3, -2),
                level: 30,
                ticks_left: 20,
            }]
        );
        t.update(Some(Sources::default()));
        assert_eq!(t.loading_level(3, -2), 30);
        assert!(t.propagated_entity_ticking(4, -1));
        assert!(!t.propagated_entity_ticking(5, -2));
        assert_eq!(t.loading_level(6, -2), FULL);
        assert_eq!(t.loading_level(7, -2), UNLOADED);
        assert_eq!(t.levels().simulation_level(3, -2), UNLOADED);
        assert!(!t.levels().block_ticking(3, -2), "loading only");
        assert!(!t.keeps_dimension_active());
        assert!(
            t.portal_tickets().is_empty(),
            "chunk_tickets.dat saves none"
        );
        t.tick_portal(|_| false);
        for _ in 0..20 {
            t.tick_portal(|_| true);
        }
        assert_eq!(t.player_spawn_tickets().len(), 1, "20 counted ticks in");
        t.tick_portal(|_| true);
        assert!(t.player_spawn_tickets().is_empty(), "gone at the 21st");
        t.update(Some(Sources::default()));
        assert_eq!(t.loading_level(3, -2), UNLOADED);
    }

    #[test]
    fn a_spawn_ticket_and_a_forced_chunk_lose_their_levels_independently() {
        let mut t = ChunkTickets::default();
        t.record_changes(true);
        t.add_player_spawn((1, 1));
        t.update(Some(Sources {
            forced: vec![(1, 1)],
            ..Sources::default()
        }));
        assert_eq!(t.loading_level(1, 1), 30);
        assert_eq!(t.levels().simulation_level(1, 1), ENTITY_TICKING);
        t.update(Some(Sources::default()));
        assert_eq!(t.loading_level(1, 1), 30);
        assert_eq!(t.levels().simulation_level(1, 1), UNLOADED);
        t.add_player_spawn((20000, 1));
        t.update(Some(Sources::default()));
        assert_eq!(t.loading_level(20003, 1), FULL);
        assert!(!t.levels().random_ticking(20000, 1));
    }

    fn one_player(chunk: (i32, i32), view: i32, simulation: i32) -> Option<Sources> {
        Some(Sources {
            players: vec![chunk],
            view_distance: view,
            simulation_distance: simulation,
            ..Sources::default()
        })
    }

    fn change(chunk: (i32, i32), old: u8, new: u8) -> LevelChange {
        LevelChange { chunk, old, new }
    }

    /// A player's loading level is 31 (entity ticking) out to the view
    /// distance, then one more a chunk: 32 block ticking, 33 full, and
    /// nothing past it. Chunk (5, 0) of a player with view 4 changes level
    /// four times as the player moves in one tick (several updates of the
    /// tickets): the entries chain, each `old` the last `new`, and a level the
    /// chunk keeps through an update has no entry.
    #[test]
    fn several_changes_to_one_chunk_chain_old_to_new() {
        let mut t = ChunkTickets::default();
        t.record_changes(true);
        let chunk = (5, 0);
        t.update(one_player((0, 0), 4, 4));
        assert!(t.take_changes().contains(&change(chunk, UNLOADED, 32)));
        // 2 away, 4 away (still 31), 6 away, 5 away, 10 away.
        for at in [(3, 0), (9, 0), (-1, 0), (0, 0), (-5, 0)] {
            t.update(one_player(at, 4, 4));
        }
        let chain: Vec<_> = t
            .take_changes()
            .into_iter()
            .filter(|c| c.chunk == chunk)
            .collect();
        assert_eq!(
            chain,
            [
                change(chunk, 32, 31),
                change(chunk, 31, 33),
                change(chunk, 33, 32),
                change(chunk, 32, UNLOADED),
            ]
        );
    }

    #[test]
    fn full_and_unloaded_stay_apart_from_the_ticking_levels() {
        let mut t = ChunkTickets::default();
        t.record_changes(true);
        t.update(one_player((0, 0), 4, 4));
        let _ = t.take_changes();
        // View 4: 6 away is level 33 (full: loaded, not ticking), 7 away is
        // past it. A player a chunk nearer turns 7 into 33 and 6 into 32.
        t.update(one_player((1, 0), 4, 4));
        let nearer = t.take_changes();
        assert!(nearer.contains(&change((7, 0), UNLOADED, 33)));
        assert!(nearer.contains(&change((6, 0), 33, 32)));
        // Two chunks away from there, a full chunk is unloaded in one step
        // from 33, and a block-ticking one from 32: nothing is clamped to
        // the ticking range.
        t.update(one_player((-1, 0), 4, 4));
        let away = t.take_changes();
        assert!(away.contains(&change((7, 0), 33, UNLOADED)));
        assert!(away.contains(&change((6, 0), 32, UNLOADED)));
        assert!(away.contains(&change((5, 0), 31, 33)));
    }

    #[test]
    fn unchanged_levels_report_nothing() {
        let mut t = ChunkTickets::default();
        t.record_changes(true);
        t.update(one_player((0, 0), 4, 4));
        let _ = t.take_changes();
        t.update(one_player((0, 0), 4, 4));
        assert!(t.take_changes().is_empty());
        // A simulation distance changes the simulation track, not a loading
        // level.
        t.update(one_player((0, 0), 4, 2));
        assert!(t.take_changes().is_empty());
        // One chunk over: the chunks both positions keep at 31 are not told.
        t.update(one_player((1, 0), 4, 2));
        let moved = t.take_changes();
        assert!(moved.iter().all(|c| c.old != c.new));
        assert!(
            !moved
                .iter()
                .any(|c| (-3..=4).contains(&c.chunk.0) && (-4..=4).contains(&c.chunk.1))
        );
        assert!(moved.contains(&change((-5, 0), 32, 33)));
        assert!(moved.contains(&change((-6, 0), 33, UNLOADED)));
    }

    #[test]
    fn nothing_is_kept_unless_asked() {
        let mut t = ChunkTickets::default();
        t.update(one_player((0, 0), 4, 4));
        t.update(one_player((40, 0), 4, 4));
        assert!(t.take_changes().is_empty());
        assert_eq!(
            t.changes.capacity(),
            0,
            "an update with no listener allocated"
        );
        t.record_changes(true);
        t.update(one_player((0, 0), 4, 4));
        t.record_changes(false);
        assert!(t.take_changes().is_empty());
    }

    /// An update tells its chunks by position; tickets that were not there
    /// load every chunk they keep, from unloaded, and no tickets (`None`)
    /// unload them all.
    #[test]
    fn a_first_update_loads_every_chunk_and_none_unloads_them() {
        let mut t = ChunkTickets::default();
        t.record_changes(true);
        t.update(Some(Sources {
            forced: vec![(10, 10)],
            view_distance: 2,
            simulation_distance: 2,
            ..Sources::default()
        }));
        let loaded = t.take_changes();
        // A forced chunk is 31, 32 a ring out and 33 two rings out: 5x5.
        assert_eq!(loaded.len(), 25);
        assert_eq!(loaded[0], change((8, 8), UNLOADED, 33));
        assert_eq!(loaded[12], change((10, 10), UNLOADED, 31));
        assert_eq!(loaded[24], change((12, 12), UNLOADED, 33));
        assert!(loaded.windows(2).all(|w| w[0].chunk < w[1].chunk));
        t.update(None);
        let unloaded = t.take_changes();
        assert_eq!(unloaded.len(), 25);
        assert!(unloaded.iter().all(|c| c.new == UNLOADED));
        assert_eq!(unloaded[12], change((10, 10), 31, UNLOADED));
    }

    /// The changes between two sets of tickets are the chunks whose loading
    /// level differs in the per-chunk reference map, however the levels are
    /// stored (grid, map, tiles) and wherever the tickets are.
    #[test]
    fn changes_are_the_chunks_whose_reference_level_differs() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: i32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % (2 * n as u64 + 1)) as i32 - n
        };
        for case in 0..80 {
            let spread = [4, 25, 3000][case % 3];
            let mut sources = || Sources {
                players: (0..1 + case % 6)
                    .map(|_| (next(spread), next(spread)))
                    .collect(),
                forced: (0..case % 3)
                    .map(|_| (next(spread), next(spread)))
                    .collect(),
                portal: (0..case % 2)
                    .map(|_| ((next(spread), next(spread)), PORTAL_LEVEL))
                    .collect(),
                dragon: (case % 4 == 0).then(|| (next(spread), next(spread))),
                view_distance: 2 + next(8).abs(),
                simulation_distance: 2 + next(8).abs(),
                ..Sources::default()
            };
            let (a, b) = (sources(), sources());
            let (old, new) = (compute_sparse(&a), compute_sparse(&b));
            let mut expected = Vec::new();
            for &key in old.keys().chain(new.keys()) {
                let was = old.get(&key).map_or(UNLOADED, |l| l.0);
                let now = new.get(&key).map_or(UNLOADED, |l| l.0);
                if was != now {
                    expected.push(change(key, was, now));
                }
            }
            expected.sort_unstable_by_key(|c| c.chunk);
            expected.dedup();
            let stored: [(Map, Map); 3] = [
                (compute(&a, true), compute(&b, true)),
                (Map::Sparse(old), Map::Sparse(new)),
                (
                    Map::Tiled(Tiled::new(&a, true)),
                    Map::Tiled(Tiled::new(&b, true)),
                ),
            ];
            for (old, new) in &stored {
                assert_eq!(level_changes(Some(old), Some(new)), expected, "case {case}");
            }
        }
    }

    /// Tickets come, go and move at random: after every update the kept levels are the ones
    /// `compute` builds from scratch, all around every ticket, and with a listener the changes
    /// taken lead, chunk by chunk, from the levels before to the levels after.
    #[test]
    fn kept_levels_match_a_rebuild_through_random_steps() {
        for recording in [false, true] {
            let mut seed = 0x2545_f491_4f6c_dd1du64 ^ u64::from(recording);
            let mut next = move |n: i32| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed % n as u64) as i32
            };
            let mut t = ChunkTickets::default();
            t.record_changes(recording);
            let mut s = Sources {
                view_distance: 4,
                simulation_distance: 6,
                ..Sources::default()
            };
            // The loading levels below `UNLOADED` that the taken changes lead to.
            let mut told: FxHashMap<(i32, i32), u8> = FxHashMap::default();
            let (mut grids, mut tiles) = (0, 0);
            for step in 0..600 {
                let near = |next: &mut dyn FnMut(i32) -> i32| (next(81) - 40, next(81) - 40);
                match next(18) {
                    0..=4 if !s.players.is_empty() => {
                        let i = next(s.players.len() as i32) as usize;
                        let (dx, dz) = (next(7) - 3, next(7) - 3);
                        s.players[i].0 += dx;
                        s.players[i].1 += dz;
                    }
                    5 if !s.players.is_empty() => {
                        let i = next(s.players.len() as i32) as usize;
                        s.players[i] = if next(4) == 0 {
                            (next(6001) - 3000, next(6001) - 3000)
                        } else {
                            near(&mut next)
                        };
                    }
                    0..=6 => s.players.push(near(&mut next)),
                    7 if !s.players.is_empty() => {
                        s.players.swap_remove(next(s.players.len() as i32) as usize);
                    }
                    8 => s.forced.push(near(&mut next)),
                    9 if !s.forced.is_empty() => {
                        s.forced.swap_remove(next(s.forced.len() as i32) as usize);
                    }
                    10 => t.add(PortalTicket {
                        chunk: near(&mut next),
                        level: [PORTAL_LEVEL, 12, 31, 32, 33, 40][next(6) as usize],
                        ticks_left: 5,
                    }),
                    11 if !t.portal.is_empty() => {
                        t.portal.swap_remove(next(t.portal.len() as i32) as usize);
                    }
                    12 => s.dragon = s.dragon.is_none().then(|| near(&mut next)),
                    13 => s.viewed.push(ViewedTicket {
                        center: near(&mut next),
                        radius: next(5),
                        ticking: next(2) == 0,
                    }),
                    14 if !s.viewed.is_empty() => {
                        s.viewed.swap_remove(next(s.viewed.len() as i32) as usize);
                    }
                    15 => s.compact.push(CompactTicket {
                        center: near(&mut next),
                        radius: next(2) as u8,
                    }),
                    16 if !s.compact.is_empty() => {
                        s.compact.swap_remove(next(s.compact.len() as i32) as usize);
                    }
                    _ if next(3) == 0 => {
                        s.view_distance = next(13);
                        s.simulation_distance = next(13);
                    }
                    _ => {}
                }
                let none = next(50) == 0;
                t.update((!none).then(|| s.clone()));
                let held = t.sources.clone();
                let changes = t.take_changes();
                assert!(
                    changes.windows(2).all(|w| w[0].chunk < w[1].chunk),
                    "step {step}: one change a chunk, by chunk"
                );
                let Some(held) = held else {
                    assert!(t.levels.0.is_none() && t.levels.1.is_none());
                    assert!(changes.iter().all(|c| c.new == UNLOADED));
                    told.clear();
                    continue;
                };
                let (got, want) = (t.levels(), compute(&held, recording));
                let map = got.0.as_deref().unwrap();
                match map {
                    Map::Grid { .. } => grids += 1,
                    _ => tiles += 1,
                }
                assert_eq!(got.1, Some(new_bounds(&held)), "step {step}");
                let (_, _, reach) = reach(&held, true);
                let around = held
                    .players
                    .iter()
                    .map(|&p| (p, reach))
                    .chain(held.forced.iter().map(|&f| (f, 2)))
                    .chain(
                        held.portal
                            .iter()
                            .map(|&(p, l)| (p, ticket_radius(l, true))),
                    )
                    .chain(held.dragon.map(|a| (a, ARENA_RADIUS)))
                    .chain(held.viewed.iter().map(|v| (v.center, v.reach(true))))
                    .chain(held.compact.iter().map(|c| (c.center, c.reach())));
                for ((cx, cz), r) in around {
                    for z in cz - r - 2..=cz + r + 2 {
                        for x in cx - r - 2..=cx + r + 2 {
                            assert_eq!(map.get(x, z), want.get(x, z), "step {step} ({x}, {z})");
                        }
                    }
                }
                if recording {
                    for c in &changes {
                        assert_ne!(c.old, c.new, "step {step}");
                        let was = told.get(&c.chunk).copied().unwrap_or(UNLOADED);
                        assert_eq!(c.old, was, "step {step}: {c:?} chains on");
                        if c.new == UNLOADED {
                            told.remove(&c.chunk);
                        } else {
                            told.insert(c.chunk, c.new);
                        }
                    }
                    let mut loaded = FxHashMap::default();
                    want.for_each_loaded(|x, z, level| {
                        loaded.insert((x, z), level);
                    });
                    assert!(
                        told == loaded,
                        "step {step}: the changes lead to the levels"
                    );
                } else {
                    assert!(changes.is_empty());
                }
            }
            assert!(grids > 50 && tiles > 50, "grids {grids}, tiles {tiles}");
        }
    }

    /// cargo test --release -p horizon-client-lib --lib ticket_levels::tests::levels_cost -- --ignored --nocapture
    #[test]
    #[ignore]
    fn levels_cost() {
        for (players, spacing, distance) in [
            (1usize, 0, 10),
            (10, 0, 10),
            (25, 0, 10),
            (50, 0, 10),
            (100, 150, 10),
            (100, 150, 32),
        ] {
            // The benchmark's bots: most near spawn, a fifth flying outwards.
            let at: Vec<_> = (0..players)
                .map(|i| {
                    if spacing != 0 {
                        return ((i % 10) as i32 * spacing, (i / 10) as i32 * spacing);
                    }
                    let a = i as f64 * 2.399;
                    let d = if i % 5 == 0 { 30.0 } else { 3.0 };
                    ((a.cos() * d) as i32, (a.sin() * d) as i32)
                })
                .collect();
            let s = Sources {
                players: at.clone(),
                view_distance: distance,
                simulation_distance: distance,
                ..Sources::default()
            };
            let rounds = 20;
            let t = std::time::Instant::now();
            for _ in 0..rounds {
                std::hint::black_box(compute_sparse(std::hint::black_box(&s)));
            }
            let map_build = t.elapsed().as_secs_f64() * 1e3 / rounds as f64;
            let t = std::time::Instant::now();
            for _ in 0..rounds {
                std::hint::black_box(compute(std::hint::black_box(&s), true));
            }
            let selected_build = t.elapsed().as_secs_f64() * 1e3 / rounds as f64;
            // One player walking round a square, a chunk a step, with and without a listener.
            for recording in [false, true] {
                let mut tickets = ChunkTickets::default();
                tickets.record_changes(recording);
                tickets.update(Some(s.clone()));
                let mut moved = s.clone();
                let steps = 1000;
                let t = std::time::Instant::now();
                for step in 0..steps {
                    let (dx, dz) = [(1, 0), (0, 1), (-1, 0), (0, -1)][step / 2 % 4];
                    moved.players[0].0 += dx;
                    moved.players[0].1 += dz;
                    tickets.update(Some(moved.clone()));
                    std::hint::black_box(tickets.levels());
                    std::hint::black_box(tickets.take_changes());
                }
                let moving = t.elapsed().as_secs_f64() * 1e3 / steps as f64;
                println!("one player moving (recording {recording}): {moving:.4} ms/update");
            }
            // A tick's questions: every chunk within 12 of every player.
            let (map, selected) = (Map::Sparse(compute_sparse(&s)), compute(&s, true));
            let tiled = Map::Tiled(Tiled::new(&s, true));
            let t = std::time::Instant::now();
            for _ in 0..rounds {
                std::hint::black_box(Tiled::new(std::hint::black_box(&s), true));
            }
            let tiled_build = t.elapsed().as_secs_f64() * 1e3 / rounds as f64;
            let ask = |m: &Map| {
                let t = std::time::Instant::now();
                let mut n = 0u32;
                for _ in 0..rounds {
                    for &(px, pz) in &at {
                        for z in pz - 12..=pz + 12 {
                            for x in px - 12..=px + 12 {
                                n +=
                                    u32::from(std::hint::black_box(m.get(x, z)).0 <= BLOCK_TICKING);
                            }
                        }
                    }
                }
                std::hint::black_box(n);
                t.elapsed().as_secs_f64() * 1e3 / rounds as f64
            };
            println!(
                "{players} players: spacing={spacing} distance={distance}: scalar/selected/tiled build {map_build:.3}/{selected_build:.3}/{tiled_build:.3} ms, {} lookups {:.3}/{:.3}/{:.3} ms",
                players * 625,
                ask(&map),
                ask(&selected),
                ask(&tiled)
            );
        }
    }
}

#[cfg(test)]
mod tiled_tests {
    use super::*;
    #[test]
    #[ignore = "daily"]
    fn tiles_match_scalar_levels_with_overlaps_and_portals() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: i32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % (2 * n as u64 + 1)) as i32 - n
        };
        for case in 0..60 {
            let s = Sources {
                players: (0..case % 13)
                    .map(|_| (next(4000), next(4000)))
                    .chain([(15, -16), (16, -15)])
                    .collect(),
                forced: (0..case % 4).map(|_| (next(100), next(100))).collect(),
                // Saved tickets keep any level: these reach from no chunk to
                // past a tile.
                portal: (0..case % 5)
                    .map(|i| ((next(100), next(100)), [30, 12, 31, 32, 40][i]))
                    .chain([((16, -16), PORTAL_LEVEL)])
                    .collect(),
                dragon: (case % 4 == 0).then(|| (next(100), next(100))),
                view_distance: [0, 2, 10, 32][case % 4],
                simulation_distance: [32, 10, 2, 0][(case / 4) % 4],
                ..Sources::default()
            };
            let expected = compute_sparse(&s);
            let tiled = Tiled::new(&s, true);
            for (&(x, z), &want) in &expected {
                assert_eq!(tiled.get(x, z), want, "case {case}, {x}, {z}");
            }
            // Query a fixed neighbourhood of every source, including holes
            // and negative coordinates, without depending on the tile layout.
            for &(cx, cz) in s
                .players
                .iter()
                .chain(&s.forced)
                .chain(s.portal.iter().map(|(p, _)| p))
            {
                for dz in -48..=48 {
                    for dx in -48..=48 {
                        let key = (cx + dx, cz + dz);
                        assert_eq!(
                            tiled.get(key.0, key.1),
                            expected.get(&key).copied().unwrap_or(NONE),
                            "case {case}, {key:?}"
                        );
                    }
                }
            }
            assert_eq!(tiled.get(50_000, -50_000), NONE);
        }
    }
}
