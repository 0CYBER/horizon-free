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
/// `ServerPlayer.registerAndUpdateEnderPearlTicket`'s next timer value: the
/// ticket timeout minus one (`placeEnderPearlTicket` returns the timeout).
pub const ENDER_PEARL_TICKET_REFRESH: i64 = ENDER_PEARL_TIMEOUT - 1;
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
    /// Gives a region its starting ticket levels and pending level callbacks. Live portal tickets
    /// stay with the game that owns their ground, and pearl tickets come from its projectiles.
    pub fn copy_region_state_from<'a>(
        &mut self,
        from: &Self,
        projectiles: impl IntoIterator<Item = &'a crate::projectiles::Projectile>,
    ) {
        // A newly lent region can receive the same propagation at setup and again before its
        // first tick. Each propagation gets a unique revision, so keep the mutable fields in place
        // when they already hold that revision.
        if self.revision != from.revision {
            self.sources.clone_from(&from.sources);
            self.fields.copy_finished_from(&from.fields);
            self.levels.clone_from(&from.levels);
            self.stored.clone_from(&from.stored);
            self.spawn_sources.clone_from(&from.spawn_sources);
            self.revision = from.revision;
        }
        self.travel_only = from.travel_only;
        self.player_spawn.clone_from(&from.player_spawn);
        self.recording = from.recording;
        self.changes.clone_from(&from.changes);
        self.alias.clone_from(&from.alias);
        self.paused.clone_from(&from.paused);
        self.ender_pearl.clear();
        self.adopt_ender_pearls(projectiles);
    }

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
        let mut levels = self.levels_unpaused();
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
    /// Moves another game's live `ENDER_PEARL` tickets into this one (a merged or landed region).
    /// A chunk already ticketed keeps the longer timeout.
    pub fn absorb_ender_pearls(&mut self, from: &mut Self) {
        for ticket in from.ender_pearl.drain(..) {
            carry_timed(&mut self.ender_pearl, ticket);
        }
    }
    /// Takes out the `PORTAL` tickets on the chunks `on` accepts, for the game that owns that ground now (regions):
    /// a copy left behind would never count down.
    pub fn take_portal_tickets(
        &mut self,
        mut on: impl FnMut((i32, i32)) -> bool,
    ) -> Vec<PortalTicket> {
        self.portal.extract_if(.., |t| on(t.chunk)).collect()
    }
    /// Takes in `PORTAL` tickets of another game, with the ticks they have left. A chunk already ticketed
    /// keeps the longer timeout.
    pub fn give_portal_tickets(&mut self, tickets: impl IntoIterator<Item = PortalTicket>) {
        for ticket in tickets {
            carry_timed(&mut self.portal, ticket);
        }
    }
    /// The tickets of the ender pearls among `projectiles`, which just came into this game from another one
    /// (regions): each pearl's timer says what its ticket has left (timer + 1, as both count down once a
    /// tick). One whose timer ran out has no ticket to bring.
    pub fn adopt_ender_pearls<'a>(
        &mut self,
        projectiles: impl IntoIterator<Item = &'a crate::projectiles::Projectile>,
    ) {
        for p in projectiles {
            if p.kind == crate::projectiles::ProjectileKind::EnderPearl
                && p.ender_pearl_ticket_timer > 0
            {
                let ticket = PortalTicket {
                    chunk: (
                        (p.position.x.floor() as i32) >> 4,
                        (p.position.z.floor() as i32) >> 4,
                    ),
                    level: ENDER_PEARL_LEVEL,
                    ticks_left: p.ender_pearl_ticket_timer + 1,
                };
                carry_timed(&mut self.ender_pearl, ticket);
            }
        }
    }
    /// Drops the `ENDER_PEARL` tickets on chunks `keep` refuses: ground another game holds, where they
    /// would never count down here.
    pub fn retain_ender_pearls(&mut self, mut keep: impl FnMut((i32, i32)) -> bool) {
        self.ender_pearl.retain(|t| keep(t.chunk));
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

/// Adds a ticket with the ticks it has left, as another game or a save had it: of two of the same level on a
/// chunk, the longer timeout stays.
pub fn carry_timed(tickets: &mut Vec<PortalTicket>, ticket: PortalTicket) {
    match tickets
        .iter_mut()
        .find(|t| t.chunk == ticket.chunk && t.level == ticket.level)
    {
        Some(existing) => existing.ticks_left = existing.ticks_left.max(ticket.ticks_left),
        None => tickets.push(ticket),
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
mod tests;

#[cfg(test)]
mod tiled_tests;
