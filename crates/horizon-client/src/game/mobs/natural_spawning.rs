//! The game's side of `NaturalSpawner` (`mobs::spawn_selection`): the level
//! it reads, the spawning chunks and caps of `ServerChunkCache.tickChunks`,
//! and the mobs it adds (finalized with the game's `finalizeSpawn`).
use super::{Dim, Game, creatures::Finalized, structures::reaching};
use horizon_client::vanillagen::VanillaTerrain;
use horizon_client::{
    biome::{BiomeInfo, BiomeSpawns, SpawnEntry},
    blocks::BlockFacts,
    chunk::{BlockPrefetch, Chunk},
    chunk_map::ChunkMap,
    collisions::{SceneCollisions, no_collision_empty},
    mobs::{
        Mob, MobWorld, Species,
        data::{self, MobData},
        seen_grid::SeenGrid,
        spawn_rules::{Reason, SpawnLevel},
        spawn_selection::{
            self, Category, Counted, Heightmap, NaturalLevel, PlayerSquares, SpawnBuffers,
            SpawnCost, SpawnPlayer, SpawnRequest, SpawnState, Spawned, StructureAt,
            StructureSpawns,
        },
    },
};
use horizon_core::jmath::Floor;
use horizon_core::{
    biome::BiomeZoom,
    geometry::{Aabb, Vec3},
    position::{BlockPos, ChunkPos},
    random::{LegacyRandom, LevelRandom, RandomSource, WorldgenRandom, XoroshiroRandom},
};
use horizon_world::dimension_type::DimensionFacts;
use mod_api::{SpawnCheck, SpawnFlags, SpawnLimits};
use std::collections::HashMap;
use std::sync::Arc;
use {
    horizon_core::nbt::{Compound, Tag},
    horizon_world::registry::BlockStateId,
};

/// The natural spawning pass on the parallel tick's helper threads (docs/parallel-natural-spawning.md).
#[cfg(feature = "upstream-parallel-mobs")]
#[path = "natural_spawning/parallel.rs"]
mod parallel;

#[path = "natural_spawning/loader.rs"]
mod loader;

use horizon_client::spawn_chunk_order::{SpawnChunkTracker, shuffle_spawning_chunks};

/// A level's natural spawning policy, as mods set it through its `LevelRef`
/// (`Game::spawn_policies`): the categories' caps, which may spawn, and how
/// often each category spawns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SpawnPolicy {
    pub(super) limits: SpawnLimits,
    pub(super) flags: SpawnFlags,
    pub(super) ticks: SpawnTicks,
}

impl SpawnPolicy {
    /// Starting policy for a level that no mod has overridden: `server.toml`'s
    /// `[entities.spawn_limits]` merged onto vanilla's caps.
    pub(super) fn server_default() -> Self {
        Self {
            limits: horizon_client::mobs::spawn_tuning::default_spawn_limits(),
            ..Self::default()
        }
    }
}

/// Ticks between one category's natural spawn passes (Paper's `ticks-per-spawn`),
/// set through `LevelRef::set_ticks_per_spawn`. Vanilla: monsters every tick, creatures
/// every 400 ticks (`ServerChunkCache`'s persistent pass), the rest every tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SpawnTicks {
    monster: u32,
    creature: u32,
    ambient: u32,
    axolotls: u32,
    underground_water_creature: u32,
    water_creature: u32,
    water_ambient: u32,
}

impl Default for SpawnTicks {
    fn default() -> Self {
        Self {
            monster: 1,
            creature: 400,
            ambient: 1,
            axolotls: 1,
            underground_water_creature: 1,
            water_creature: 1,
            water_ambient: 1,
        }
    }
}

impl SpawnTicks {
    /// The ticks between `category`'s passes. `Misc` never spawns naturally: 1.
    pub(super) fn of(&self, category: Category) -> u32 {
        match category {
            Category::Monster => self.monster,
            Category::Creature => self.creature,
            Category::Ambient => self.ambient,
            Category::Axolotls => self.axolotls,
            Category::UndergroundWaterCreature => self.underground_water_creature,
            Category::WaterCreature => self.water_creature,
            Category::WaterAmbient => self.water_ambient,
            Category::Misc => 1,
        }
    }
    /// Sets one category's ticks and returns true. `Misc` is refused (false), as is 0.
    pub(super) fn set(&mut self, category: mod_api::MobCategory, ticks: u32) -> bool {
        if ticks == 0 {
            return false;
        }
        let slot = match category {
            mod_api::MobCategory::Monster => &mut self.monster,
            mod_api::MobCategory::Creature => &mut self.creature,
            mod_api::MobCategory::Ambient => &mut self.ambient,
            mod_api::MobCategory::Axolotls => &mut self.axolotls,
            mod_api::MobCategory::UndergroundWaterCreature => &mut self.underground_water_creature,
            mod_api::MobCategory::WaterCreature => &mut self.water_creature,
            mod_api::MobCategory::WaterAmbient => &mut self.water_ambient,
            _ => return false,
        };
        *slot = ticks;
        true
    }
}

#[cfg(test)]
mod spawn_ticks_tests {
    use super::*;

    #[test]
    fn spawn_ticks_default_to_vanilla_and_set_one_category() {
        let mut ticks = SpawnTicks::default();
        assert_eq!(ticks.of(Category::Monster), 1);
        assert_eq!(ticks.of(Category::Creature), 400);
        assert!(ticks.set(mod_api::MobCategory::Ambient, 20));
        assert_eq!(ticks.of(Category::Ambient), 20);
        assert_eq!(ticks.of(Category::Creature), 400);
        assert!(!ticks.set(mod_api::MobCategory::Misc, 5));
        assert!(!ticks.set(mod_api::MobCategory::Monster, 0));
        assert_eq!(ticks.of(Category::Monster), 1);
    }
}

/// `ServerLevel.canSpawnEntitiesInChunk`: the chunk is loaded and both its
/// border corners are inside `border`, as [`SpawnLevel::can_spawn_in_chunk`]
/// answers it for natural spawning.
pub(super) fn can_spawn_entities_in_chunk(
    world: &horizon_client::world::World,
    border: &horizon_client::worldborder::WorldBorder,
    cx: i32,
    cz: i32,
) -> bool {
    world.chunks.contains_key(&(cx, cz))
        && border.contains(f64::from(cx << 4), f64::from(cz << 4))
        && border.contains(
            f64::from((cx << 4).wrapping_add(15)),
            f64::from((cz << 4).wrapping_add(15)),
        )
}

/// Natural spawning's candidate chunks (`ChunkMap.collectSpawningChunks`):
/// the natural spawn chunk counter's map, in the order vanilla walks it (see
/// `spawn_chunk_order`), filtered by the union cache's proximity answers.
/// `candidates` is one pass's working list (spawning shuffles and drains it);
/// the counter and the union for the players' last chunk positions are kept
/// between ticks (the union rebuilt only when a player changes chunk or the
/// player list changes length), and proximity to players is checked live on
/// every pass. Players on the same chunk share one square, so the union costs
/// one lookup per chunk of each distinct chunk's square and the proximity one
/// distance check per player and undecided chunk of its square: no work grows
/// with pairs of players.
#[derive(Default)]
pub(super) struct SpawnScratch {
    pub(super) candidates: Vec<(i32, i32)>,
    /// `DistanceManager.naturalSpawnChunkCounter`: the chunks within 8 of a
    /// player's chunk, in the order `getSpawnCandidateChunks` hands them out.
    tracker: SpawnChunkTracker,
    /// Each player's chunk at the last pass.
    chunks: Vec<(i32, i32)>,
    /// The distinct chunks of `chunks`, in order of their first player.
    groups: Vec<(i32, i32)>,
    /// Each player's index in `groups`.
    group_of: Vec<u32>,
    /// The union: each chunk once, ordered by the first player whose square
    /// holds it, then dx/dz.
    union: Vec<(i32, i32)>,
    /// For each group, the index in `union` of each chunk of its square, in
    /// dx/dz order (`SQUARE` per group).
    group_slots: Vec<u32>,
    /// One pass's answers: whether a player is close enough to each union
    /// chunk, and whether a group's sure chunks are marked already.
    close: Vec<bool>,
    marked: Vec<bool>,
    /// The rebuild's lookups: chunk to group, and chunk to union index (a
    /// dense grid over the squares' bounding box, a map when that is sparse).
    /// The maps take the Fx hash: a spread-out crowd fills them with millions
    /// of chunk keys per rebuild, and only lookups use them, never iteration.
    group_index: horizon_client::fast_hash::FxHashMap<(i32, i32), u32>,
    grid: Vec<u32>,
    slot_index: horizon_client::fast_hash::FxHashMap<(i32, i32), u32>,
    /// The dense grid's bounding box: its origin, width and height in cells,
    /// and whether the last rebuild used it (else `slot_index` answers).
    grid_origin: (i64, i64),
    grid_w: i64,
    grid_h: i64,
    union_dense: bool,
    /// Reusable buffer for spawn players across ticks to avoid heap allocation.
    pub(super) spawn_players: Vec<SpawnPlayer>,
    /// The spawn state's allocations, reused across passes.
    spawn_buffers: SpawnBuffers,
}
/// The chunks of a player's 17×17 square.
const SQUARE: usize = 289;
/// The most cells the dense union grid may take (16 MiB of `u32`).
const DENSE_CELLS: i64 = 1 << 22;
/// The square's indices (`(dx + 8) * 17 + dz + 8`) whose chunk middle is
/// within 128 blocks of every position in the centre chunk, and those within
/// 128 blocks of only some: the others are beyond it from all of them.
///
/// For `px` in `[16 * pcx, 16 * pcx + 16)` and `cx = pcx + dx`, the exact
/// `16 * cx + 8 - px` lies in `(16 * dx - 8, 16 * dx + 8]`; rounding is
/// monotone and those bounds are representable, so the rounded difference,
/// its square and the rounded sum of squares stay between the bounds' (exact,
/// small integer) values. `close_enough_for_spawning` therefore answers the
/// same as the bounds do whenever both bounds agree.
fn square_reach() -> &'static (Vec<u16>, Vec<u16>) {
    static REACH: std::sync::LazyLock<(Vec<u16>, Vec<u16>)> = std::sync::LazyLock::new(|| {
        let (mut sure, mut maybe) = (Vec::new(), Vec::new());
        for k in 0..SQUARE as u16 {
            let (ax, az) = ((i64::from(k / 17) - 8).abs(), (i64::from(k % 17) - 8).abs());
            let far = (16 * ax + 8).pow(2) + (16 * az + 8).pow(2);
            let near = (16 * ax - 8).max(0).pow(2) + (16 * az - 8).max(0).pow(2);
            if far < 16384 {
                sure.push(k);
            } else if near < 16384 {
                maybe.push(k);
            }
        }
        (sure, maybe)
    });
    &REACH
}
impl SpawnScratch {
    fn chunk(p: &LevelPlayer) -> (i32, i32) {
        (
            p.position.x.floor() as i32 >> 4,
            p.position.z.floor() as i32 >> 4,
        )
    }
    /// Move the counter with the players' sections (`SectionPos.of(player)`):
    /// `ChunkMap.move` and `updatePlayerStatus`, in the order they are listed,
    /// then `runAllUpdates` works the queue off (`getNaturalSpawnChunkCount`
    /// flushes it the same way).
    ///
    /// The counter's only reader is `collect`, which calls this first, so a
    /// section change reaches the counter at the next pass that runs. Ticks
    /// that run no pass at all leave nothing unread either: a frozen tick
    /// feeds it at the next unfrozen pass, with the section it left, and the
    /// two that never pass again, a debug world (`tickChunks` does nothing)
    /// and the entity ids exhausted (nothing spawns until the world reopens),
    /// have no spawning pass left to read it. Vanilla moves the counter on
    /// every movement packet where Horizon keeps one position per player per
    /// tick, so a player's several moves in one tick reach it as the last one,
    /// and two players' moves in one tick in the level's order rather than the
    /// packet order (both left as is, see #16223).
    fn track(&mut self, players: &[LevelPlayer]) {
        for p in players {
            let (x, z) = Self::chunk(p);
            self.tracker
                .place(p.uuid, [x, p.position.y.floor() as i32 >> 4, z]);
        }
        self.tracker
            .retain(|id| players.iter().any(|p| p.uuid == id));
        self.tracker.run_updates();
    }
    /// Whether `p` stands inside chunk `c` (a NaN or saturated position does
    /// not) and its whole square's middles fit `close_enough_for_spawning`'s
    /// `i32` maths, so `square_reach` holds for it.
    fn inside(p: &LevelPlayer, c: (i32, i32)) -> bool {
        let within = |v: f64, c: i32| {
            let lo = i64::from(c) * 16;
            lo - 128 >= i64::from(i32::MIN)
                && lo + 136 <= i64::from(i32::MAX)
                && v >= lo as f64
                && v < (lo + 16) as f64
        };
        within(p.position.x, c.0) && within(p.position.z, c.1)
    }
    /// Bring the union up to date with the players' chunks: nothing to do
    /// while every player stays in its chunk, else one pass over the distinct
    /// chunks' squares in player order.
    fn prepare(&mut self, players: &[LevelPlayer]) {
        if players.len() == self.chunks.len()
            && players
                .iter()
                .zip(&self.chunks)
                .all(|(p, &c)| Self::chunk(p) == c)
        {
            return;
        }
        self.chunks.clear();
        self.chunks.extend(players.iter().map(Self::chunk));
        self.groups.clear();
        self.group_of.clear();
        self.group_index.clear();
        for &c in &self.chunks {
            let next = self.groups.len() as u32;
            let g = *self.group_index.entry(c).or_insert(next);
            if g == next {
                self.groups.push(c);
            }
            self.group_of.push(g);
        }
        self.union.clear();
        self.group_slots.clear();
        let Some(&(fx, fz)) = self.groups.first() else {
            self.union_dense = false;
            self.grid_origin = (0, 0);
            self.grid_w = 0;
            self.grid_h = 0;
            self.grid.clear();
            self.slot_index.clear();
            return;
        };
        let (mut x0, mut z0, mut x1, mut z1) = (fx, fz, fx, fz);
        for &(x, z) in &self.groups {
            (x0, x1) = (x0.min(x), x1.max(x));
            (z0, z1) = (z0.min(z), z1.max(z));
        }
        let (x0, z0) = (i64::from(x0) - 8, i64::from(z0) - 8);
        let (w, h) = (i64::from(x1) + 8 - x0 + 1, i64::from(z1) + 8 - z0 + 1);
        let limit = DENSE_CELLS.min(16 * SQUARE as i64 * self.groups.len() as i64);
        // w and h are below 2^29 each, so the product fits an i64.
        let dense = w * h <= limit;
        self.union_dense = dense;
        self.grid_origin = (x0, z0);
        self.grid_w = w;
        self.grid_h = h;
        if dense {
            self.grid.clear();
            self.grid.resize((w * h) as usize, u32::MAX);
        } else {
            self.slot_index.clear();
        }
        for &(gx, gz) in &self.groups {
            for dx in -8..=8 {
                for dz in -8..=8 {
                    let c = (gx + dx, gz + dz);
                    let next = self.union.len() as u32;
                    let slot = if dense {
                        let i = ((i64::from(c.0) - x0) * h + (i64::from(c.1) - z0)) as usize;
                        if self.grid[i] == u32::MAX {
                            self.grid[i] = next;
                        }
                        self.grid[i]
                    } else {
                        *self.slot_index.entry(c).or_insert(next)
                    };
                    if slot == next {
                        self.union.push(c);
                    }
                    self.group_slots.push(slot);
                }
            }
        }
    }
    /// Fill `candidates` with the counter's chunks, in its order, that are
    /// within 128 blocks of a non-spectator holding them in its square (or
    /// held by a mod ticket that forces natural spawning) and that `keep`
    /// accepts; the union cache answers the proximity half. Returns the
    /// counter's size (`getNaturalSpawnChunkCount`).
    fn collect(
        &mut self,
        players: &[LevelPlayer],
        mut forced: impl FnMut((i32, i32)) -> bool,
        mut keep: impl FnMut((i32, i32)) -> bool,
    ) -> i32 {
        self.track(players);
        self.prepare(players);
        let (dense, origin, w, h) = (self.union_dense, self.grid_origin, self.grid_w, self.grid_h);
        let Self {
            candidates,
            tracker,
            groups,
            group_of,
            union,
            group_slots,
            close,
            marked,
            grid,
            slot_index,
            ..
        } = self;
        let (sure, maybe) = square_reach();
        close.clear();
        close.resize(union.len(), false);
        marked.clear();
        marked.resize(groups.len(), false);
        for (p, &g) in players.iter().zip(group_of.iter()) {
            // close_enough_for_spawning is false for a spectator.
            if p.spectator {
                continue;
            }
            let g = g as usize;
            let (gx, gz) = groups[g];
            let slots = &group_slots[g * SQUARE..(g + 1) * SQUARE];
            let inside = Self::inside(p, (gx, gz));
            if inside && !marked[g] {
                marked[g] = true;
                for &k in sure {
                    close[slots[usize::from(k)] as usize] = true;
                }
            }
            let mut check = |k: usize| {
                let slot = slots[k] as usize;
                let c = (gx + k as i32 / 17 - 8, gz + k as i32 % 17 - 8);
                if !close[slot] && close_enough_for_spawning(p, c) {
                    close[slot] = true;
                }
            };
            if inside {
                for &k in maybe {
                    check(usize::from(k));
                }
            } else {
                for k in 0..SQUARE {
                    check(k);
                }
            }
        }
        candidates.clear();
        let count = tracker.len() as i32;
        for c in tracker.chunks() {
            let near = if dense {
                let dx = i64::from(c.0) - origin.0;
                let dz = i64::from(c.1) - origin.1;
                if dx < 0 || dx >= w || dz < 0 || dz >= h {
                    false
                } else {
                    grid.get((dx * h + dz) as usize)
                        .is_some_and(|&slot| slot != u32::MAX && close[slot as usize])
                }
            } else {
                slot_index.get(&c).is_some_and(|&slot| close[slot as usize])
            };
            if (near || forced(c)) && keep(c) {
                candidates.push(c);
            }
        }
        count
    }
}

/// A player in the level in place, as spawning and despawning see it.
#[derive(Clone)]
pub(super) struct LevelPlayer {
    pub(super) uuid: u128,
    pub(super) position: Vec3,
    pub(super) bounds: Aabb,
    pub(super) alive: bool,
    pub(super) creative: bool,
    pub(super) spectator: bool,
}
impl LevelPlayer {
    pub(super) fn guest(g: &horizon_client::lan::guest::Guest) -> Self {
        Self {
            uuid: g.uuid,
            position: Vec3::new(g.position[0], g.position[1], g.position[2]),
            bounds: super::lan_mobs::guest_bounds(g),
            alive: !g.dead,
            creative: g.creative(),
            spectator: g.spectator(),
        }
    }
    fn distance_sqr(&self, x: f64, y: f64, z: f64) -> f64 {
        (self.position.x - x).powi(2)
            + (self.position.y - y).powi(2)
            + (self.position.z - z).powi(2)
    }
    /// `Level.hasNearbyAlivePlayer`'s test of one player (any distance for a
    /// negative range).
    fn alive_near(&self, x: f64, y: f64, z: f64, range: f64) -> bool {
        self.alive && !self.spectator && (range < 0.0 || self.distance_sqr(x, y, z) < range * range)
    }
}
/// `ChunkMap.euclideanDistanceSquared` below 128 blocks
/// (`playerIsCloseEnoughForSpawning`).
fn close_enough_for_spawning(p: &LevelPlayer, (cx, cz): (i32, i32)) -> bool {
    let (x, z) = (
        f64::from(cx * 16 + 8) - p.position.x,
        f64::from(cz * 16 + 8) - p.position.z,
    );
    !p.spectator && x * x + z * z < 16384.0
}
/// `ChunkMap.skipPlayer`: with `spectatorsGenerateChunks` false a spectator
/// is not added to the distance manager, so its chunks never enlarge the
/// natural-spawn chunk count the caps divide by.
fn skip_spectators(players: &mut Vec<LevelPlayer>, spectators_generate_chunks: bool) {
    if !spectators_generate_chunks {
        players.retain(|p| !p.spectator);
    }
}
/// How many chunks ahead of the spawning pass each part of a chunk starts loading. The chunks come
/// shuffled, so without this nearly every attempt's first block read waits for memory at each step.
const PREFETCH_AHEAD: [(usize, BlockPrefetch); 4] = [
    (12, BlockPrefetch::Record),
    (8, BlockPrefetch::Lists),
    (5, BlockPrefetch::Sections),
    (2, BlockPrefetch::Palettes),
];
/// Starts loading the chunks of `rest`, the pass's chunks from the current one on, that its next
/// steps read. It changes no value and draws nothing.
#[inline]
fn prefetch_spawning_chunks(chunks: &ChunkMap, rest: &[(i32, i32)]) {
    for (ahead, stage) in PREFETCH_AHEAD {
        if let Some(&(x, z)) = rest.get(ahead)
            && let Some(chunk) = chunks.get_chunk(x, z)
        {
            chunk.prefetch_blocks(stage);
        }
    }
}
/// Advance `ServerChunkCache.tickSpawningChunk` over `candidates[cursor..]`,
/// interleaving each random-ticking chunk's 1-in-100,000 thunder roll with that
/// chunk's spawn attempts on the same `random` stream. Returns `Some((cx, cz))`
/// when a chunk's thunder roll hits so the caller can drop its immutable borrow,
/// strike `(cx, cz)`, and resume with `rolled_current = true` at the same
/// `cursor`. `upcoming` sees the chunks left, from the current one on, before each.
fn advance_spawning_chunks<R: RandomSource>(
    candidates: &[(i32, i32)],
    cursor: &mut usize,
    rolled_current: &mut bool,
    random: &mut R,
    mut random_ticking: impl FnMut(i32, i32) -> bool,
    mut spawn_chunk: impl FnMut((i32, i32), &mut R),
    upcoming: impl Fn(&[(i32, i32)]),
) -> Option<(i32, i32)> {
    while *cursor < candidates.len() {
        upcoming(&candidates[*cursor..]);
        let chunk = candidates[*cursor];
        if !*rolled_current
            && random_ticking(chunk.0, chunk.1)
            && random.next_int_bound(100_000).unwrap_or(1) == 0
        {
            return Some(chunk);
        }
        *rolled_current = false;
        spawn_chunk(chunk, random);
        *cursor += 1;
    }
    None
}

/// Leaves out the players that share a uuid with a fake player, in the list's order. A few fake
/// players are scanned (contiguous uuids); a crowd of them asks a set, as the scan costs every fake
/// player per player.
fn skip_fakes(players: &mut Vec<LevelPlayer>, fakes: &[u128]) {
    const SCANNED_FAKES: usize = 16;
    if fakes.len() <= SCANNED_FAKES {
        players.retain(|p| !fakes.contains(&p.uuid));
    } else {
        let fakes: horizon_client::fast_hash::FxHashSet<u128> = fakes.iter().copied().collect();
        players.retain(|p| !fakes.contains(&p.uuid));
    }
}
/// The chunks within 8 of a player, in `scratch.candidates`, and for each in
/// `scratch.close` whether a non-spectator is within 128 blocks or `forced`
/// says a ticket holds it for natural spawning. How many there are.
/// `EntityGetter.getNearestPlayer(x, y, z, -1, false)`: the nearest
/// non-spectator, alive or not.
pub(super) fn nearest_player(
    players: &[LevelPlayer],
    x: f64,
    y: f64,
    z: f64,
) -> Option<&LevelPlayer> {
    let mut best: Option<(&LevelPlayer, f64)> = None;
    for p in players.iter().filter(|p| !p.spectator) {
        let d = p.distance_sqr(x, y, z);
        if best.is_none_or(|(_, b)| d < b) {
            best = Some((p, d));
        }
    }
    best.map(|(p, _)| p)
}

/// [`nearest_player`] for many positions: the non-spectators by the 64-block
/// square they stand in, searched ring by ring outwards from the position.
/// Every mob asks each tick, and with players spread over the map that was a
/// look at every player for every mob.
pub(super) struct NearestPlayers<'p> {
    players: &'p [LevelPlayer],
    cells: horizon_client::fast_hash::FxHashMap<(i64, i64), Vec<usize>>,
    /// The cells' bounding box: (x0, z0, x1, z1).
    bounds: (i64, i64, i64, i64),
    /// Few players, or one too far out for cells: every question scans.
    scan: bool,
}
impl<'p> NearestPlayers<'p> {
    const CELL: f64 = 64.0;
    /// Further out than any world border: such positions are answered by a scan.
    const FAR: f64 = 1.0e9;
    pub(super) fn new(players: &'p [LevelPlayer]) -> Self {
        let mut cells = horizon_client::fast_hash::FxHashMap::<(i64, i64), Vec<usize>>::default();
        let mut bounds = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        let mut scan = players.len() <= 8;
        for (i, p) in players.iter().enumerate().filter(|(_, p)| !p.spectator) {
            if !(p.position.x.abs() < Self::FAR && p.position.z.abs() < Self::FAR) {
                // Past any world border (or not a number): scans answer.
                scan = true;
                break;
            }
            let key = Self::cell(p.position.x, p.position.z);
            cells.entry(key).or_default().push(i);
            bounds = (
                bounds.0.min(key.0),
                bounds.1.min(key.1),
                bounds.2.max(key.0),
                bounds.3.max(key.1),
            );
        }
        Self {
            players,
            cells,
            bounds,
            scan,
        }
    }
    fn cell(x: f64, z: f64) -> (i64, i64) {
        ((x / Self::CELL).floor_i64(), (z / Self::CELL).floor_i64())
    }
    /// The same player [`nearest_player`] finds: the nearest, the first in
    /// the list among equals.
    pub(super) fn nearest(&self, x: f64, y: f64, z: f64) -> Option<&'p LevelPlayer> {
        if self.scan || !(x.abs() < Self::FAR && z.abs() < Self::FAR) {
            return nearest_player(self.players, x, y, z);
        }
        if self.cells.is_empty() {
            return None;
        }
        let (qx, qz) = Self::cell(x, z);
        let (x0, z0, x1, z1) = self.bounds;
        let last = (qx - x0)
            .abs()
            .max((qx - x1).abs())
            .max((qz - z0).abs())
            .max((qz - z1).abs());
        let mut best: Option<(usize, f64)> = None;
        let mut looked = 0usize;
        for ring in 0..=last {
            let mut look = |kx: i64, kz: i64| {
                looked += 1;
                // No player stands in a cell outside the bounds the cells
                // were built from: looking there only hashes an empty key.
                if kx < x0 || kx > x1 || kz < z0 || kz > z1 {
                    return;
                }
                for &i in self.cells.get(&(kx, kz)).into_iter().flatten() {
                    let d = self.players[i].distance_sqr(x, y, z);
                    if best.is_none_or(|(b, bd)| d < bd || d == bd && i < b) {
                        best = Some((i, d));
                    }
                }
            };
            if ring == 0 {
                look(qx, qz);
            } else {
                for k in -ring..=ring {
                    look(qx + k, qz - ring);
                    look(qx + k, qz + ring);
                }
                for k in 1 - ring..ring {
                    look(qx - ring, qz + k);
                    look(qx + ring, qz + k);
                }
            }
            // Everyone outside the block of cells searched so far is at
            // least the distance to that block's edge away, on one axis at
            // least that far. The distances are rounded sums: one exactly
            // at the edge rounded down to it could tie the one found and be
            // earlier in the list, so the search stops only for a player
            // strictly nearer than the edge. The edge distance is exact
            // where the whole-ring bound was not: a question in a cell's
            // middle is a whole cell from the far edge, not one ring of
            // cells from everywhere, so a same-cell find often ends the
            // search without the next ring's lookups.
            let edge = |q: i64, v: f64| {
                let lo = (q - ring) as f64 * Self::CELL;
                let hi = (q + ring + 1) as f64 * Self::CELL;
                (v - lo).min(hi - v)
            };
            let bound = edge(qx, x).min(edge(qz, z));
            if best.is_some_and(|(_, d)| d < bound * bound) {
                break;
            }
            if looked > self.players.len() * 4 {
                return nearest_player(self.players, x, y, z);
            }
        }
        best.map(|(i, _)| &self.players[i])
    }
}

/// Up to this many players, a spawn start measures to every one.
const PLAYERS_SCANNED: usize = 8;
/// Whether any loaded mod listens to `potential_spawns`.
fn potential_spawns_hooked() -> bool {
    mod_api::__private::listened(mod_api::HookId::PotentialSpawns)
}

/// What a level reads of the game beyond its world view, for the serial pass (`&Game`, which also
/// answers the server mods) and for a lane of the parallel one ([`NoGame`]).
pub(super) trait LevelHost: Sized {
    /// The game's mobs, scanned for a box query before the grid is built.
    fn mobs(&self) -> &[Mob];
    /// Whether server mods hear `potential_spawns` on this host (`false` on a parallel lane).
    fn spawn_hooks(&self) -> bool {
        false
    }
    fn potential_spawns(&self, category: Category, pos: [i32; 3], entries: &mut Vec<SpawnEntry>);
    /// `mob_spawn_placement_check` for the level's spawn at `at`; `vanilla` where nothing listens.
    fn placement_check(
        _: &Level<'_, Self>,
        _: &str,
        _: Reason,
        _: [i32; 3],
        vanilla: bool,
    ) -> bool {
        vanilla
    }
    /// `mob_spawn_position_check` for a spawn at `at`.
    fn position_check(
        _: &Level<'_, Self>,
        _: &str,
        _: Reason,
        _: [f64; 3],
        _: spawn_selection::Pending,
    ) -> SpawnCheck {
        SpawnCheck::Default
    }
}
impl LevelHost for &Game<'_> {
    fn mobs(&self) -> &[Mob] {
        &self.mobs
    }
    fn spawn_hooks(&self) -> bool {
        potential_spawns_hooked()
    }
    fn potential_spawns(&self, category: Category, pos: [i32; 3], entries: &mut Vec<SpawnEntry>) {
        let mut canceled = false;
        self.native_potential_spawns(self.dim.id(), category.name(), pos, entries, &mut canceled);
        if canceled {
            entries.clear();
        }
    }
    fn placement_check(
        level: &Level<'_, Self>,
        entity: &str,
        reason: Reason,
        at: [i32; 3],
        vanilla: bool,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::MobSpawnPlacementCheck) {
            return vanilla;
        }
        let mut result = SpawnCheck::Default;
        level.game.native_mob_spawn_placement_check(
            mod_api::__private::MobSpawnPlacementCheckCall {
                dimension: level.game.dim.id(),
                kind: entity,
                reason,
                pos: BlockPos::new(at[0], at[1], at[2]),
                default_result: vanilla,
                level: level.level_ref(),
                spawner: level.spawner,
                result: &mut result,
            },
        );
        match result {
            SpawnCheck::Succeed => true,
            SpawnCheck::Fail => false,
            _ => vanilla,
        }
    }
    /// Vanilla creates the mob before its position checks, so with a listener
    /// the mob a fresh spawn is about to create is created here, the way the
    /// spawn creates it, lent to the listeners, and handed on to the spawn
    /// ([`Level::take_checked`]); a refused check drops it
    /// ([`NaturalLevel::position_refused`]). Creating it draws nothing from
    /// the level's random. A site that does not create the mob fresh (a
    /// spawner's entity data, chunk generation's packs) lends its kind and
    /// position only. With no listener nothing is created.
    fn position_check(
        level: &Level<'_, Self>,
        entity: &str,
        reason: Reason,
        at: [f64; 3],
        pending: spawn_selection::Pending,
    ) -> SpawnCheck {
        let mut result = SpawnCheck::Default;
        if !mod_api::__private::listened(mod_api::HookId::MobSpawnPositionCheck) {
            return result;
        }
        // An earlier check's mob that no spawn took is not this one.
        level.checked.take();
        let provisional = level.provisional.get();
        let mut mob = pending
            .fresh
            .then(|| level.host.mob_types.get(entity))
            .flatten()
            .map(|kind| {
                let [x, y, z] = at;
                Mob::new(
                    level.provisional_id(),
                    kind.clone(),
                    Vec3::new(x, y, z),
                    pending.yaw,
                )
            });
        let level_ref = level.level_ref();
        level
            .game
            .lend_unspawned(entity, at, mob.as_mut(), |handle, _| {
                level.game.native_mob_spawn_position_check(
                    mod_api::__private::MobSpawnPositionCheckCall {
                        dimension: level.game.dim.id(),
                        kind: entity,
                        reason,
                        pos: at,
                        level: level_ref,
                        spawner: level.spawner,
                        mob: handle,
                        result: &mut result,
                    },
                );
            });
        if let Some(mob) = mob {
            *level.checked.borrow_mut() = Some(Checked { mob, provisional });
        }
        result
    }
}
/// A lane has no `Game`: it asks no mod and finds the mobs in the shared grid.
#[cfg_attr(not(feature = "upstream-parallel-mobs"), allow(dead_code))]
pub(super) struct NoGame;
impl LevelHost for NoGame {
    fn mobs(&self) -> &[Mob] {
        &[]
    }
    fn potential_spawns(&self, _: Category, _: [i32; 3], _: &mut Vec<SpawnEntry>) {}
}
/// Shared borrows of the game (`Sync`) so a lane's level can read them without `Game`.
#[derive(Clone)]
#[cfg_attr(not(feature = "upstream-parallel-mobs"), allow(dead_code))]
pub(super) struct SpawnHost<'g> {
    pub(super) biome_zoom: BiomeZoom,
    /// The overworld clock's total (`Level.getOverworldClockTime`), which every
    /// level's local difficulty is built on, whatever its own clock says.
    pub(super) overworld_clock: i64,
    pub(super) border: &'g horizon_core::geometry::border::BorderGeometry,
    pub(super) mob_types: &'g HashMap<String, Arc<horizon_client::mobs::MobType>>,
    pub(super) spawn_mob_types:
        &'g horizon_client::fast_hash::FxHashMap<String, spawn_selection::MobType>,
    pub(super) structure_spawns: &'g StructureSpawns,
    /// The terrain that locates the structures (the end state's).
    pub(super) locator: Option<Arc<VanillaTerrain>>,
    pub(super) respawn: Option<[i32; 3]>,
    pub(super) spawn_mobs: bool,
    /// `ServerLevel.isSpawningMonsters`, which finalizeSpawn reads.
    pub(super) spawning_monsters: bool,
    /// The tables a finalizeSpawn reads besides the level ([`Game::finalize_spawn_data`]).
    pub(super) registries: &'g horizon_client::mobs::finalize::SpawnRegistries,
    pub(super) enchantments: &'g horizon_client::enchant::Enchantments,
    pub(super) items: &'g horizon_client::items::Items,
    pub(super) camel_husk_size: (f32, f32),
}
/// The game level as natural spawning reads it.
pub(super) type GameLevel<'g, 'a> = Level<'g, &'g Game<'a>>;
/// A list a level builds the first time it is read (and never if it is not).
pub(super) type LazyList<'g, T> = std::cell::LazyCell<Vec<T>, Box<dyn FnOnce() -> Vec<T> + 'g>>;
/// A [`LazyList`] that is already built. Only the parallel lanes (`upstream-parallel-mobs`) build one.
#[cfg(feature = "upstream-parallel-mobs")]
pub(super) fn ready_list<'g, T: 'g>(list: Vec<T>) -> LazyList<'g, T> {
    std::cell::LazyCell::new(Box::new(move || list))
}
pub(super) struct Level<'g, H> {
    pub(super) game: H,
    pub(super) host: SpawnHost<'g>,
    /// The grids a pass builds once for all its lanes' levels.
    pub(super) shared_boxes: Option<&'g MobBoxes>,
    pub(super) shared_squares: Option<&'g PlayerSquares>,
    /// The chickens a jockey can take (alive, not ridden, not riding) with their boxes, in the
    /// game's order, which a lane's level has in place of the game's mobs.
    #[cfg_attr(not(feature = "upstream-parallel-mobs"), allow(dead_code))]
    pub(super) shared_chickens: Option<&'g [(u32, Aabb)]>,
    pub(super) w: MobWorld<'g>,
    /// Every player in the level ([`Game::level_players`]), listed when first read: a trial spawner
    /// builds its level every tick and reads them only when it spawns.
    pub(super) players: LazyList<'g, LevelPlayer>,
    /// Where the non-spectators among them are (`getNearestPlayer`), also listed when first read.
    pub(super) nearest: LazyList<'g, [f64; 3]>,
    /// `nearest` by square, built when a spawn start first asks with more
    /// than [`PLAYERS_SCANNED`] players.
    pub(super) player_squares: std::cell::OnceCell<PlayerSquares>,
    /// Boxes of the mobs this pass created, not yet in the game's list.
    pub(super) pending: std::cell::RefCell<Vec<Aabb>>,
    /// The types and boxes of what a spawner created this tick.
    pub(super) pending_ids: std::cell::RefCell<Vec<(String, Aabb)>>,
    /// The mobs this pass's finalizeSpawn calls made (jockeys and mounts),
    /// and the chicken-jockey links on mobs already in the game's list, both
    /// applied by [`Game::add_spawned`].
    pub(super) spawned: std::cell::RefCell<Vec<Mob>>,
    pub(super) rides: std::cell::RefCell<Vec<(u32, u32)>>,
    /// How many provisional ids the pass has handed out (`u32::MAX - n`),
    /// mapped to real ones by [`Game::add_spawned`].
    pub(super) provisional: std::cell::Cell<u32>,
    /// The game's mobs by box, built once a pass has asked more than
    /// [`SCANNED_QUERIES`] box queries (the mobs do not change while it
    /// holds the game); the first ones scan, as the build costs a few scans.
    pub(super) boxes: std::cell::OnceCell<MobBoxes>,
    pub(super) box_queries: std::cell::Cell<u32>,
    /// 1-slot cached chunk column for block, light, heightmap, biome, and
    /// structure reads during a spawn pass.
    pub(super) last_chunk: std::cell::Cell<Option<((i32, i32), Option<&'g Chunk>)>>,
    /// Water ambient spawns check a biome tag and then the list at the same
    /// position. Cache the resolved zoomed biome id when the uniform-section
    /// bypass does not apply.
    last_zoom: std::cell::Cell<Option<(BlockPos, Option<u16>)>>,
    /// The `SpawnGroupData` the pack being spawned has so far.
    pub(super) group: std::cell::RefCell<Option<horizon_client::mobs::finalize::Group>>,
    /// The entity types some biome of the level gives a spawn cost (the
    /// nether's few): for any other the cost is none wherever it stands, and
    /// spawning asks for one for every loaded mob each tick.
    pub(super) costed: Vec<&'g str>,
    /// The spawner block whose tick this pass is, told to the spawn checks;
    /// None for natural spawning and the other passes.
    pub(super) spawner: Option<mod_api::Spawner>,
    /// Pre-decided `spawner_active` result for a monster spawner tick, so
    /// `BaseSpawner::server_tick` does not re-ask listeners or reject a
    /// mod-activated spawner.
    pub(super) spawner_active: Option<bool>,
    /// The mob a listened position check created and lent, which the spawn
    /// that follows takes rather than creating it again ([`Checked`]).
    checked: std::cell::RefCell<Option<Checked>>,
}
/// The mob a listened `mob_spawn_position_check` created for its lend, held
/// until the spawn takes it, and the provisional count before it was
/// created: a refused check drops the mob and gives the id back, so a refused
/// attempt leaves the pass as an unlistened one would.
struct Checked {
    mob: Mob,
    provisional: u32,
}
const SCANNED_QUERIES: u32 = 8;
/// A mob not removed: its index in `Game::mobs`, box, alive, and whether
/// it is a living shulker.
type MobBox = (usize, Aabb, bool, bool);
fn mob_box(i: usize, m: &Mob) -> MobBox {
    let alive = m.alive();
    (
        i,
        m.bounds(),
        alive,
        alive && m.species() == Species::Shulker,
    )
}
fn scan_mobs(mobs: &[Mob]) -> impl Iterator<Item = MobBox> + '_ {
    mobs.iter()
        .enumerate()
        .filter(|(_, m)| !m.removed)
        .map(|(i, m)| mob_box(i, m))
}
/// The boxes of the game's mobs not removed, and a grid over them.
pub(super) struct MobBoxes {
    entries: Vec<MobBox>,
    grid: SeenGrid,
}
impl MobBoxes {
    fn new(mobs: &[Mob]) -> Self {
        let entries: Vec<_> = scan_mobs(mobs).collect();
        let grid = SeenGrid::new(entries.iter().map(|e| e.1));
        Self { entries, grid }
    }
    /// The entries whose boxes meet `area` (and possibly a few more).
    fn near(&self, area: Aabb) -> impl Iterator<Item = MobBox> + '_ {
        let mut near = Vec::new();
        let indexed = self.grid.candidates(area, &mut near);
        let all = (!indexed).then(|| self.entries.iter());
        near.into_iter()
            .map(|i| self.entries[i as usize])
            .chain(all.into_iter().flatten().copied())
    }
}
impl<'g, H: LevelHost> Level<'g, H> {
    /// Active 1-slot chunk lookup, avoiding repeated `world.chunks.get_chunk`
    /// hash probes while validating positions in the same chunk.
    #[inline]
    fn chunk_at(&self, cx: i32, cz: i32) -> Option<&'g Chunk> {
        if let Some((key, chunk)) = self.last_chunk.get()
            && key == (cx, cz)
        {
            return chunk;
        }
        let chunk = self.w.world.chunks.get_chunk(cx, cz);
        self.last_chunk.set(Some(((cx, cz), chunk)));
        chunk
    }
    /// The mobs not removed whose boxes may meet `area` (callers test them).
    fn mobs_near(&self, area: Aabb) -> impl Iterator<Item = MobBox> + '_ {
        let boxes = self.shared_boxes.or_else(|| {
            let asked = self.box_queries.get() + 1;
            self.box_queries.set(asked);
            if asked <= SCANNED_QUERIES && self.boxes.get().is_none() {
                return None;
            }
            Some(self.boxes.get_or_init(|| MobBoxes::new(self.game.mobs())))
        });
        // Exactly one source is active, so both paths can share a concrete iterator.
        let scan = if boxes.is_none() {
            self.game.mobs()
        } else {
            &[]
        };
        scan_mobs(scan).chain(boxes.into_iter().flat_map(move |grid| grid.near(area)))
    }
    /// Tests boxes in any order, with the same scan budget as `mobs_near`.
    fn any_mob_near(&self, area: Aabb, hit: impl Fn(MobBox) -> bool) -> bool {
        let boxes = self.shared_boxes.or_else(|| {
            let asked = self.box_queries.get() + 1;
            self.box_queries.set(asked);
            if asked <= SCANNED_QUERIES && self.boxes.get().is_none() {
                return None;
            }
            Some(self.boxes.get_or_init(|| MobBoxes::new(self.game.mobs())))
        });
        if let Some(boxes) = boxes {
            return boxes.grid.any_in(
                area,
                boxes.entries.len(),
                |i| hit(boxes.entries[i as usize]),
            );
        }
        self.game
            .mobs()
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.removed)
            .any(|(i, m)| hit(mob_box(i, m)))
    }
    fn has_shulker_collision(&self, bounds: Aabb) -> bool {
        let grown = bounds.inflate(Vec3::new(1e-7, 1e-7, 1e-7));
        self.any_mob_near(grown, |(_, b, _, shulker)| shulker && b.intersects(grown))
            || self
                .pending_ids
                .borrow()
                .iter()
                .any(|(id, b)| id == "minecraft:shulker" && b.intersects(grown))
    }
    #[inline]
    fn noise_biome_id(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        let shape = self.w.world.shape;
        let y = y.clamp(shape.min_y, shape.max_y() - 1);
        Some(self.chunk_at(x >> 4, z >> 4)?.biome(x, y, z))
    }
    fn biome(&self, x: i32, y: i32, z: i32) -> Option<&BiomeInfo> {
        Some(self.w.biomes.get(self.noise_biome_id(x, y, z)?))
    }
    /// The zoomed biome id (`BiomeManager.getBiome`): bypasses Voronoi mixing
    /// whenever all eight quart corners stay in chunk `(x >> 4, z >> 4)` and
    /// the reachable Y section(s) share a single uniform biome.
    #[inline]
    fn zoomed(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        let pos = BlockPos::new(x, y, z);
        if BiomeZoom::stays_in_column(pos) {
            let chunk = self.chunk_at(x >> 4, z >> 4)?;
            let shape = self.w.world.shape;
            if let Some(biome) = chunk.uniform_zoomed_biome_y(y, shape.min_y, shape.max_y() - 1) {
                return Some(biome);
            }
        }
        if let Some((last, result)) = self.last_zoom.get()
            && last == pos
        {
            return result;
        }
        // Near a chunk's edge the candidate cells most often agree too.
        let [cx, cy, cz] = self.w.world.agreed_zoom_cell(x, y, z).unwrap_or_else(|| {
            let quart = self.host.biome_zoom.quart_at_block(pos);
            quart.map(|q| q << 2)
        });
        let result = self.noise_biome_id(cx, cy, cz);
        self.last_zoom.set(Some((pos, result)));
        result
    }
    fn zoomed_biome(&self, x: i32, y: i32, z: i32) -> Option<&BiomeInfo> {
        Some(self.w.biomes.get(self.zoomed(x, y, z)?))
    }
    /// A provisional id, distinct within the pass and mapped to a real one
    /// by [`Game::add_spawned`].
    pub(super) fn provisional_id(&self) -> u32 {
        let n = self.provisional.get();
        self.provisional.set(n + 1);
        u32::MAX - n
    }
    /// The mob the position check of this spawn created, when one did and it
    /// is the one asked for (`entity` at `position`, facing `yaw`): the spawn
    /// goes on with it rather than creating it again.
    pub(super) fn take_checked(&self, entity: &str, position: [f64; 3], yaw: f32) -> Option<Mob> {
        let Checked { mob, .. } = self.checked.take()?;
        let at = [mob.position.x, mob.position.y, mob.position.z];
        (mob.kind.id == entity && at == position && mob.yaw == yaw).then_some(mob)
    }
}
impl<'g, 'a> GameLevel<'g, 'a> {
    /// Creates a mob the spawner accepted, finalized the game's way
    /// (`finalizeSpawn` on this pass's level, its draws on the spawner's own
    /// random, between its position draws, as vanilla interleaves them); the
    /// caller adds it with [`Game::add_spawned`].
    fn finalize_spawned<R: RandomSource>(
        &self,
        r: &SpawnRequest,
        pending: &mut Vec<Mob>,
        random: &mut R,
    ) -> Option<Spawned> {
        let mut mob = match self.take_checked(r.entity, r.position, r.yaw) {
            Some(mob) => mob,
            None => {
                let kind = self.game.res.mob_types().get(r.entity)?.clone();
                let [x, y, z] = r.position;
                Mob::new(self.provisional_id(), kind, Vec3::new(x, y, z), r.yaw)
            }
        };
        // NaturalSpawner.spawnCategoryForPosition passes each member the group
        // data the previous one returned, starting from null; finalization
        // reads what a listener leaves.
        let mut group = if r.group_index == 0 {
            None
        } else {
            self.group.borrow().clone()
        };
        let (outcome, difficulty) = self
            .game
            .finalize_spawn_event(&mut mob, r.reason, None, &mut group);
        match outcome {
            Finalized::Cancelled => return None,
            Finalized::Skipped => {}
            Finalized::Done => {
                let mut level = PassLevel::new(self);
                let mut cx = horizon_client::mobs::finalize::Ctx {
                    level: &mut level,
                    random,
                    difficulty,
                    created: Vec::new(),
                    jockey_rider: None,
                };
                group =
                    horizon_client::mobs::finalize::finalize(&mut cx, &mut mob, r.reason, group);
                for m in cx.created {
                    let bounds = m.bounds();
                    self.pending.borrow_mut().push(bounds);
                    self.pending_ids
                        .borrow_mut()
                        .push((m.kind.id.clone(), bounds));
                    self.spawned.borrow_mut().push(m);
                }
            }
        }
        *self.group.borrow_mut() = group;
        let bounds = mob.bounds();
        let vanilla = spawn_selection::max_cluster_size(r.species);
        let cluster_size = self
            .game
            .spawn_cluster_size(&mut mob, r.reason, None, vanilla);
        // `TropicalFish.isSchool`: finalizeSpawn clears it for a loner, which
        // ends the pack (`isMaxGroupSizeReached`).
        let school = !mob.extra.lone;
        pending.push(mob);
        Some(Spawned {
            bounds,
            school,
            cluster_size,
        })
    }
}

impl<'g, 'x, 'a> Level<'g, &'x Game<'a>> {
    /// The handle of this pass's level, which the spawn checks are told.
    fn level_ref(&self) -> mod_api::LevelRef {
        self.game
            .level_ref(self.game.lend_epoch(), self.game.dim.key())
    }
}

/// A spawning pass's [`finalize::FinalizeLevel`]: the game's mobs and
/// conditions read-only, what finalizeSpawn makes (jockeys, mounts) recorded
/// for [`Game::add_spawned`], as the pass holds the game immutably.
pub(super) struct PassLevel<'a, 'g, 'h> {
    l: &'a GameLevel<'g, 'h>,
}
impl<'a, 'g, 'h> PassLevel<'a, 'g, 'h> {
    pub(super) fn new(l: &'a GameLevel<'g, 'h>) -> Self {
        Self { l }
    }
}
impl horizon_client::mobs::finalize::FinalizeLevel for PassLevel<'_, '_, '_> {
    fn mob_maps(&self) -> &horizon_client::neoforge_mob_maps::NeoForgeMobMaps {
        self.l.game.mob_maps()
    }
    fn spawn_event(
        &mut self,
        mob: &mut horizon_client::mobs::Mob,
        reason: horizon_client::mobs::spawn_rules::Reason,
    ) -> horizon_client::mobs::finalize::SpawnEvent {
        self.l.game.finalize_spawn_event_result(mob, reason)
    }
    fn biome(&self, pos: [i32; 3]) -> String {
        // A spawn site without its chunk (a loaded marker mob) is neutral.
        super::finalize_spawn::biome_or_plains(
            self.l.biome(pos[0], pos[1], pos[2]).map(|b| b.name.clone()),
        )
    }
    fn biome_tag(&self, tag: &str, pos: [i32; 3]) -> bool {
        let Some(b) = self.l.biome(pos[0], pos[1], pos[2]) else {
            return false;
        };
        // The world's tags with its packs' over the game's own, as
        // `FinalizeGame` reads them; the resource table is the fall-back.
        self.l
            .host
            .registries
            .biome_has(tag, &b.name)
            .unwrap_or_else(|| self.l.game.res.mob_data().biome_has(tag, &b.name))
    }
    fn structures_with_piece_at(&self, pos: [i32; 3]) -> Vec<String> {
        self.l.game.structures_at(pos)
    }
    fn moon_phase(&self, _: [i32; 3]) -> usize {
        self.l.game.finalize_moon_phase()
    }
    fn spawning_monsters(&self) -> bool {
        self.l.game.spawning_monsters()
    }
    fn no_collision(&self, bounds: Aabb) -> bool {
        // The same answer the pass's `GameLevel` gives: block collisions with
        // the shulkers in the level and the pass's own adds.
        let mut scene = SceneCollisions {
            world: &self.l.game.world,
            binding: self.l.w.collision,
            subject: None,
        };
        no_collision_empty(&mut scene, bounds) && !self.l.has_shulker_collision(bounds)
    }
    fn free_chicken(&self, bounds: Aabb) -> Option<u32> {
        self.l.game.finalize_free_chicken(bounds)
    }
    fn ride_chicken(&mut self, chicken: u32, rider: u32) {
        self.l.rides.borrow_mut().push((chicken, rider));
    }
    fn game_time(&self) -> i64 {
        self.l.game.finalize_game_time()
    }
    fn halloween(&self) -> bool {
        self.l.game.finalize_halloween()
    }
    fn create(&mut self, kind: &str, _: horizon_client::mobs::spawn_rules::Reason) -> Option<Mob> {
        let t = self.l.game.res.mob_types().get(kind)?.clone();
        if self.l.game.ui.difficulty == 0 && !t.allowed_in_peaceful() {
            return None;
        }
        Some(Mob::new(
            self.l.provisional_id(),
            t,
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        ))
    }
    fn spawn_data(&self) -> horizon_client::mobs::finalize::SpawnData<'_> {
        self.l.game.finalize_spawn_data()
    }
}
impl<H: LevelHost> SpawnLevel for Level<'_, H> {
    fn placement_check(&self, entity: &str, reason: Reason, at: [i32; 3], vanilla: bool) -> bool {
        H::placement_check(self, entity, reason, at, vanilla)
    }
    fn allowed_in_peaceful(&self, entity: &str, s: Species) -> bool {
        self.host.allowed_in_peaceful(entity, s)
    }
    fn within_world_border(&self, x: i32, z: i32) -> bool {
        self.host
            .border
            .is_within_bounds(f64::from(x), f64::from(z), 0.0)
    }
    fn state(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        match self.chunk_at(x >> 4, z >> 4) {
            Some(chunk) => chunk.block(x & 15, y, z & 15),
            None => self.w.world.air,
        }
    }
    fn facts(&self) -> &BlockFacts {
        self.w.facts
    }
    fn mob_data(&self) -> &MobData {
        self.w.data
    }
    fn block_tag(&self, tag: &str, block: &str) -> bool {
        self.w.block_tag(tag, block)
    }
    // Level.getBiome: the zoomed biome.
    fn biome_tag(&self, tag: &str, x: i32, y: i32, z: i32) -> bool {
        let Some(biome) = self.zoomed_biome(x, y, z) else {
            return false;
        };
        self.w
            .data
            .biome_tags
            .get(tag.trim_start_matches('#'))
            .is_some_and(|members| members.contains(&biome.name))
    }
    fn sky_light(&self, x: i32, y: i32, z: i32) -> i32 {
        if !self.w.dimension_type.height.has_skylight {
            return 0;
        }
        let light = match self.chunk_at(x >> 4, z >> 4) {
            Some(chunk) => chunk.light(x & 15, y, z & 15),
            None => 0xF0,
        };
        i32::from(light >> 4)
    }
    fn block_light(&self, x: i32, y: i32, z: i32) -> i32 {
        let light = match self.chunk_at(x >> 4, z >> 4) {
            Some(chunk) => chunk.light(x & 15, y, z & 15),
            None => 0xF0,
        };
        i32::from(light & 15)
    }
    fn sky_darken(&self) -> i32 {
        SpawnLevel::sky_darken(&self.w)
    }
    fn thundering(&self) -> bool {
        self.w.thundering
    }
    fn sea_level(&self) -> i32 {
        self.w.sea_level()
    }
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        let bottom = self.w.world.layout().min_y();
        self.chunk_at(x >> 4, z >> 4).map_or(bottom, |chunk| {
            chunk.world_surface(x, z, |v| self.w.facts.is_air(BlockStateId(v)))
        })
    }
    fn peaceful(&self) -> bool {
        self.w.peaceful()
    }
    fn dimension_type(&self) -> &DimensionFacts {
        self.w.dimension_type
    }
    fn surface_slime_chance(&self, x: i32, y: i32, z: i32) -> f32 {
        self.w.surface_slime_chance(x, y, z)
    }
    fn world_seed(&self) -> i64 {
        self.w.world_seed
    }
    /// `getNearestPlayer(x, y, z, distance, true)`, over every player.
    fn player_near(&self, x: f64, y: f64, z: f64, distance: f64) -> bool {
        self.players.iter().any(|p| {
            p.alive && !p.creative && !p.spectator && p.distance_sqr(x, y, z) < distance * distance
        })
    }
}
impl<H: LevelHost> NaturalLevel for Level<'_, H> {
    fn spawn_hooks(&self) -> bool {
        self.game.spawn_hooks()
    }
    fn position_check(
        &self,
        entity: &str,
        reason: Reason,
        at: [f64; 3],
        pending: spawn_selection::Pending,
    ) -> SpawnCheck {
        H::position_check(self, entity, reason, at, pending)
    }
    fn position_refused(&self) {
        if let Some(refused) = self.checked.take() {
            self.provisional.set(refused.provisional);
        }
    }
    fn potential_spawns(&self, category: Category, pos: [i32; 3], entries: &mut Vec<SpawnEntry>) {
        self.game.potential_spawns(category, pos, entries);
    }
    // `Level.getMinY` and `getMaxY`: the level's own range (0..255 in vanilla's
    // Nether and End), not the widened column its chunks hold.
    fn min_y(&self) -> i32 {
        self.w.world.shape.min_y
    }
    fn max_y(&self) -> i32 {
        self.w.world.shape.max_y() - 1
    }
    fn ambient_light(&self) -> f32 {
        self.w.dimension_type.ambient_light
    }
    fn has_ceiling(&self) -> bool {
        self.w.world.shape.has_ceiling
    }
    fn mob_type(&self, entity: &str) -> Option<(Species, f32, f32, Category)> {
        self.host.spawn_mob_types.get(entity).copied()
    }
    // The `natural_mob_spawns` attribute reads the zoomed biome
    // (fullResolutionBiomes), the spawn probability the noise cell.
    fn biome_spawns(&self, x: i32, y: i32, z: i32) -> Option<&BiomeSpawns> {
        self.zoomed_biome(x, y, z).map(|b| &b.spawns)
    }
    fn spawn_cost(&self, entity: &str, x: i32, y: i32, z: i32) -> Option<SpawnCost> {
        if !self.costed.contains(&entity) {
            return None;
        }
        self.zoomed_biome(x, y, z)?.spawn_costs.get(entity).copied()
    }
    fn creature_probability(&self, x: i32, y: i32, z: i32) -> f32 {
        self.biome(x, y, z).map_or(0.1, |b| b.creature_probability)
    }
    fn chunk_has_structures(&self, x: i32, z: i32) -> bool {
        self.chunk_at(x >> 4, z >> 4)
            .is_some_and(|chunk| !chunk.structure_refs.is_empty())
    }
    fn structures_at(
        &self,
        x: i32,
        y: i32,
        z: i32,
        wanted: &dyn Fn(&str) -> bool,
    ) -> Vec<StructureAt> {
        let Some(chunk) = self.chunk_at(x >> 4, z >> 4) else {
            return Vec::new();
        };
        if chunk.structure_refs.is_empty() {
            return Vec::new();
        }
        let Some(locator) = self.host.locator.as_ref() else {
            return Vec::new();
        };
        let starts = |sx, sz| Some(locator.starts_at(sx, sz));
        reaching(
            chunk,
            [x, y, z],
            self.w.world.chunks.alias(),
            wanted,
            &starts,
        )
        .unwrap_or_default()
        .into_iter()
        .map(|reach| StructureAt {
            id: reach.name,
            in_piece: reach.in_piece,
            in_bounds: reach.in_box,
        })
        .collect()
    }
    fn structure_spawns(&self) -> &StructureSpawns {
        self.host.structure_spawns
    }
    fn loader_distance_sqr(&self, pos: Vec3) -> Option<f64> {
        self.w.loader_spawn_distance_sqr(pos)
    }
    fn nearest_player_positions(&self) -> &[[f64; 3]] {
        &self.nearest
    }
    fn player_positions_near(&self, x: f64, z: f64, extent: f64, out: &mut Vec<[f64; 3]>) {
        if self.nearest.len() <= PLAYERS_SCANNED {
            out.extend_from_slice(&self.nearest);
            return;
        }
        let squares = self.shared_squares.unwrap_or_else(|| {
            self.player_squares
                .get_or_init(|| PlayerSquares::new(&self.nearest))
        });
        squares.near(x, z, extent, out);
    }
    fn respawn(&self) -> Option<[i32; 3]> {
        self.host.respawn
    }
    /// `ServerLevel.canSpawnEntitiesInChunk`: the whole chunk is inside the border.
    fn can_spawn_in_chunk(&self, cx: i32, cz: i32) -> bool {
        self.chunk_at(cx, cz).is_some()
            && self.within_world_border(cx << 4, cz << 4)
            && self.within_world_border((cx << 4).wrapping_add(15), (cz << 4).wrapping_add(15))
    }
    fn no_collision(&self, bounds: Aabb) -> bool {
        let mut scene = SceneCollisions {
            world: self.w.world,
            binding: self.w.collision,
            subject: None,
        };
        // getEntityCollisions(null, box): living shulkers are solid.
        no_collision_empty(&mut scene, bounds) && !self.has_shulker_collision(bounds)
    }
    fn unobstructed(&self, bounds: Aabb) -> bool {
        let player = self
            .players
            .iter()
            .any(|p| p.alive && !p.spectator && p.bounds.intersects(bounds));
        !player
            && !self.pending.borrow().iter().any(|b| b.intersects(bounds))
            && !self.any_mob_near(bounds, |(_, b, alive, _)| alive && b.intersects(bounds))
    }
    fn spawn_mobs(&self) -> bool {
        self.host.spawn_mobs
    }
    /// WORLD_SURFACE (every spawn attempt's) is the chunk's kept heightmap.
    /// The others are scanned down the column: sections of air alone are
    /// skipped (air counts for no heightmap). An unloaded column reads as air.
    fn heightmap(&self, kind: Heightmap, x: i32, z: i32) -> i32 {
        let world = self.w.world;
        // A heightmap reads at least the level's minimum Y (an empty column of a level
        // narrower than its chunks' column would read the column's bottom).
        let min_y = world.shape.min_y;
        if kind == Heightmap::WorldSurface {
            return self.world_surface(x, z).max(min_y);
        }
        self.chunk_at(x >> 4, z >> 4)
            .and_then(|chunk| {
                chunk.highest(world.air.0, |y| {
                    spawn_selection::heightmap_blocks(self, kind, x, y, z)
                })
            })
            .map_or(min_y, |y| (y + 1).max(min_y))
    }
    fn pathfindable_land(&self, x: i32, y: i32, z: i32) -> bool {
        self.w
            .data
            .pathfindable(self.state(x, y, z), data::PathComputationType::Land)
    }
}
impl horizon_client::mobs::spawner::SpawnerLevel for GameLevel<'_, '_> {
    /// `Level.hasNearbyAlivePlayer`, over every player.
    fn alive_player_near(&self, x: f64, y: f64, z: f64, range: f64) -> bool {
        self.players.iter().any(|p| p.alive_near(x, y, z, range))
    }
    fn spawner_active(&self, near: bool) -> bool {
        self.spawner_active.unwrap_or(near)
    }
    fn spawner_blocks_work(&self) -> bool {
        self.game
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPAWNER_BLOCKS_WORK)
    }
    fn entity_exists(&self, id: &str) -> bool {
        self.game.res.mob_types().contains_key(id) || self.game.exported_entity_type_exists(id)
    }
    fn entity_dimensions(&self, id: &str) -> Option<[f32; 2]> {
        self.game.registered_entity_dimensions(id)
    }
    fn no_spawner_collision(&self, bounds: Aabb) -> bool {
        // AbstractBoat.canBeCollidedWith(null), including an earlier
        // attempt this tick that has not joined the boat list yet.
        self.no_collision(bounds)
            && !self
                .game
                .boats
                .iter()
                .any(|b| b.bounds().intersects(bounds))
            && !self
                .pending_ids
                .borrow()
                .iter()
                .any(|(id, b)| b.intersects(bounds) && super::boats::any_boat_wood(id).is_some())
    }
    /// `EntityTypeTest.forExactClass` over the level and the tick's pending additions.
    fn count_entities(&self, id: &str, bounds: Aabb) -> usize {
        let present = if self.host.mob_types.contains_key(id) {
            self.mobs_near(bounds)
                .filter(|&(i, b, ..)| self.game.mobs[i].kind.id == id && b.intersects(bounds))
                .count()
        } else {
            self.game.spawner_non_mobs(id, bounds)
        };
        // One SpawnData for the whole batch: all pending non-mob
        // roots are the same type, even for classes shared by several ids.
        let pending = self
            .pending_ids
            .borrow()
            .iter()
            .filter(|(k, b)| k == id && b.intersects(bounds))
            .count();
        present + pending
    }
}

impl Game<'_> {
    /// `EntityTypeTest.forExactClass` counts intersections, not centres.
    /// Woods share one class for ordinary boats and another for chest boats.
    /// The two kinds of bamboo raft each have their own class.
    fn spawner_non_mobs(&self, id: &str, bounds: Aabb) -> usize {
        use super::entity::{Entity as _, entity_lists_of, for_each_entity};

        if let Some((wood, chest)) = super::boats::any_boat_wood(id) {
            return self
                .boats
                .iter()
                .filter(|boat| {
                    boat.chest == chest
                        && (boat.wood.as_ref() == "bamboo") == (wood == "bamboo")
                        && boat.bounds().intersects(bounds)
                })
                .count();
        }
        let mut lists = entity_lists_of!(self);
        lists.mobs = &[];
        lists.boats = &[];
        let mut count = 0;
        for_each_entity!(lists, entity => {
            if !entity.is_removed() && entity.bounds().intersects(bounds) && entity.native_type() == id {
                count += 1;
            }
        });
        // The dragon, hanging entities and other separately stored families.
        // level_entity omits the dragon's parts, whose type is the parent's.
        let dimensions = self.registered_entity_dimensions(id);
        let separate = self
            .entity_ids_off_walk()
            .filter_map(|key| self.level_entity(key as i32))
            .filter(|&target| self.target_type(target) == id)
            .filter_map(|target| {
                self.selector_target_bounds(target).or_else(|| {
                    let [x, y, z] = self.target_position(target)?;
                    let [w, h] = dimensions?;
                    Some(spawn_selection::spawn_box(x, y, z, w, h))
                })
            })
            .filter(|b| b.intersects(bounds))
            .count();
        count + separate
    }
}
/// Every entity type with a spawn cost in some biome, each once.
fn spawn_cost_types(biomes: &horizon_client::biome::Biomes) -> Vec<&str> {
    let mut types: Vec<&str> = Vec::new();
    for t in biomes.list.iter().flat_map(|b| b.spawn_costs.keys()) {
        if !types.contains(&t.as_str()) {
            types.push(t);
        }
    }
    types
}
impl<'a> Game<'a> {
    /// The natural spawning policy of the level `dimension`: `server.toml`'s
    /// `[entities.spawn_limits]` (vanilla when unset) until a mod sets one.
    pub(super) fn spawn_policy(&self, dimension: mod_api::DimensionKey) -> SpawnPolicy {
        self.spawn_policies
            .get(&dimension)
            .copied()
            .unwrap_or_else(SpawnPolicy::server_default)
    }
    /// What a level reads of the game besides its world view.
    pub(super) fn spawn_host(&self) -> SpawnHost<'_> {
        let data = self.finalize_spawn_data();
        SpawnHost {
            biome_zoom: self.streaming.biome_zoom,
            overworld_clock: self.named_clock_time("minecraft:overworld"),
            border: self.border.geometry(),
            mob_types: self.res.mob_types(),
            spawn_mob_types: self.res.spawn_mob_types(),
            structure_spawns: &self.structure_spawns,
            locator: self.end.locator(),
            // The world spawn point lives in the overworld.
            respawn: (self.dim == Dim::Overworld)
                .then_some(self.level.spawn)
                .flatten()
                .map(|s| {
                    [
                        s[0].floor() as i32,
                        s[1].floor() as i32,
                        s[2].floor() as i32,
                    ]
                }),
            spawn_mobs: self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS),
            spawning_monsters: self.spawning_monsters(),
            registries: data.registries,
            enchantments: data.enchantments,
            items: data.items,
            camel_husk_size: data.camel_husk_size,
        }
    }
    pub(super) fn natural_level(&self) -> GameLevel<'_, 'a> {
        // The players are listed when the level first reads them: a trial spawner builds this level
        // every tick and reads them only to spawn, and a list of thousands of players per spawner per tick
        // was most of the block entities' tick. The level holds the game immutably, so they are the same
        // whenever they are listed.
        let players: LazyList<'_, LevelPlayer> =
            std::cell::LazyCell::new(Box::new(move || self.level_players()));
        let nearest: LazyList<'_, [f64; 3]> = std::cell::LazyCell::new(Box::new(move || {
            // Natural spawning's exclusion radius follows its anchors. The general
            // player list above is also used by trial spawners and stays real-only.
            self.level_players_iter()
                .chain(self.fake_level_players(|p| p.natural_spawning))
                .filter(|p| !p.spectator)
                .map(|p| [p.position.x, p.position.y, p.position.z])
                .collect()
        }));
        GameLevel {
            game: self,
            host: self.spawn_host(),
            shared_boxes: None,
            shared_squares: None,
            shared_chickens: None,
            w: self.mob_world_base(&[]),
            players,
            nearest,
            player_squares: Default::default(),
            pending: Default::default(),
            pending_ids: Default::default(),
            spawned: Default::default(),
            rides: Default::default(),
            provisional: Default::default(),
            boxes: Default::default(),
            box_queries: Default::default(),
            last_chunk: Default::default(),
            last_zoom: Default::default(),
            group: Default::default(),
            costed: spawn_cost_types(world_biomes!(self)),
            spawner: None,
            spawner_active: None,
            checked: Default::default(),
        }
    }
    /// Gives a spawn pass's provisional mobs (the `u32::MAX - n` ids
    /// [`GameLevel`] hands out) their real ids in order, rewrites the mount
    /// and rider links that reference them, and seats chicken jockeys on the
    /// chickens already in the level. The old→new map comes back for the
    /// pass's events.
    pub(super) fn resolve_spawn_ids(
        &mut self,
        mut groups: [&mut [Mob]; 2],
        rides: &[(u32, u32)],
    ) -> HashMap<u32, u32> {
        let mut links: HashMap<u32, u32> = HashMap::new();
        for group in groups.iter_mut() {
            for mob in group.iter_mut() {
                self.next_entity += 1;
                links.insert(mob.id, self.next_entity);
                mob.id = self.next_entity;
            }
        }
        for group in groups.iter_mut() {
            for mob in group.iter_mut() {
                if let Some(m) = mob.extra.mount.as_mut()
                    && let Some(&id) = links.get(m)
                {
                    *m = id;
                }
                if let Some(m) = mob.extra.rider.as_mut()
                    && let Some(&id) = links.get(m)
                {
                    *m = id;
                }
            }
        }
        for (chicken, rider) in rides {
            let rider = links.get(rider).copied().unwrap_or(*rider);
            if let Some(c) = self.mobs.iter_mut().find(|m| m.id == *chicken) {
                c.extra.jockey = true;
                c.extra.rider = Some(rider);
            }
        }
        links
    }
    /// Adds the mobs a spawn pass created: ids and the links that need them
    /// (finalizeSpawn's mounts ride by id, and its chickens carry their
    /// zombie). Every mob arrives with a provisional id; real ones are
    /// assigned in spawn order and the links rewritten.
    pub(super) fn add_spawned(
        &mut self,
        pending: Vec<Mob>,
        created: Vec<Mob>,
        rides: Vec<(u32, u32)>,
        persistent: bool,
    ) {
        let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
        let mut pending = pending;
        let mut created = created;
        for m in pending.iter_mut() {
            m.persistent = persistent;
        }
        self.resolve_spawn_ids([&mut pending, &mut created], &rides);
        for mob in pending {
            self.mobs.push(mob);
            self.native_mobs_joined(self.mobs.len() - 1, true);
        }
        for mob in created {
            self.mobs.push(mob);
            self.native_mobs_joined(self.mobs.len() - 1, true);
        }
    }
    /// Players participating in level simulation, including ordinary spectators.
    /// View-only staff still appear in the plugin roster (`level_player_uuids`).
    pub(super) fn level_players(&self) -> Vec<LevelPlayer> {
        self.level_players_iter().collect()
    }
    /// `level_players` one at a time, without collecting them.
    pub(super) fn level_players_iter(&self) -> impl Iterator<Item = LevelPlayer> + '_ {
        self.local_level_player()
            .into_iter()
            .chain(self.level_guests().map(LevelPlayer::guest))
    }
    /// A mod opts a bot into each simulation query independently. Ordinary
    /// player lists, mob AI and network queries never see these extra positions.
    pub(super) fn fake_level_players(
        &self,
        include: fn(mod_api::FakePlayerPresence) -> bool,
    ) -> impl Iterator<Item = LevelPlayer> + '_ {
        self.lan
            .iter()
            .flat_map(|h| h.present_fakes_in(&h.hub.config.dimension))
            .filter(move |p| self.lan_acting != Some(p.conn) && include(p.presence))
            .map(|p| p.player)
    }
    fn local_level_player(&self) -> Option<LevelPlayer> {
        if self.current_staff_vanished() {
            return None;
        }
        self.player_view().map(|p| LevelPlayer {
            uuid: horizon_client::lan::playerdata::ints_uuid(p.uuid),
            position: p.position,
            bounds: p.bounds,
            alive: p.alive,
            creative: p.creative,
            spectator: p.spectator,
        })
    }
    /// The UUIDs of the players in level `dimension`, for a query that only
    /// names them, including view-only staff. A parked level has only its guests.
    pub(super) fn level_player_uuids<'s>(
        &'s self,
        dimension: &'s str,
    ) -> impl Iterator<Item = u128> + 's {
        let local = (dimension == self.dim.id() && self.player.is_some() && !self.lan_acting_fake)
            .then(|| horizon_client::lan::playerdata::ints_uuid(self.acting_uuid()));
        local
            .into_iter()
            .chain(self.guests_placed_in(dimension).map(|g| g.uuid))
    }
    /// The guests in the level in place, past the acting one: `player_view`
    /// already reads that guest's live body, and its record lags behind it.
    fn level_guests(&self) -> impl Iterator<Item = &horizon_client::lan::guest::Guest> + '_ {
        self.lan
            .iter()
            .flat_map(|h| self.guests_placed_in(&h.hub.config.dimension))
            .filter(|g| !self.staff_vanished(g.uuid))
    }
    /// The guests placed in level `dimension`, past the acting one.
    fn guests_placed_in<'s>(
        &'s self,
        dimension: &'s str,
    ) -> impl Iterator<Item = &'s horizon_client::lan::guest::Guest> + 's {
        self.lan.iter().flat_map(move |h| {
            h.hub
                .guests
                .iter()
                .filter(move |g| g.placed_in(dimension) && self.lan_acting != Some(g.conn))
        })
    }
    /// `Level.hasNearbyAlivePlayer` before a level is built for the spawn
    /// code: what a spawner asks first, every tick.
    pub(super) fn alive_player_near(&self, x: f64, y: f64, z: f64, range: f64) -> bool {
        if self
            .local_level_player()
            .is_some_and(|p| p.alive_near(x, y, z, range))
        {
            return true;
        }
        // `level_guests`, with the distance asked first: every spawner asks every tick, and
        // nearly every guest is too far, which needs no level name compared.
        self.lan.as_ref().is_some_and(|h| {
            h.hub.guests.iter().any(|g| {
                let [px, py, pz] = g.position;
                (range < 0.0
                    || (px - x).powi(2) + (py - y).powi(2) + (pz - z).powi(2) < range * range)
                    && !g.dead
                    && !g.spectator()
                    && g.placed_in(&h.hub.config.dimension)
                    && self.lan_acting != Some(g.conn)
                    && !self.staff_vanished(g.uuid)
            })
        }) || self
            .fake_level_players(|p| p.spawners)
            .any(|p| p.alive_near(x, y, z, range))
    }
    /// The players that anchor spawning, including bots opted in by a mod.
    /// Spectators follow `spectatorsGenerateChunks` (`ChunkMap.skipPlayer`).
    pub(super) fn spawning_players(&self) -> Vec<LevelPlayer> {
        let mut players = self.level_players();
        // Remove fake identities before adding the opted-in ones in this level.
        if let Some(h) = self.lan.as_ref() {
            let fake: Vec<u128> = h
                .hub
                .guests
                .iter()
                .filter(|g| g.is_fake())
                .map(|g| g.uuid)
                .collect();
            skip_fakes(&mut players, &fake);
        }
        // A bot on a resident region's ground is counted by that region alone.
        players.extend(
            self.fake_level_players(|p| p.natural_spawning)
                .filter(|p| !self.chunk_owned_elsewhere(SpawnScratch::chunk(p))),
        );
        skip_spectators(
            &mut players,
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::SPECTATORS_GENERATE_CHUNKS),
        );
        players
    }
    /// `ChunkMap.collectSpawningChunks`: the natural spawn chunk counter's
    /// chunks (`getSpawnCandidateChunks`) that are ticking and within 128
    /// blocks of a non-spectator, or held by a mod ticket that forces natural
    /// spawning (NeoForge's `shouldForceNaturalSpawning`). Also returns how
    /// many chunks the counter holds (`getNaturalSpawnChunkCount`).
    pub(super) fn spawning_chunks(
        &self,
        players: &[LevelPlayer],
        scratch: &mut SpawnScratch,
    ) -> i32 {
        let tickets = self.streaming.mod_tickets();
        let levels = self.tickets.levels();
        scratch.collect(
            players,
            |chunk| {
                if self.is_dedicated_server() {
                    tickets.forces_ordinary_spawning(chunk)
                } else {
                    tickets.forces_natural_spawning(chunk)
                }
            },
            |(cx, cz)| levels.loaded_ticking(cx, cz) && super::ticking_chunk(&self.world, cx, cz),
        )
    }
    /// The entities `NaturalSpawner.createState` looks at in the level in place: its mobs,
    /// then its general rows, each under its type's category. A general row is no `Mob`, so
    /// it is never persistent and adds to no player's local cap, as vanilla's own non-mob
    /// entities; a `Misc` one is skipped by the count itself.
    pub(super) fn natural_counted<'pass>(
        &'pass self,
        catalog: &'pass crate::game::general::GeneralTypeCatalog,
    ) -> Vec<Counted<'pass>> {
        let mobs = self.mobs.iter().map(|m| Counted {
            entity: &m.kind.id,
            category: Category::from_name(&m.kind.category),
            block: [
                m.position.x.floor() as i32,
                m.position.y.floor() as i32,
                m.position.z.floor() as i32,
            ],
            is_mob: true,
            persistent: m.persistent || horizon_client::mobs::ai::requires_custom_persistence(m),
        });
        let general = self.resident_entities.general.rows.iter().map(|row| {
            use mod_api::MobCategory as M;
            let category = match crate::game::general::mob_category(catalog.category(row.type_slot))
            {
                M::Monster => Category::Monster,
                M::Creature => Category::Creature,
                M::WaterCreature => Category::WaterCreature,
                _ => Category::Misc,
            };
            Counted {
                entity: catalog.key(row.type_slot),
                category,
                block: [
                    row.position.x.floor() as i32,
                    row.position.y.floor() as i32,
                    row.position.z.floor() as i32,
                ],
                is_mob: false,
                persistent: false,
            }
        });
        mobs.chain(general).collect()
    }
    /// Whether `createState` counts an entity in chunk (`cx`, `cz`): a resident one. Vanilla's
    /// view distance ends at 32, so past it a chunk also needs the `FULL` loading level the
    /// level's tickets give (they stop at 32 too): the farther chunks kept for Horizon's longer
    /// render distance would fill the caps with mobs vanilla has unloaded (#19955).
    fn spawn_counted_chunk(&self) -> impl Fn(i32, i32) -> bool + '_ {
        let extended = self.settings.render_distance > 32;
        move |cx, cz| {
            self.world.chunks.contains_key(&(cx, cz))
                && (!extended
                    || self.tickets.loading_level(cx, cz) <= horizon_client::ticket_levels::FULL)
        }
    }
    /// The per-category counts `NaturalSpawner.createState` records in
    /// `lastSpawnState`, without building `GameLevel`, `PotentialCalculator`,
    /// or `LocalMobCapCalculator`. Used when `spawn_mobs` is off and no spawn
    /// attempts will read the full `SpawnState`.
    fn natural_category_counts(&self) -> [i32; 8] {
        let mut counts = [0i32; 8];
        let counted_chunk = self.spawn_counted_chunk();
        for m in &self.mobs {
            if m.persistent || horizon_client::mobs::ai::requires_custom_persistence(m) {
                continue;
            }
            let category = Category::from_name(&m.kind.category);
            if category == Category::Misc {
                continue;
            }
            let cx = (m.position.x.floor() as i32) >> 4;
            let cz = (m.position.z.floor() as i32) >> 4;
            if counted_chunk(cx, cz) {
                counts[category as usize] += 1;
            }
        }
        let catalog = crate::game::general::general_type_catalog();
        for row in &self.resident_entities.general.rows {
            use mod_api::MobCategory as M;
            let category = match crate::game::general::mob_category(catalog.category(row.type_slot))
            {
                M::Monster => Category::Monster,
                M::Creature => Category::Creature,
                M::WaterCreature => Category::WaterCreature,
                _ => Category::Misc,
            };
            if category == Category::Misc {
                continue;
            }
            let cx = (row.position.x.floor() as i32) >> 4;
            let cz = (row.position.z.floor() as i32) >> 4;
            if counted_chunk(cx, cz) {
                counts[category as usize] += 1;
            }
        }
        counts
    }
    /// `NaturalSpawner.createState` for a pass over the level in place, under
    /// its spawn limits (`SpawnPolicy`).
    pub(super) fn natural_spawn_state(
        &self,
        level: &GameLevel<'_, '_>,
        spawnable: i32,
        players: Vec<SpawnPlayer>,
        buffers: SpawnBuffers,
        counted: &[Counted],
    ) -> SpawnState {
        let chunk = self.spawn_counted_chunk();
        SpawnState::new_in(level, spawnable, players, buffers, counted, chunk)
            .with_limits(self.spawn_policy(self.dim.key()).limits)
    }
    /// The categories a pass over the level in place tries: none with the
    /// `spawn_mobs` rule off, else `getFilteredSpawningCategories` with the
    /// `spawn_monsters` rule, each category only on the ticks its level's
    /// `SpawnTicks` names (creatures every 400 ticks by default), and the
    /// level's spawn flags (`SpawnPolicy`) taking away.
    pub(super) fn natural_categories(&self, state: &SpawnState) -> Vec<Category> {
        let rules = &self.ui.rules;
        if !rules.bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS) {
            return Vec::new();
        }
        let policy = self.spawn_policy(self.dim.key());
        let mut categories = state.policy_categories(
            policy.flags,
            rules.bool_at(horizon_client::gamerules::vanilla::SPAWN_MONSTERS),
            true,
        );
        categories.retain(|&c| self.world.game_time % i64::from(policy.ticks.of(c)) == 0);
        categories
    }
    /// The tick's spawning phases in `ServerLevel.tick`'s order: the raids
    /// tick first (`this.raids.tick`), then the chunk source's
    /// (`getChunkSource().tick`): natural spawning, then the custom spawners
    /// of `ServerChunkCache.tickChunks`. A wave that lands this tick therefore
    /// joins before that tick's spawns, with the lower entity ids. Nothing spawns once the
    /// entity ids are exhausted (`entity_ids_exhausted`).
    pub(super) fn tick_spawners(&mut self) {
        // The counter is left alone here: no entity spawns until the world reopens, so no later
        // pass reads it (`SpawnScratch::track`).
        if self.entity_ids_exhausted() {
            return;
        }
        let from = self.lan_synced_from();
        horizon_client::spans::time("spawn_raids", || self.tick_raids());
        horizon_client::spans::time("spawn_natural", || self.spawn_natural());
        // ServerChunkCache.tickChunks: the custom spawners tick only with spawn_mobs.
        if self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
        {
            horizon_client::spans::time("spawn_custom", || self.tick_custom_spawners());
        }
        self.lan_synced_since(from);
    }
    /// `ServerChunkCache.tickChunks`: the spawn state over the loaded mobs,
    /// the categories under their global caps (creatures every 400 ticks),
    /// then `tickSpawningChunk` in the shuffled spawning chunks of every
    /// player: inhabited time, then `spawnForChunk`.
    pub(super) fn spawn_natural(&mut self) {
        // `tickChunks` does nothing in a Debug world.
        if self.world_debug {
            return;
        }
        let mut laps = horizon_client::spans::laps();
        let players = self.spawning_players();
        let loaders = self.spawn_loader_monsters(&players);
        let mut scratch = std::mem::take(&mut self.spawn_scratch);
        if players.is_empty() {
            // The last player left: the counter drops the chunks it held for
            // them, as `ChunkMap.removePlayer` does.
            scratch.track(&players);
            self.spawn_scratch = scratch;
            return;
        }
        let spawnable = self.spawning_chunks(&players, &mut scratch);
        laps.lap("sn_candidates");
        for &key in &scratch.candidates {
            *self.world.inhabited.entry(key).or_insert(0) += 1;
        }
        laps.lap("sn_inhabited");
        // Util.shuffle, every pass: it draws from the level's random even when no
        // category may spawn.
        shuffle_spawning_chunks(&mut scratch.candidates, &mut self.world.random);
        laps.lap("sn_shuffle");
        let thundering = self.thundering_now();
        // `ServerChunkCache.tickChunks` still collects/shuffles spawning
        // chunks, advances inhabited time, ticks thunder, and refreshes
        // `lastSpawnState` when `spawn_mobs` (`RULE_DOMOBSPAWNING`) is off,
        // but uses an empty category list. Refresh the lightweight category
        // counts for the debug overlay and region census, and skip building
        // `GameLevel`, `Counted`, `SpawnPlayer`, `LocalMobCapCalculator`,
        // `PotentialCalculator`, and spawn attempts.
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
        {
            let last_state = (spawnable, self.natural_category_counts());
            if thundering {
                let levels = self.tickets.levels();
                let chunks: Vec<(i32, i32)> = scratch
                    .candidates
                    .iter()
                    .copied()
                    .filter(|&(x, z)| levels.random_ticking(x, z))
                    .collect();
                self.thunder_pass(&chunks);
                laps.lap("sn_thunder");
            }
            self.spawn_counts.insert(self.dim, last_state);
            self.regions.last_caps = Some(last_state);
            self.spawn_scratch = scratch;
            return;
        }
        let mut random = std::mem::replace(
            &mut self.world.random,
            horizon_core::random::LevelRandom::for_level(LegacyRandom::new(0)),
        );
        let mut pending = Vec::new();
        let spawned_bolts_from = self.bolts.len();
        let mut cursor = 0usize;
        let mut rolled_current = false;
        let mut thunder_hit: Option<(i32, i32)> = None;
        let mut state: Option<SpawnState> = None;
        let mut categories = Vec::new();
        #[cfg(feature = "upstream-parallel-mobs")]
        let mut lanes: Option<usize> = None;
        #[cfg(feature = "upstream-parallel-mobs")]
        let mut parallel_pending_thunder = false;
        #[cfg(not(feature = "upstream-parallel-mobs"))]
        let lanes: Option<usize> = None;
        let mut last_state = (spawnable, [0i32; 8]);
        let (created, rides) = loop {
            let (created, rides) = {
                let level = self.natural_level();
                let state = match state.as_mut() {
                    Some(s) => s,
                    None => {
                        laps.lap("sn_level");
                        let catalog = crate::game::general::general_type_catalog();
                        let mut counted = self.natural_counted(&catalog);
                        if !self.streaming.compact_forced.is_empty() {
                            counted.retain(|e| loaders.player_counted(e));
                        }
                        scratch.spawn_players.clear();
                        scratch
                            .spawn_players
                            .extend(players.iter().map(|p| SpawnPlayer {
                                position: [p.position.x, p.position.y, p.position.z],
                                spectator: p.spectator,
                            }));
                        let spawn_players = std::mem::take(&mut scratch.spawn_players);
                        laps.lap("sn_materialize");
                        let buffers = std::mem::take(&mut scratch.spawn_buffers);
                        let mut s = self.natural_spawn_state(
                            &level,
                            spawnable,
                            spawn_players,
                            buffers,
                            &counted,
                        );
                        laps.lap("sn_state");
                        last_state = s.counts();
                        // With regions the caps are the level's: this game's chunks and mobs, and the others' as the global
                        // tick last summed them (game/runtime/global_tick.rs).
                        if let Some((chunks, counts)) = self.level_wide_caps() {
                            s = s.with_others(chunks, counts);
                        }
                        categories = self.natural_categories(&s);
                        laps.lap("sn_categories");

                        spawn_selection::attempt_counters(false);
                        // The chunks' attempts in lanes, committed in the pass's order, where the parallel tick
                        // is on and nothing keeps the draws on this thread (`parallel::lanes_for`).
                        #[cfg(feature = "upstream-parallel-mobs")]
                        {
                            lanes = parallel::lanes_for(
                                scratch.candidates.len(),
                                !categories.is_empty(),
                            );
                            if lanes.is_some() && thundering {
                                parallel_pending_thunder = true;
                            }
                        }
                        state.insert(s)
                    }
                };
                #[cfg(feature = "upstream-parallel-mobs")]
                if let Some(lane_count) = lanes
                    && !parallel_pending_thunder
                {
                    let proposed = parallel::propose(
                        &level,
                        state,
                        &categories,
                        &scratch.candidates,
                        lane_count,
                    );
                    laps.lap("sn_propose");
                    parallel::commit(&level, state, proposed, &mut pending);
                }
                if lanes.is_none() {
                    let levels = thundering.then(|| self.tickets.levels());
                    // `ServerChunkCache.tickSpawningChunk`: for each shuffled chunk,
                    // roll thunder first (only random-ticking chunks), then run that
                    // chunk's spawn attempts, sharing the level's random stream. On a
                    // 1-in-100,000 thunder hit, exit the borrow of `Game` to execute
                    // the strike and resume at the same chunk's spawn attempts (#11375).
                    thunder_hit = advance_spawning_chunks(
                        &scratch.candidates,
                        &mut cursor,
                        &mut rolled_current,
                        &mut random,
                        |cx, cz| levels.as_ref().is_some_and(|l| l.random_ticking(cx, cz)),
                        |chunk, rng| {
                            if !categories.is_empty() && level.can_spawn_in_chunk(chunk.0, chunk.1)
                            {
                                let mut spawn =
                                    |l: &GameLevel, r: &SpawnRequest, rng: &mut LevelRandom| {
                                        let spawned = l.finalize_spawned(r, &mut pending, rng);
                                        if let Some(s) = &spawned {
                                            l.pending.borrow_mut().push(s.bounds);
                                        }
                                        spawned
                                    };
                                horizon_threads::work::set_chunk(chunk.0, chunk.1);
                                spawn_selection::spawn_for_chunk(
                                    &level,
                                    rng,
                                    state,
                                    &categories,
                                    chunk,
                                    &mut spawn,
                                    &mut |_| {},
                                );
                            }
                        },
                        |rest| {
                            if !categories.is_empty() {
                                prefetch_spawning_chunks(&level.w.world.chunks, rest);
                            }
                        },
                    );
                }
                let created = std::mem::take(&mut *level.spawned.borrow_mut());
                let rides = std::mem::take(&mut *level.rides.borrow_mut());
                (created, rides)
            };
            #[cfg(feature = "upstream-parallel-mobs")]
            if parallel_pending_thunder {
                parallel_pending_thunder = false;
                self.world.random = random;
                let levels = self.tickets.levels();
                let chunks: Vec<(i32, i32)> = scratch
                    .candidates
                    .iter()
                    .copied()
                    .filter(|&(x, z)| levels.random_ticking(x, z))
                    .collect();
                self.thunder_pass(&chunks);
                laps.lap("sn_thunder");
                random = std::mem::replace(
                    &mut self.world.random,
                    horizon_core::random::LevelRandom::for_level(LegacyRandom::new(0)),
                );
                continue;
            }
            if let Some((cx, cz)) = thunder_hit.take() {
                self.world.random = random;
                if !pending.is_empty() || !created.is_empty() || !rides.is_empty() {
                    self.add_spawned(std::mem::take(&mut pending), created, rides, false);
                }
                self.thunder_strike_chunk(cx, cz);
                random = std::mem::replace(
                    &mut self.world.random,
                    horizon_core::random::LevelRandom::for_level(LegacyRandom::new(0)),
                );
                rolled_current = true;
                continue;
            }
            break (created, rides);
        };
        if let Some(state) = state {
            (scratch.spawn_players, scratch.spawn_buffers) = state.into_parts();
        }
        horizon_threads::work::clear_work();
        spawn_selection::attempt_counters(true);
        laps.lap("sn_attempts");
        self.world.random = random;
        // ServerChunkCache.lastSpawnState, for the debug overlay.
        self.spawn_counts.insert(self.dim, last_state);
        self.regions.last_caps = Some(last_state);
        self.add_spawned(pending, created, rides, false);
        if lanes.is_none() {
            self.tick_fresh_bolts(spawned_bolts_from);
        }
        scratch.candidates.clear();
        self.spawn_scratch = scratch;
        laps.lap("sn_finalize");
    }
    /// `NoiseBasedChunkGenerator.spawnOriginalMobs`: creature packs for a
    /// freshly generated chunk, from the biome at its corner column's top,
    /// with the chunk's decoration-seeded random, finalized with the
    /// region's random as generation adds them. The settings' own
    /// `disable_mob_generation` skips the pass, which is how the End's preset
    /// keeps its chunks empty (the dimension is also checked, as before, so a
    /// preset that fails to load cannot start filling the End).
    pub(super) fn spawn_generation_creatures(&mut self, cx: i32, cz: i32) {
        if !self.world.chunks.contains_key(&(cx, cz)) || self.dim == Dim::End {
            return;
        }
        let Some(terrain) = self.end.locator() else {
            return;
        };
        // `FlatLevelSource.spawnOriginalMobs` is empty: a superflat world places no packs. A mod's
        // chunk generator has them only for the chunks that ask (`vanilla_mobs_at`) or it declines.
        if !terrain.spawns_original_mobs_at(ChunkPos::new(cx, cz)) {
            return;
        }
        // `NoiseGeneratorSettings.disableMobGeneration`: the shipped End preset
        // asks for no packs at generation, and so would any dimension using it.
        if terrain.disable_mob_generation() {
            return;
        }
        let mut region = terrain.region_random(cx, cz);
        let any = region.as_any();
        let added = if let Some(r) = any.downcast_mut::<LegacyRandom>() {
            self.generation_creatures(cx, cz, &terrain, r)
        } else if let Some(r) = any.downcast_mut::<XoroshiroRandom>() {
            self.generation_creatures(cx, cz, &terrain, r)
        } else {
            return;
        };
        for nbt in added {
            self.load_mob(Tag::Compound(nbt), None);
        }
    }
    fn generation_creatures<Q: RandomSource + 'static>(
        &self,
        cx: i32,
        cz: i32,
        terrain: &VanillaTerrain,
        region: &mut Q,
    ) -> Vec<Compound> {
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        random.set_decoration_seed(self.level.seed, cx * 16, cz * 16);
        let mut added = Vec::new();
        let mut group = None;
        let level = self.natural_level();
        let source = [cx * 16, level.max_y(), cz * 16];
        let mut spawn = |l: &GameLevel, r: &SpawnRequest, region: &mut Q| {
            // Each pack starts without group data.
            if r.group_index == 0 {
                group = None;
            }
            let [x, y, z] = r.position;
            let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
            let biome = l.zoomed_biome(bx, by, bz).map_or("", |b| b.name.as_str());
            let at = Vec3::new(x, y, z);
            match terrain.spawn_generated(r.entity, at, r.yaw, biome, region, &mut group) {
                Some(nbt) => {
                    added.push(nbt);
                    true
                }
                None => false,
            }
        };
        spawn_selection::spawn_mobs_for_chunk_generation(
            &level,
            source,
            (cx, cz),
            &mut random,
            region,
            &mut spawn,
            &mut |_| {},
        );
        added
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use horizon_client::motion::PlayerMotion;

    /// `Level.hasNearbyAlivePlayer` as spawners ask it, against the same
    /// test on every player's full record (`level_players`).
    #[test]
    #[ignore = "daily"]
    fn alive_player_near_tests_guests_where_they_stand() {
        use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
        use horizon_protocol::packets::configuration::ClientInformation;
        use std::sync::{atomic::AtomicI32, mpsc};
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "spawner-players-test".into(), 8)
        };
        game.lan_host(
            super::super::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            net,
            HubConfig {
                default_game_mode: 0,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: Dim::Overworld.id().into(),
                allow_flight: false,
                seed: 0,
                max_players: 8,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        // (x, dead, spectator): alive at 20, dead at 5, a spectator at 2.
        for (conn, (x, dead, spectator)) in
            [(20.5, false, false), (5.5, true, false), (2.5, false, true)]
                .into_iter()
                .enumerate()
        {
            let conn = conn as u32 + 2;
            let (tx, _rx) = mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn,
                    uuid: u128::from(conn),
                    name: format!("Near{conn}"),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                conn as i32,
                [x, 64.0, 0.5],
                1,
            );
            guest.placed = true;
            guest.loaded = true;
            guest.dead = dead;
            if spectator {
                guest.game_mode = 3;
            }
            game.lan.as_mut().unwrap().hub.guests.push(guest);
        }
        let full = |game: &Game, x: f64, range: f64| {
            game.level_players()
                .iter()
                .any(|p| p.alive_near(x, 64.0, 0.5, range))
        };
        for (x, range, near) in [
            (0.5, 16.0, false),   // only the dead and the spectator in range
            (5.5, 16.0, true),    // the live one 15 away
            (4.4, 16.0, false),   // 16.1 away
            (4.5, 16.0, false),   // 16 away: not below the range
            (-500.0, -1.0, true), // any distance
            (36.4, 16.0, true),
        ] {
            assert_eq!(
                game.alive_player_near(x, 64.0, 0.5, range),
                near,
                "{x} {range}"
            );
            assert_eq!(full(&game, x, range), near, "{x} {range}");
        }
        let node = mod_api::PermissionNode::new(
            "staff-tools.vanish.see",
            mod_api::PermissionValueType::Boolean,
        );
        assert!(game.spawning_players().iter().any(|p| p.uuid == 4));
        assert!(
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_node_hidden(4, Some(node.clone()))
        );
        assert!(!game.spawning_players().iter().any(|p| p.uuid == 4));
        assert!(game.spawning_players().iter().any(|p| p.uuid == 2));
        let trial_detects = |game: &Game| {
            use horizon_client::mobs::trial_spawner::TrialSpawnerLevel;
            TrialSpawnerLevel::players(&game.natural_level())
                .iter()
                .any(|p| horizon_client::lan::playerdata::ints_uuid(p.uuid) == 2)
        };
        assert!(trial_detects(&game));
        let hub = &mut game.lan.as_mut().unwrap().hub;
        assert!(hub.set_node_hidden(2, Some(node)));
        assert!(!trial_detects(&game));
        assert!(!game.spawning_players().iter().any(|p| p.uuid == 2));
        assert!(!game.alive_player_near(20.5, 64.0, 0.5, -1.0));
        assert!(!full(&game, 20.5, -1.0));
        assert!(game.level_player_uuids(game.dim.id()).any(|uuid| uuid == 2));
        let players = game.level_players();
        assert_eq!(
            NearestPlayers::new(&players)
                .nearest(20.5, 64.0, 0.5)
                .unwrap()
                .uuid,
            3
        );
        game.lan.as_mut().unwrap().hub.set_node_hidden(2, None);
        assert!(game.alive_player_near(20.5, 64.0, 0.5, 1.0));
    }

    /// An End chunk read back from a save holds the table's first biome (badlands) in the
    /// sections its widened column adds below Y 0 and above 255. Natural spawning reads the
    /// level's own range (`getMinY` 0, `getMaxY` 255) and biomes clamped to it
    /// (`getNoiseBiome`): next to a floor at Y 0 every monster list is the End's, and an
    /// empty column's surface is the floor (#15880).
    #[test]
    #[ignore = "daily"]
    fn end_spawning_reads_the_level_range_not_the_widened_column() {
        use horizon_client::chunk::LevelShape;
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.dim = Dim::End;
        game.world.shape = LevelShape::END;
        let end = world_biomes!(game).id("minecraft:the_end");
        // The column runs -64..320: quart rows 16..80 are the level's 0..256. The zoom
        // reaches into the neighbours.
        for (cx, cz) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            let mut chunk = Chunk::with_layout(cx, cz, LevelShape::END.column());
            for qy in 16..80 {
                for qz in 0..4 {
                    for qx in 0..4 {
                        chunk.set_biome_cell(qx, qy, qz, end);
                    }
                }
            }
            game.world.chunks.insert((cx, cz), Arc::new(chunk));
        }
        let level = game.natural_level();
        for x in 0..16 {
            for z in 0..16 {
                for y in [1, 2, 3, 254, 255] {
                    let list = spawn_selection::mobs_at(&level, Category::Monster, x, y, z);
                    let types: Vec<&str> = list.iter().map(|e| e.entity.as_str()).collect();
                    assert_eq!(types, ["minecraft:enderman"], "at {x} {y} {z}");
                }
            }
        }
        assert_eq!((level.min_y(), level.max_y()), (0, 255));
        assert_eq!(level.heightmap(Heightmap::WorldSurface, 3, 3), 0);
        assert_eq!(level.heightmap(Heightmap::MotionBlocking, 3, 3), 0);
    }

    /// A trial spawner builds its level every tick and reads the players only when it spawns, so
    /// the level lists them when first read, each list on its own, and lists what the game holds.
    #[test]
    #[ignore = "daily"]
    fn a_level_lists_its_players_when_it_first_reads_them() {
        use horizon_client::lan::playerdata::uuid_ints;
        use mod_api::{PermissionNode, PermissionValueType};
        use std::cell::LazyCell;

        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.level.player_uuid = Some(uuid_ints(1));
            let hub = &mut game.lan.as_mut().unwrap().hub;
            let node = PermissionNode::new("staff-tools.vanish.see", PermissionValueType::Boolean);
            hub.set_node_hidden(12, Some(node));
            let level = game.natural_level();
            assert!(LazyCell::get(&level.players).is_none());
            assert!(LazyCell::get(&level.nearest).is_none());
            assert_eq!(*level.nearest, [[0.5, 64.0, 0.5], [3.0, 64.0, 5.0]]);
            assert!(LazyCell::get(&level.players).is_none());
            let uuids: Vec<u128> = level.players.iter().map(|p| p.uuid).collect();
            assert_eq!(uuids, [1, 13]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn authoritative_world_border_gates_positions_and_whole_chunks() {
        use horizon_world::level::LevelAccess;
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.border.set_center([8.0, 8.0]);
            game.border.set_size(16.0);
            assert!(game.natural_level().can_spawn_in_chunk(0, 0));
            assert!(!game.natural_level().can_spawn_in_chunk(1, 0)); // unloaded
            game.border.set_size(15.5);
            assert!(!game.natural_level().can_spawn_in_chunk(0, 0)); // partial
            assert!(game.natural_level().within_world_border(1, 1));
            assert!(!game.natural_level().within_world_border(0, 0));
            game.with_level(|_, level, _| {
                assert!(level.within_world_border(BlockPos::new(1, 64, 1)));
                assert!(!level.within_world_border(BlockPos::new(0, 64, 0)));
            });
            game.border.set_size(16.5);
            assert!(game.natural_level().can_spawn_in_chunk(0, 0));
            assert!(game.mob_world_base(&[]).within_world_border(0, 0));
            assert!(!game.mob_world_base(&[]).within_world_border(17, 0));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn world_border_outer_chunk_gate_keeps_attempt_randomness() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            // Only the center chunk can tick: its eight neighbors are loaded,
            // but none of those has all its own neighbors. The center is partial.
            for x in -1..=1 {
                for z in -1..=1 {
                    let mut chunk = Chunk::empty(x, z);
                    chunk.lit = x == 0 && z == 0;
                    game.world.chunks.insert((x, z), Arc::new(chunk));
                }
            }
            game.tickets.update(None);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
            game.border.set_center([8.0, 8.0]);
            game.border.set_size(2.0);
            let mut scratch = SpawnScratch::default();
            game.spawning_chunks(&game.level_players(), &mut scratch);
            assert_eq!(scratch.candidates, vec![(0, 0)]);
            assert!(
                game.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
            );
            // A contained chunk must actually reach the spawning pass, so an
            // empty category list cannot satisfy the rejected-chunk assertion.
            game.border.set_size(64.0);
            game.world.random.set_seed(12345);
            game.spawn_natural();
            assert_ne!(
                game.world.random.next_long(),
                LegacyRandom::new(12345).next_long()
            );
            game.world.inhabited.clear();
            game.border.set_size(2.0);
            game.world.random.set_seed(12345);
            game.spawn_natural();
            // No shuffle draw for one candidate, and no attempt draws for a
            // rejected chunk. Inhabited time still advances before the gate.
            assert_eq!(game.world.inhabited.get(&(0, 0)), Some(&1));
            assert_eq!(
                game.world.random.next_long(),
                LegacyRandom::new(12345).next_long()
            );
        });
    }

    /// Past view distance 32 the monsters in chunks only the render distance keeps resident are
    /// not counted; those within 34 chunks (vanilla's `FULL` square at 32) still are.
    #[test]
    #[ignore = "daily"]
    fn far_monsters_past_vanillas_view_distance_leave_the_cap_open() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            for x in [0, 34, 35] {
                game.world
                    .chunks
                    .insert((x, 0), Arc::new(Chunk::empty(x, 0)));
            }
            game.settings.render_distance = 128;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
            game.update_chunk_tickets();
            let monsters = |game: &mut Game<'_>, chunk_x: i32| {
                game.mobs.clear();
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let at = Vec3::new(f64::from(chunk_x * 16) + 8.5, 64.0, 8.5);
                game.mobs
                    .extend((0..71).map(|id| Mob::new(id, kind.clone(), at, 0.0)));
                let level = game.natural_level();
                let catalog = crate::game::general::general_type_catalog();
                let counted = game.natural_counted(&catalog);
                let player = vec![SpawnPlayer {
                    position: [8.5, 64.0, 8.5],
                    spectator: false,
                }];
                let state =
                    game.natural_spawn_state(&level, 289, player, Default::default(), &counted);
                let can = state.can_spawn_global(Category::Monster);
                assert_eq!(state.counts().1, game.natural_category_counts());
                can
            };
            assert!(monsters(game, 35));
            assert!(!monsters(game, 34));
            game.settings.render_distance = 32;
            assert!(!monsters(game, 35));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn spawn_mobs_off_keeps_inhabited_shuffle_thunder_and_counts() {
        use horizon_client::gamerules::Value;
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            // Two ticking candidate chunks `(0, 0)` and `(1, 0)` surrounded by
            // their eight loaded neighbors so `ticking_chunk` accepts both and
            // `Util.shuffle` draws from the level random.
            for x in -1..=2 {
                for z in -1..=1 {
                    let mut chunk = Chunk::empty(x, z);
                    chunk.lit = (x == 0 || x == 1) && z == 0;
                    game.world.chunks.insert((x, z), Arc::new(chunk));
                }
            }
            game.tickets.update(None);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
            let mut scratch = SpawnScratch::default();
            let spawnable = game.spawning_chunks(&game.level_players(), &mut scratch);
            assert_eq!(scratch.candidates.len(), 2);
            assert!(scratch.candidates.contains(&(0, 0)));
            assert!(scratch.candidates.contains(&(1, 0)));

            assert!(game.ui.rules.set("spawn_mobs", Value::Bool(false)));
            game.world.inhabited.clear();
            game.spawn_counts.clear();
            game.regions.last_caps = None;
            game.world.random.set_seed(12345);
            let mut expected_rng =
                horizon_core::random::LevelRandom::for_level(LegacyRandom::new(12345));
            let mut expected_chunks = vec![(0, 0), (1, 0)];
            shuffle_spawning_chunks(&mut expected_chunks, &mut expected_rng);

            game.spawn_natural();

            // Inhabited time still increments, shuffle still draws once from
            // the level random, counts are refreshed, and no spawn attempts run.
            assert_eq!(game.world.inhabited.get(&(0, 0)), Some(&1));
            assert_eq!(game.world.inhabited.get(&(1, 0)), Some(&1));
            assert_eq!(game.world.random.next_long(), expected_rng.next_long());
            assert_eq!(game.spawn_counts.get(&game.dim), Some(&(spawnable, [0; 8])));
            assert_eq!(game.regions.last_caps, Some((spawnable, [0; 8])));
            assert!(game.mobs.is_empty());

            // With thunder active, `thunder_pass` also still rolls per chunk.
            game.world.weather = horizon_client::world::Weather {
                clear_time: 0,
                rain_time: 6000,
                thunder_time: 6000,
                raining: true,
                thundering: true,
                rain_level: (1.0, 1.0),
                thunder_level: (1.0, 1.0),
            };
            assert!(game.thundering_now());
            game.world.random.set_seed(12345);
            let mut expected_thunder_rng =
                horizon_core::random::LevelRandom::for_level(LegacyRandom::new(12345));
            let mut expected_thunder_chunks = vec![(0, 0), (1, 0)];
            shuffle_spawning_chunks(&mut expected_thunder_chunks, &mut expected_thunder_rng);
            for _ in 0..2 {
                assert_ne!(expected_thunder_rng.next_int_bound(100_000).unwrap(), 0);
            }
            game.spawn_natural();
            assert_eq!(game.world.inhabited.get(&(0, 0)), Some(&2));
            assert_eq!(game.world.inhabited.get(&(1, 0)), Some(&2));
            assert_eq!(
                game.world.random.next_long(),
                expected_thunder_rng.next_long()
            );
            assert!(game.mobs.is_empty());
        });
    }

    /// #11375: `ServerChunkCache.tickSpawningChunk` rolls thunder and runs
    /// spawn attempts per chunk on the same level random stream, rather than
    /// grouping every chunk's thunder roll ahead of all spawn attempts.
    #[test]
    #[ignore = "daily"]
    fn thunder_rolls_interleave_per_chunk_with_natural_spawns() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            for x in -1..=2 {
                for z in -1..=1 {
                    let mut chunk = Chunk::empty(x, z);
                    chunk.lit = (x == 0 || x == 1) && z == 0;
                    game.world.chunks.insert((x, z), Arc::new(chunk));
                }
            }
            for x in 0..32 {
                for z in 0..16 {
                    game.world.set(x, 63, z, stone).unwrap();
                }
            }
            game.install_live_features();
            let plains = u32::from(game.res.biomes().id("minecraft:plains"));
            for &(cx, cz) in &[(0, 0), (1, 0)] {
                let chunk = Arc::make_mut(game.world.chunks.get_mut(&(cx, cz)).unwrap());
                for section in &mut chunk.sections {
                    let section = Arc::make_mut(section);
                    for i in 0..64 {
                        section.biomes.set(i, plains);
                    }
                }
            }
            game.tickets.update(None);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
            game.world.weather = horizon_client::world::Weather {
                clear_time: 0,
                rain_time: 6000,
                thunder_time: 6000,
                raining: true,
                thundering: true,
                rain_level: (1.0, 1.0),
                thunder_level: (1.0, 1.0),
            };
            assert!(game.thundering_now());
            assert!(
                game.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS)
            );

            // Part 1: pick a seed whose post-shuffle draws are (miss, hit) if
            // the two chunks' thunder rolls ran back-to-back. Because chunk 0's
            // spawn attempts consume level random draws before chunk 1's thunder
            // roll, chunk 1 must not see that second draw as a hit.
            let mut grouped_hit_seed = 0i64;
            loop {
                let mut probe = horizon_core::random::LevelRandom::for_level(LegacyRandom::new(
                    grouped_hit_seed,
                ));
                let mut chunks = vec![(0, 0), (1, 0)];
                shuffle_spawning_chunks(&mut chunks, &mut probe);
                if probe.next_int_bound(100_000) != Ok(0) && probe.next_int_bound(100_000) == Ok(0)
                {
                    break;
                }
                grouped_hit_seed += 1;
            }
            game.world.random.set_seed(grouped_hit_seed);
            let lcg_before = game.block_ticks.random_tick_value;
            game.bolts.clear();
            game.spawn_natural();
            assert_eq!(
                game.block_ticks.random_tick_value, lcg_before,
                "chunk 0's spawn draws must advance the level stream before chunk 1's thunder roll"
            );
            assert!(game.bolts.is_empty());

            // Part 2: pick a seed whose first post-shuffle thunder roll hits,
            // verifying the pass exits the level borrow to strike chunk 0,
            // resumes spawning, and ticks the fresh weather bolt this tick.
            let mut first_hit_seed = 0i64;
            loop {
                let mut probe =
                    horizon_core::random::LevelRandom::for_level(LegacyRandom::new(first_hit_seed));
                let mut chunks = vec![(0, 0), (1, 0)];
                shuffle_spawning_chunks(&mut chunks, &mut probe);
                if probe.next_int_bound(100_000) == Ok(0) {
                    break;
                }
                first_hit_seed += 1;
            }
            game.world.random.set_seed(first_hit_seed);
            let lcg_before = game.block_ticks.random_tick_value;
            game.bolts.clear();
            game.spawn_natural();
            assert_eq!(
                game.block_ticks.random_tick_value,
                lcg_before.wrapping_mul(3).wrapping_add(1_013_904_223),
                "chunk 0's thunder hit draws one strike column from the randValue LCG"
            );
            assert_eq!(game.bolts.len(), 1, "chunk 0's hit spawns a weather bolt");
            assert_eq!(
                game.bolts[0].life(),
                1,
                "the weather bolt ticks in the same server tick it spawned"
            );
        });
    }

    /// A chunk made in place of a saved one that did not read gets no animals of its own: the
    /// saved ones are stored beside it, and a pack would join them on every visit.
    #[test]
    #[ignore = "daily"]
    fn a_stand_in_chunk_gets_no_generation_animals() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let root =
                std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
            let terrain = VanillaTerrain::new(
                horizon_client::vanillagen::TerrainResources {
                    dir: &root.join("worldgen"),
                    data: Some(&game.pack.data_changes),
                    registry: &game.pack.assets.registry,
                    biomes: &game.res.core.biomes,
                    item_data: &game.res.core.item_data,
                },
                42,
            )
            .unwrap();
            game.end.set_locator(Some(Arc::new(terrain)));
            let registry = &game.pack.assets.registry;
            let grass = registry.default_state("minecraft:grass_block").unwrap().0;
            let plains = u32::from(game.res.biomes().id("minecraft:plains"));
            game.install_live_features();
            let mut animals = |stand_in: bool| {
                for key in (0..64).map(|i| (i % 8, i / 8)) {
                    let mut chunk = Chunk::empty(key.0, key.1);
                    for (x, z) in (0..256).map(|i| (i % 16, i / 16)) {
                        chunk.set(x, 63, z, grass);
                    }
                    for section in &mut chunk.sections {
                        let section = Arc::make_mut(section);
                        section.light = horizon_client::chunk::Light::Uniform(0xf0);
                        for i in 0..64 {
                            section.biomes.set(i, plains);
                        }
                    }
                    (chunk.lit, chunk.fresh, chunk.stand_in) = (true, true, stand_in);
                    game.world.chunks.insert(key, Arc::new(chunk));
                }
                let before = game.mobs.len();
                game.spawn_fresh_chunks();
                assert!(!game.world.chunks.has_fresh());
                game.mobs.len() - before
            };
            assert_eq!(animals(true), 0);
            assert_ne!(animals(false), 0);
        });
    }

    /// #11375: `advance_spawning_chunks` interleaves each random-ticking
    /// chunk's thunder roll with that chunk's spawn draws on the shared level
    /// random stream, yields on a hit so the caller can strike before the
    /// chunk's spawns, and skips thunder rolls for non-random-ticking chunks.
    #[test]
    fn advance_spawning_chunks_interleaves_thunder_rolls_and_spawns_per_chunk() {
        let chunks = [(0, 0), (1, 0), (2, 0)];
        let is_random_ticking = |cx: i32, _cz: i32| cx != 1;
        // Find a seed where chunk 0 misses, chunk 0's spawn draw advances the
        // stream, chunk 1 skips thunder (not random-ticking) and draws for
        // spawns, and chunk 2's thunder roll hits (0 of 100_000).
        let mut seed = 0i64;
        loop {
            let mut probe = LevelRandom::for_level(LegacyRandom::new(seed));
            let r0 = probe.next_int_bound(100_000).unwrap();
            let _spawn0 = probe.next_int_bound(16).unwrap();
            let _spawn1 = probe.next_int_bound(16).unwrap();
            let r2 = probe.next_int_bound(100_000).unwrap();
            if r0 != 0 && r2 == 0 {
                break;
            }
            seed += 1;
        }

        // Independent vanilla reference trace: per chunk, roll thunder (if
        // random-ticking), on hit consume a strike draw, then consume the
        // chunk's spawn draw.
        let mut reference = LevelRandom::for_level(LegacyRandom::new(seed));
        assert_ne!(reference.next_int_bound(100_000).unwrap(), 0);
        let ref_spawn0 = reference.next_int_bound(16).unwrap();
        let ref_spawn1 = reference.next_int_bound(16).unwrap();
        assert_eq!(reference.next_int_bound(100_000).unwrap(), 0);
        let ref_strike2 = reference.next_double();
        let ref_spawn2 = reference.next_int_bound(16).unwrap();

        // Grouped order (all thunder rolls ahead of spawns) would NOT hit on
        // chunk 2 for this seed.
        let mut grouped = LevelRandom::for_level(LegacyRandom::new(seed));
        let _grouped_r0 = grouped.next_int_bound(100_000).unwrap();
        assert_ne!(grouped.next_int_bound(100_000).unwrap(), 0);

        let mut random = LevelRandom::for_level(LegacyRandom::new(seed));
        let mut cursor = 0usize;
        let mut rolled_current = false;
        let mut events: Vec<(&str, (i32, i32))> = Vec::new();
        let mut spawn_draws = Vec::new();
        let mut strike_draw = None;

        loop {
            let hit = advance_spawning_chunks(
                &chunks,
                &mut cursor,
                &mut rolled_current,
                &mut random,
                is_random_ticking,
                |chunk, rng| {
                    events.push(("spawn", chunk));
                    spawn_draws.push(rng.next_int_bound(16).unwrap());
                },
                |_| {},
            );
            let Some(chunk) = hit else {
                break;
            };
            events.push(("strike", chunk));
            strike_draw = Some(random.next_double());
            rolled_current = true;
        }

        assert_eq!(
            events,
            vec![
                ("spawn", (0, 0)),
                ("spawn", (1, 0)),
                ("strike", (2, 0)),
                ("spawn", (2, 0)),
            ]
        );
        assert_eq!(strike_draw, Some(ref_strike2));
        assert_eq!(spawn_draws, vec![ref_spawn0, ref_spawn1, ref_spawn2]);
        assert_eq!(random.next_long(), reference.next_long());
    }

    fn player(x: f64, y: f64, z: f64, spectator: bool) -> LevelPlayer {
        // Each player is someone of its own: the counter tells them apart.
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        LevelPlayer {
            uuid: u128::from(NEXT.fetch_add(1, Ordering::Relaxed)),
            position: Vec3::new(x, y, z),
            bounds: Aabb::new(Vec3::new(x, y, z), Vec3::new(x, y, z)),
            alive: true,
            creative: false,
            spectator,
        }
    }

    #[test]
    fn skip_fakes_leaves_the_same_players_scanning_or_hashing() {
        let crowd: Vec<LevelPlayer> = (0..100u128)
            .map(|uuid| LevelPlayer {
                uuid,
                ..player(uuid as f64, 64.0, 0.0, false)
            })
            .collect();
        let cases: [Vec<u128>; 3] = [
            Vec::new(),
            vec![3, 40, 99, 500],
            (0..100).step_by(3).collect(),
        ];
        for fakes in cases {
            let mut skipped = crowd.clone();
            skip_fakes(&mut skipped, &fakes);
            let uuids: Vec<u128> = skipped.iter().map(|p| p.uuid).collect();
            let expected: Vec<u128> = (0..100).filter(|u| !fakes.contains(u)).collect();
            assert_eq!(uuids, expected, "{} fake players", fakes.len());
        }
    }

    /// A chunk in a player's spawning area but past 128 blocks is a spawning
    /// chunk only while a ticket forces it; a chunk outside the area never is.
    #[test]
    fn a_forcing_ticket_makes_a_far_chunk_in_the_area_a_spawning_chunk() {
        let players = [player(8.0, 64.0, 8.0, false)];
        let mut scratch = SpawnScratch::default();
        let corner = (8, 8);
        let count = scratch.collect(&players, |_| false, |_| true);
        assert_eq!(count, 289);
        assert!(
            !scratch.candidates.contains(&corner),
            "no player within 128 blocks"
        );
        assert!(scratch.candidates.contains(&(1, 1)));
        scratch.collect(&players, |c| c == corner || c == (30, 30), |_| true);
        assert!(scratch.candidates.contains(&corner));
        assert!(
            !scratch.candidates.contains(&(-8, -8)),
            "only the held chunk"
        );
        assert!(!scratch.candidates.contains(&(30, 30)), "outside the area");
    }

    /// A far spectator's square counts toward the spawnable chunks only while
    /// `spectatorsGenerateChunks` is on.
    #[test]
    fn spectators_count_toward_spawnable_chunks_only_when_they_generate_chunks() {
        for (rule, count) in [(true, 2 * 289), (false, 289)] {
            let mut players = vec![
                player(8.0, 64.0, 8.0, false),
                player(8000.0, 64.0, 8.0, true),
            ];
            skip_spectators(&mut players, rule);
            let mut scratch = SpawnScratch::default();
            assert_eq!(
                scratch.collect(&players, |_| false, |_| true),
                count,
                "{rule}"
            );
        }
    }

    /// The candidates as a scan of every player's squares finds them, sorted
    /// (the counter's order is the parity harness's): the union, close to any
    /// player that holds the chunk. Returns the union's size too.
    fn uncached_candidates(players: &[LevelPlayer]) -> (i32, Vec<(i32, i32)>) {
        let mut order = Vec::new();
        let mut close = Vec::new();
        let mut seen = HashMap::new();
        for p in players {
            let (pcx, pcz) = SpawnScratch::chunk(p);
            for dx in -8..=8 {
                for dz in -8..=8 {
                    let key = (pcx + dx, pcz + dz);
                    let i = *seen.entry(key).or_insert_with(|| {
                        order.push(key);
                        close.push(false);
                        order.len() - 1
                    });
                    close[i] |= close_enough_for_spawning(p, key);
                }
            }
        }
        let kept = order.iter().zip(&close).filter(|c| *c.1).map(|c| *c.0);
        (order.len() as i32, sorted(&kept.collect::<Vec<_>>()))
    }
    fn sorted(chunks: &[(i32, i32)]) -> Vec<(i32, i32)> {
        let mut sorted = chunks.to_vec();
        sorted.sort_unstable();
        sorted
    }

    #[test]
    fn spawn_candidates_keep_order_and_live_proximity_across_cache_hits() {
        let mut players = vec![
            player(0.0, 64.0, 0.0, false),
            player(16.0, 64.0, 0.0, false),
        ];
        let mut scratch = SpawnScratch::default();
        // Two adjacent 17x17 squares: the first square, then the new east edge.
        assert_eq!(scratch.collect(&players, |_| false, |_| true), 306);
        assert!(scratch.candidates.contains(&(-8, 0)));
        // Spawning consumes the working list; the next pass must not care.
        scratch.candidates.reverse();
        scratch.candidates.truncate(3);
        // Moving inside its chunk takes player 0 out of range of the west edge.
        players[0].position.x = 15.5;
        assert_eq!(scratch.collect(&players, |_| false, |_| true), 306);
        assert!(!scratch.candidates.contains(&(-8, 0)));
        assert_eq!(sorted(&scratch.candidates), uncached_candidates(&players).1);
        // Nothing is close to spectators, though the squares still count.
        for p in &mut players {
            p.spectator = true;
        }
        assert_eq!(scratch.collect(&players, |_| false, |_| true), 306);
        assert!(scratch.candidates.is_empty());
        for p in &mut players {
            p.spectator = false;
        }
        // Player 1 near its chunk's east side reaches the middle of chunk 9.
        players[1].position.x = 31.9;
        assert_eq!(scratch.collect(&players, |_| false, |_| true), 306);
        assert!(scratch.candidates.contains(&(9, 0)));
        assert_eq!(sorted(&scratch.candidates), uncached_candidates(&players).1);
        // `keep` filters without reordering.
        scratch.collect(&players, |_| false, |(x, z)| x == z);
        let diagonal: Vec<_> = uncached_candidates(&players)
            .1
            .into_iter()
            .filter(|&(x, z)| x == z)
            .collect();
        assert!(diagonal.len() > 1);
        assert_eq!(sorted(&scratch.candidates), diagonal);
    }

    /// Players walking, crossing borders, meeting, splitting, joining, leaving
    /// and swapping order: every pass matches the uncached collection.
    #[test]
    #[ignore = "daily"]
    fn spawn_candidates_match_the_uncached_union_while_players_move() {
        let mut seed = 0x5DEECE66Du64;
        let mut next = move |bound: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % bound
        };
        let mut players: Vec<LevelPlayer> = [0.0, 40.0, 300.0, 1200.0, -500.0]
            .iter()
            .map(|&x| player(x, 64.0, x / 2.0, false))
            .collect();
        let mut scratch = SpawnScratch::default();
        for step in 0..3000 {
            match next(40) {
                0 if players.len() < 8 => {
                    let x = next(1200) as f64 - 600.0;
                    let at = next(players.len() as u64 + 1) as usize;
                    players.insert(at, player(x, 64.0, -x, false));
                }
                1 if players.len() > 1 => {
                    players.remove(next(players.len() as u64) as usize);
                }
                2 if players.len() > 1 => {
                    let i = next(players.len() as u64 - 1) as usize;
                    players.swap(i, i + 1);
                }
                3 => {
                    let i = next(players.len() as u64) as usize;
                    players[i].spectator = !players[i].spectator;
                }
                4 => {
                    // Teleport onto another player: identical squares.
                    let (i, j) = (next(players.len() as u64), next(players.len() as u64));
                    players[i as usize].position = players[j as usize].position;
                }
                _ => {
                    for p in &mut players {
                        p.position.x += next(13) as f64 - 6.0 + 0.37;
                        p.position.z += next(13) as f64 - 6.0 - 0.21;
                    }
                }
            }
            let (count, expected) = uncached_candidates(&players);
            assert_eq!(
                scratch.collect(&players, |_| false, |_| true),
                count,
                "step {step}"
            );
            assert_eq!(sorted(&scratch.candidates), expected, "step {step}");
        }
    }

    /// The previous implementation of `SpawnScratch`, kept as the reference: each player's
    /// overlapping neighbours from all pairs, each player's segment tested
    /// against every earlier overlapping player, rebuilt incrementally.
    #[derive(Default)]
    struct ReferenceScratch {
        candidates: Vec<(i32, i32)>,
        chunks: Vec<(i32, i32)>,
        neighbours: Vec<Vec<usize>>,
        segments: Vec<Vec<(i32, i32)>>,
        stale: Vec<bool>,
    }
    impl ReferenceScratch {
        fn holds(centre: (i32, i32), c: (i32, i32)) -> bool {
            centre.0.abs_diff(c.0) <= 8 && centre.1.abs_diff(c.1) <= 8
        }
        fn overlap(a: (i32, i32), b: (i32, i32)) -> bool {
            a.0.abs_diff(b.0) <= 16 && a.1.abs_diff(b.1) <= 16
        }
        fn prepare(&mut self, players: &[LevelPlayer]) {
            let n = players.len();
            let all = n != self.chunks.len();
            self.stale.clear();
            self.stale.resize(n, all);
            if !all {
                let mut moved = false;
                for m in 0..n {
                    let (old, new) = (self.chunks[m], SpawnScratch::chunk(&players[m]));
                    if old == new {
                        continue;
                    }
                    moved = true;
                    self.stale[m] = true;
                    for (i, p) in players.iter().enumerate().skip(m + 1) {
                        let c = SpawnScratch::chunk(p);
                        self.stale[i] |= Self::overlap(old, c) || Self::overlap(new, c);
                    }
                }
                if !moved {
                    return;
                }
            }
            self.chunks.clear();
            self.chunks.extend(players.iter().map(SpawnScratch::chunk));
            self.neighbours.resize_with(n, Vec::new);
            self.neighbours.truncate(n);
            self.segments.resize_with(n, Vec::new);
            self.segments.truncate(n);
            let chunks = &self.chunks;
            for (i, near) in self.neighbours.iter_mut().enumerate() {
                near.clear();
                near.extend((0..n).filter(|&j| j != i && Self::overlap(chunks[i], chunks[j])));
            }
            for (i, segment) in self.segments.iter_mut().enumerate() {
                if !self.stale[i] {
                    continue;
                }
                let near = &self.neighbours[i];
                let earlier = &near[..near.partition_point(|&j| j < i)];
                let (pcx, pcz) = chunks[i];
                segment.clear();
                for dx in -8..=8 {
                    for dz in -8..=8 {
                        let c = (pcx + dx, pcz + dz);
                        if !earlier.iter().any(|&j| Self::holds(chunks[j], c)) {
                            segment.push(c);
                        }
                    }
                }
            }
        }
        fn collect(
            &mut self,
            players: &[LevelPlayer],
            mut forced: impl FnMut((i32, i32)) -> bool,
            mut keep: impl FnMut((i32, i32)) -> bool,
        ) -> i32 {
            self.prepare(players);
            self.candidates.clear();
            let mut count = 0;
            for (i, segment) in self.segments.iter().enumerate() {
                count += segment.len();
                let near = &self.neighbours[i];
                for &c in segment {
                    let close = close_enough_for_spawning(&players[i], c)
                        || near.iter().any(|&j| {
                            Self::holds(self.chunks[j], c)
                                && close_enough_for_spawning(&players[j], c)
                        })
                        || forced(c);
                    if close && keep(c) {
                        self.candidates.push(c);
                    }
                }
            }
            count as i32
        }
    }

    /// A small deterministic generator for the spawning-chunk comparisons.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, bound: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) % bound.max(1)
        }
        /// Uniform in `[lo, hi)`.
        fn range(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * (self.next(1 << 30) as f64 / f64::from(1u32 << 30))
        }
    }

    /// `n` players of one layout: packed, wide, two clusters 2000 chunks
    /// apart, on chunk edges, negative, mixed; some spectators, some sharing a
    /// chunk or a position, now and then a NaN position.
    fn spawn_layout(rng: &mut Lcg, n: usize, layout: u64) -> Vec<LevelPlayer> {
        let mut players: Vec<LevelPlayer> = (0..n)
            .map(|_| {
                let (x, z) = match layout {
                    0 => (rng.range(-40.0, 40.0), rng.range(-40.0, 40.0)),
                    1 => (rng.range(-3000.0, 3000.0), rng.range(-3000.0, 3000.0)),
                    2 => {
                        let off = if rng.next(2) == 0 { 32000.0 } else { 0.0 };
                        (
                            rng.range(-100.0, 100.0) + off,
                            rng.range(-100.0, 100.0) - off,
                        )
                    }
                    3 => {
                        let edge = [
                            0.0,
                            -1e-9,
                            1e-9,
                            15.999_999_999,
                            -0.0,
                            16.0 - 2f64.powi(-40),
                        ];
                        (
                            16.0 * (rng.next(41) as f64 - 20.0) + edge[rng.next(6) as usize],
                            16.0 * (rng.next(41) as f64 - 20.0) + edge[rng.next(5) as usize],
                        )
                    }
                    4 => (rng.range(-900.0, -1.0), rng.range(-900.0, -1.0)),
                    _ => (rng.range(-400.0, 400.0), rng.range(-400.0, 400.0)),
                };
                player(x, 64.0, z, rng.next(100) < 15)
            })
            .collect();
        if n > 0 && rng.next(10) < 3 {
            for _ in 0..=rng.next(4) {
                let (a, b) = (rng.next(n as u64) as usize, rng.next(n as u64) as usize);
                let (x, z) = (players[b].position.x, players[b].position.z);
                players[a].position.x = x + rng.range(-2.0, 2.0);
                players[a].position.z = z + rng.range(-2.0, 2.0);
            }
        }
        if n > 0 && rng.next(20) == 0 {
            players[rng.next(n as u64) as usize].position.x = f64::NAN;
        }
        players
    }

    /// A `forced` of one of four kinds, by `kind`.
    fn spawn_forced(kind: u64) -> impl Fn((i32, i32)) -> bool + Copy {
        let (f, salt) = (kind % 4, (kind / 16 % 1000) as i32);
        move |(x, z): (i32, i32)| match f {
            0 => false,
            1 => (x * 31 + z * 17 + salt).rem_euclid(7) == 0,
            2 => x.abs() + z.abs() > 10,
            _ => true,
        }
    }
    /// A `keep` of one of four kinds, by `kind`.
    fn spawn_keep(kind: u64) -> impl Fn((i32, i32)) -> bool + Copy {
        let (k, salt) = (kind / 4 % 4, (kind / 16 % 1000) as i32);
        move |(x, z): (i32, i32)| match k {
            0 => true,
            1 => (x ^ z ^ salt) & 3 != 0,
            2 => x > z,
            _ => false,
        }
    }

    fn assert_same_spawning_chunks(
        scratch: &mut SpawnScratch,
        reference: &mut ReferenceScratch,
        players: &[LevelPlayer],
        kind: u64,
        what: &str,
    ) {
        let (forced, keep) = (spawn_forced(kind), spawn_keep(kind));
        let expected = reference.collect(players, forced, keep);
        assert_eq!(scratch.collect(players, forced, keep), expected, "{what}");
        // Same candidates; the pass walks them in the counter's order, not
        // the union's, so order is compared sorted.
        assert_eq!(
            sorted(&scratch.candidates),
            sorted(&reference.candidates),
            "{what}"
        );
    }

    /// The grid pass answers what the all-pairs version answered: the same
    /// union size and the same candidates, for empty, lone,
    /// packed, far apart, stacked, negative and edge players, spectators,
    /// forced chunks and a `keep` that rejects some.
    #[test]
    #[ignore = "daily"]
    fn spawning_chunks_match_the_all_pairs_version_on_generated_players() {
        let mut rng = Lcg(0x2545_F491_4F6C_DD1D);
        for case in 0..400 {
            let n = [0, 1, 2, 3, 8, 50, 300][rng.next(7) as usize];
            let n = if n == 300 && case % 4 != 0 { 13 } else { n };
            let layout = rng.next(6);
            let players = spawn_layout(&mut rng, n, layout);
            let kind = rng.next(1 << 20);
            let (mut scratch, mut reference) =
                (SpawnScratch::default(), ReferenceScratch::default());
            let what = format!("case {case}: {n} players, layout {layout}, filters {kind}");
            assert_same_spawning_chunks(&mut scratch, &mut reference, &players, kind, &what);
            // The cached union on a second pass with other filters.
            assert_same_spawning_chunks(&mut scratch, &mut reference, &players, kind / 3, &what);
        }
    }

    /// Passes over players who walk, cross chunk borders, jump far, stack on
    /// one another, turn spectator, join, leave and swap order: the cached
    /// union follows them exactly as the incremental all-pairs version did.
    #[test]
    #[ignore = "daily"]
    fn spawning_chunks_match_the_all_pairs_version_while_players_move() {
        let mut rng = Lcg(0x9E37_79B9_7F4A_7C15);
        for run in 0..40 {
            let layout = rng.next(6);
            let n = rng.next(13) as usize;
            let mut players = spawn_layout(&mut rng, n, layout);
            let (mut scratch, mut reference) =
                (SpawnScratch::default(), ReferenceScratch::default());
            for step in 0..120 {
                let len = players.len() as u64;
                match rng.next(40) {
                    0 if len < 30 => {
                        let joining = spawn_layout(&mut rng, 1, layout);
                        players.insert(rng.next(len + 1) as usize, joining[0].clone());
                    }
                    1 if len > 0 => {
                        players.remove(rng.next(len) as usize);
                    }
                    2 if len > 1 => {
                        let i = rng.next(len - 1) as usize;
                        players.swap(i, i + 1);
                    }
                    3 if len > 0 => {
                        let i = rng.next(len) as usize;
                        players[i].spectator = !players[i].spectator;
                    }
                    4 if len > 0 => {
                        let (a, b) = (rng.next(len) as usize, rng.next(len) as usize);
                        players[a].position = players[b].position;
                    }
                    5 if len > 0 => {
                        let i = rng.next(len) as usize;
                        players[i].position.x += if rng.next(2) == 0 { 40000.0 } else { -40000.0 };
                    }
                    _ => {
                        for p in &mut players {
                            p.position.x += rng.next(13) as f64 - 6.0 + 0.37;
                            p.position.z += rng.next(13) as f64 - 6.0 - 0.21;
                        }
                    }
                }
                let kind = rng.next(1 << 20);
                let what = format!("run {run}, step {step}, {} players", players.len());
                assert_same_spawning_chunks(&mut scratch, &mut reference, &players, kind, &what);
            }
        }
    }

    /// A crowd of 300 packed players, then a third of them stepping a chunk
    /// east, then seven leaving: one union, rebuilt twice, still the same.
    #[test]
    fn spawning_chunks_match_the_all_pairs_version_for_a_packed_crowd() {
        let mut rng = Lcg(7);
        for layout in [0, 2] {
            let mut players = spawn_layout(&mut rng, 300, layout);
            let (mut scratch, mut reference) =
                (SpawnScratch::default(), ReferenceScratch::default());
            assert_same_spawning_chunks(&mut scratch, &mut reference, &players, 0, "crowd");
            for p in &mut players[..100] {
                p.position.x += 9.0;
            }
            assert_same_spawning_chunks(&mut scratch, &mut reference, &players, 5, "moved");
            players.truncate(293);
            assert_same_spawning_chunks(&mut scratch, &mut reference, &players, 0, "left");
        }
    }

    /// The square's sure and unsure offsets agree with the distance test for
    /// every position on a lattice of the centre chunk, its corners and the
    /// last positions before its far edges included.
    #[test]
    fn square_reach_agrees_with_the_distance_test() {
        let (sure, maybe) = square_reach();
        assert_eq!((sure.len(), maybe.len()), (177, 64));
        // 0 sure, 1 unsure, 2 never.
        let mut reach = [2u8; SQUARE];
        for &k in sure {
            reach[usize::from(k)] = 0;
        }
        for &k in maybe {
            reach[usize::from(k)] = 1;
        }
        let lattice = |base: f64| {
            (0..=32).map(move |i| {
                if i == 32 {
                    (base + 16.0).next_down()
                } else {
                    base + f64::from(i) * 0.5
                }
            })
        };
        for (pcx, pcz) in [(0, 0), (-1, 5), (1000, -3000), (-134_217_000, 134_217_000)] {
            let (bx, bz) = (f64::from(pcx) * 16.0, f64::from(pcz) * 16.0);
            for x in lattice(bx) {
                for z in lattice(bz) {
                    let p = player(x, 64.0, z, false);
                    assert_eq!(SpawnScratch::chunk(&p), (pcx, pcz));
                    assert!(SpawnScratch::inside(&p, (pcx, pcz)));
                    for (k, &r) in reach.iter().enumerate() {
                        let c = (pcx + k as i32 / 17 - 8, pcz + k as i32 % 17 - 8);
                        let near = close_enough_for_spawning(&p, c);
                        assert!(r == 1 || near == (r == 0), "{k} from ({x}, {z})");
                    }
                }
            }
        }
        assert!(!SpawnScratch::inside(
            &player(f64::NAN, 64.0, 0.0, false),
            (0, 0)
        ));
        let far = player(2_147_483_600.0, 64.0, 0.0, false);
        assert!(!SpawnScratch::inside(&far, SpawnScratch::chunk(&far)));
    }

    /// The grid finds the same player a look at every one finds, the first of
    /// two at the same distance included, and never a spectator.
    #[test]
    fn nearest_players_find_what_a_scan_finds() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |m: f64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 1_000_000) as f64 / 1_000_000.0 * 2.0 * m - m
        };
        let mut players: Vec<LevelPlayer> = (0..150)
            .map(|i| player(next(3_000.0), 64.0 + next(60.0), next(3_000.0), i % 11 == 0))
            .collect();
        // Two at the same distance from the origin, the second one first in no cell order.
        players.push(player(300.0, 64.0, 0.0, false));
        players.push(player(-300.0, 64.0, 0.0, false));
        players.push(player(0.0, 64.0, 300.0, false));
        let grid = NearestPlayers::new(&players);
        let index = |p: Option<&LevelPlayer>| p.map(|p| std::ptr::from_ref(p) as usize);
        let mut probes: Vec<(f64, f64, f64)> = (0..400)
            .map(|_| (next(3_000.0), next(100.0), next(3_000.0)))
            .collect();
        probes.extend([(0.0, 64.0, 0.0), (1.0e12, 0.0, 0.0), (f64::NAN, 0.0, 0.0)]);
        for (x, y, z) in probes {
            assert_eq!(
                index(grid.nearest(x, y, z)),
                index(nearest_player(&players, x, y, z)),
                "({x}, {y}, {z})"
            );
        }
        players.push(player(NearestPlayers::FAR * 2.0, 64.0, 0.0, false));
        let grid = NearestPlayers::new(&players);
        assert!(grid.scan);
        for x in [0.0, NearestPlayers::FAR * 2.0] {
            assert_eq!(
                index(grid.nearest(x, 64.0, 0.0)),
                index(nearest_player(&players, x, 64.0, 0.0))
            );
        }
        let spectators: Vec<LevelPlayer> = (0..20)
            .map(|i| player(f64::from(i) * 100.0, 0.0, 0.0, true))
            .collect();
        assert!(
            NearestPlayers::new(&spectators)
                .nearest(0.0, 0.0, 0.0)
                .is_none()
        );
    }

    /// The question stands half an ulp short of a cell border. Player B (listed first) is two cells over, 64 + 2^-47
    /// away, which rounds to 64; player A on the near side is exactly 64 away. The distances tie, so a scan finds B (the
    /// first among equals); a search that stopped at the first ring on `<=` found A.
    #[test]
    fn a_rounded_distance_that_ties_a_player_in_a_further_ring_goes_to_the_earlier_one() {
        let q = 64.0 - 2.0_f64.powi(-47);
        let mut players = vec![
            player(128.0, 64.0, 0.0, false),
            player(-(2.0_f64.powi(-47)), 64.0, 0.0, false),
        ];
        for i in 0..9 {
            players.push(player(10_000.0 + f64::from(i) * 70.0, 64.0, 5_000.0, false));
        }
        assert_eq!(
            players[0].distance_sqr(q, 64.0, 0.0).to_bits(),
            players[1].distance_sqr(q, 64.0, 0.0).to_bits(),
            "the two distances tie"
        );
        let grid = NearestPlayers::new(&players);
        let found = grid
            .nearest(q, 64.0, 0.0)
            .map(|p| std::ptr::from_ref(p) as usize);
        let scanned =
            nearest_player(&players, q, 64.0, 0.0).map(|p| std::ptr::from_ref(p) as usize);
        assert_eq!(found, scanned);
        assert_eq!(found, Some(std::ptr::from_ref(&players[0]) as usize));
    }

    /// Answers both spawn checks with one fixed result.
    struct ChecksMod(SpawnCheck);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ChecksMod {
        fn mob_spawn_placement_check(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPlacementCheckEvent<'_>,
        ) {
            *event.result = self.0;
        }
        fn mob_spawn_position_check(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPositionCheckEvent<'_>,
        ) {
            *event.result = self.0;
        }
    }

    /// The placement check runs after vanilla's predicate (`default_result` is its answer), so
    /// its draws are vanilla's whatever a mod answers. The position check replaces vanilla's two
    /// checks: no listener and `Default` draw exactly as vanilla, `Succeed` and `Fail` draw nothing.
    #[test]
    #[ignore = "daily"]
    fn spawn_checks_pin_the_random_draws_of_both_halves() {
        with_game(|game| {
            let level = game.natural_level();
            let placement = |random: &mut LegacyRandom| {
                let ok = horizon_client::mobs::spawn_rules::check_spawn_rules(
                    "minecraft:sulfur_cube",
                    Species::SulfurCube,
                    &level,
                    Reason::Natural,
                    random,
                    [8, 64, 8],
                );
                (ok, random.next_int())
            };
            let position = |random: &mut LegacyRandom| {
                let ok = spawn_selection::position_ok(
                    &level,
                    "minecraft:sulfur_cube",
                    Reason::Natural,
                    [8.5, 64.0, 8.5],
                    spawn_selection::Pending {
                        yaw: 0.0,
                        fresh: true,
                    },
                    || {
                        random.next_int();
                        false
                    },
                );
                (ok, random.next_int())
            };
            let run = |answer: Option<SpawnCheck>| {
                let go = || {
                    (
                        placement(&mut LegacyRandom::new(11)),
                        position(&mut LegacyRandom::new(11)),
                    )
                };
                match answer {
                    None => go(),
                    Some(a) => mod_platform::testing::with_mods(
                        vec![mod_api::ModEntry::new(
                            "spawn-checks",
                            Box::new(ChecksMod(a)),
                        )]
                        .into(),
                        go,
                    ),
                }
            };
            let mut seed = LegacyRandom::new(11);
            let first = seed.next_int();
            let second = seed.next_int();
            let none = run(None);
            assert!(none.0.0, "the sulfur cube's predicate has no conditions");
            assert_eq!(none.1, (false, second), "vanilla's closure drew once");
            assert_eq!(run(Some(SpawnCheck::Default)), none);
            let succeed = run(Some(SpawnCheck::Succeed));
            assert_eq!(
                succeed.0,
                (true, none.0.1),
                "placement draws stay vanilla's"
            );
            assert_eq!(
                succeed.1,
                (true, first),
                "Succeed skips the checks and their draws"
            );
            let fail = run(Some(SpawnCheck::Fail));
            assert_eq!(fail.0, (false, none.0.1));
            assert_eq!(fail.1, (false, first));
        });
    }

    /// What a spawn-check listener heard: the hook, the kind, the level and the spawner, and on
    /// the position check what the lent mob read (kind, position, whether its head slot is
    /// empty).
    #[derive(Clone, Debug, PartialEq)]
    struct Heard {
        hook: &'static str,
        kind: String,
        level: mod_api::LevelRef,
        spawner: Option<mod_api::Spawner>,
        mob: Option<MobReads>,
    }
    type MobReads = (
        Result<mod_api::Identifier, mod_api::UnspawnedMobError>,
        Result<[f64; 3], mod_api::UnspawnedMobError>,
        Result<bool, mod_api::UnspawnedMobError>,
    );
    type Log = std::sync::Arc<std::sync::Mutex<Vec<Heard>>>;
    /// Records both spawn checks and answers the position check with `answer`, reading the lent
    /// mob and changing nothing else.
    struct ContextMod {
        answer: SpawnCheck,
        log: Log,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ContextMod {
        fn mob_spawn_placement_check(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPlacementCheckEvent<'_>,
        ) {
            self.log.lock().unwrap().push(Heard {
                hook: "placement",
                kind: event.kind.to_owned(),
                level: event.level,
                spawner: event.spawner,
                mob: None,
            });
        }
        fn mob_spawn_position_check(
            &self,
            host: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPositionCheckEvent<'_>,
        ) {
            let mob = event.mob;
            let reads = (
                mob.kind(host),
                mob.position(host),
                mob.equipment(host, mod_api::EquipmentSlot::Head)
                    .map(|e| e.is_none()),
            );
            self.log.lock().unwrap().push(Heard {
                hook: "position",
                kind: event.kind.to_owned(),
                level: event.level,
                spawner: event.spawner,
                mob: Some(reads),
            });
            *event.result = self.answer;
        }
    }
    /// Gives every natural monster position one entry: the sulfur cube, whose spawn predicate
    /// has no conditions, in packs of four.
    struct SulfurCubesOnly;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for SulfurCubesOnly {
        fn potential_spawns(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::PotentialSpawnsEvent<'_>,
        ) -> mod_api::Flow {
            if event.category == "monster" {
                *event.entries = vec![SpawnEntry {
                    entity: SULFUR_CUBE.into(),
                    weight: 1,
                    min: 4,
                    max: 4,
                    constant: true,
                }];
            }
            mod_api::Flow::Continue
        }
    }
    const SULFUR_CUBE: &str = "minecraft:sulfur_cube";
    /// A spawned mob as the draw comparisons see it: id, kind, position, yaw, persistence and
    /// the next draw of its own random (seeded from its id).
    type Snap = (u32, String, [f64; 3], f32, bool, i32);
    fn snap(m: &Mob) -> Snap {
        (
            m.id,
            m.kind.id.clone(),
            [m.position.x, m.position.y, m.position.z],
            m.yaw,
            m.persistent,
            m.random.clone().next_int(),
        )
    }
    /// Runs `go` with no mod (`None`), or with a position-check listener answering `answer`
    /// beside `extra` mods, and what that listener heard.
    fn with_checks<R>(
        answer: Option<SpawnCheck>,
        extra: impl Fn() -> Vec<mod_api::ModEntry>,
        go: impl FnOnce() -> R,
    ) -> (R, Vec<Heard>) {
        let log = Log::default();
        let mut mods = extra();
        if let Some(answer) = answer {
            mods.push(mod_api::ModEntry::new(
                "spawn-context",
                Box::new(ContextMod {
                    answer,
                    log: log.clone(),
                }),
            ));
        }
        let out = if mods.is_empty() {
            go()
        } else {
            mod_platform::testing::with_mods(mods.into(), go)
        };
        let heard = log.lock().unwrap().clone();
        (out, heard)
    }
    /// A survival player standing at `at`, and empty lit chunks around the origin.
    fn spawn_check_world(game: &mut Game<'_>, at: Vec3) {
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap());
        for cx in -2..=4 {
            for cz in -2..=4 {
                let mut chunk = Chunk::empty(cx, cz);
                chunk.lit = true;
                game.world.chunks.insert((cx, cz), Arc::new(chunk));
            }
        }
    }
    fn level_of(game: &Game<'_>) -> mod_api::LevelRef {
        game.level(game.dim.id()).unwrap()
    }

    /// Natural spawning (`spawnCategoryForPosition`): a listener hears both checks with the
    /// level and no spawner, and reads the pending mob; answering `Default` it leaves every draw,
    /// id and spawned mob as with no listener, so the mob it read is the one that spawned, not
    /// created twice. A `Fail` drops each mob: none is added and no provisional id is used.
    #[test]
    #[ignore = "daily"]
    fn natural_spawn_checks_lend_the_mob_and_keep_the_draws() {
        with_game(|game| {
            spawn_check_world(game, Vec3::new(0.5, 64.0, 0.5));
            let stone = game.pack.assets.registry.default_state("minecraft:stone");
            for x in 32..48 {
                for z in 32..48 {
                    game.world.set(x, 63, z, stone.unwrap()).unwrap();
                }
            }
            let level = level_of(game);
            let attempt = |game: &mut Game<'_>| {
                let mut random = LegacyRandom::new(42);
                let natural = game.natural_level();
                let players = natural
                    .players
                    .iter()
                    .map(|p| SpawnPlayer {
                        position: [p.position.x, p.position.y, p.position.z],
                        spectator: p.spectator,
                    })
                    .collect();
                let mut state = SpawnState::new(&natural, 289, players, &[], |_, _| true);
                let mut pending = Vec::new();
                let mut spawn = |l: &GameLevel, r: &SpawnRequest, rng: &mut LegacyRandom| {
                    let spawned = l.finalize_spawned(r, &mut pending, rng);
                    if let Some(s) = &spawned {
                        l.pending.borrow_mut().push(s.bounds);
                    }
                    spawned
                };
                spawn_selection::spawn_category_for_position(
                    &natural,
                    &mut random,
                    &mut state,
                    Category::Monster,
                    (2, 2),
                    [40, 64, 40],
                    &mut spawn,
                    &mut |_| {},
                );
                assert!(natural.checked.borrow().is_none(), "no created mob is left");
                let used = natural.provisional.get();
                drop(natural);
                assert!(game.lent_mobs.borrow().is_empty(), "every lend ended");
                (
                    pending.iter().map(snap).collect::<Vec<_>>(),
                    used,
                    random.next_int(),
                )
            };
            let spawns = || {
                vec![mod_api::ModEntry::new(
                    "sulfur-cubes",
                    Box::new(SulfurCubesOnly),
                )]
            };
            let (unlistened, heard) = with_checks(None, spawns, || attempt(game));
            assert!(heard.is_empty());
            assert!(!unlistened.0.is_empty(), "the attempt spawns");
            assert_eq!(
                unlistened.1 as usize,
                unlistened.0.len(),
                "one provisional id per spawned mob"
            );
            let (listened, heard) =
                with_checks(Some(SpawnCheck::Default), spawns, || attempt(game));
            assert_eq!(listened, unlistened, "same draws, ids and mobs");
            let positions: Vec<_> = heard.iter().filter(|h| h.hook == "position").collect();
            assert!(positions.len() >= unlistened.0.len());
            for h in &heard {
                assert_eq!(
                    (h.kind.as_str(), h.level, h.spawner),
                    (SULFUR_CUBE, level, None)
                );
            }
            assert!(heard.iter().any(|h| h.hook == "placement"));
            // Each spawned mob was read at its own position, a full mob (its head slot answers).
            for m in &unlistened.0 {
                let reads = (
                    Ok(mod_api::Identifier::parse(SULFUR_CUBE).unwrap()),
                    Ok(m.2),
                    Ok(true),
                );
                assert!(positions.iter().any(|h| h.mob.as_ref() == Some(&reads)));
            }
            let (refused, heard) = with_checks(Some(SpawnCheck::Fail), spawns, || attempt(game));
            assert!(refused.0.is_empty(), "a failed check adds nothing");
            assert_eq!(refused.1, 0, "and gives each provisional id back");
            assert!(heard.iter().any(|h| h.hook == "position"));
        });
    }

    /// A tropical fish's [`Spawned::school`] is the `TropicalFish.isSchool` its
    /// `finalizeSpawn` settled: the `nextFloat() < 0.9` else-branch clears it, and
    /// `isMaxGroupSizeReached = !isSchool` ends the pack there. The draws are replayed
    /// on a copy of the level's random, before the spawner draws from it.
    #[test]
    #[ignore = "daily"]
    fn a_loner_tropical_fish_reports_its_group_is_full() {
        with_game(|game| {
            let level = game.natural_level();
            let (mut loners, mut schools) = (0u32, 0u32);
            for seed in 0..64u32 {
                let mut random = LegacyRandom::new(i64::from(seed));
                // `Mob.finalizeSpawn`: the follow range `random_spawn_bonus`
                // (`triangle(0.0, 0.11485000000000001)`, two `nextDouble`s) and
                // left-handedness; then `TropicalFish.finalizeSpawn`'s school roll.
                let mut replay = random.clone();
                let _bonus = replay.next_double() - replay.next_double();
                let _left_handed = replay.next_float() < 0.05;
                let school = f64::from(replay.next_float()) < 0.9;
                let request = SpawnRequest {
                    entity: "minecraft:tropical_fish",
                    species: Species::TropicalFish,
                    position: [0.5, 64.0, 0.5],
                    yaw: 0.0,
                    group_index: 0,
                    reason: Reason::Natural,
                };
                let mut pending = Vec::new();
                let spawned = level
                    .finalize_spawned(&request, &mut pending, &mut random)
                    .expect("a tropical fish finalizes");
                assert_eq!(spawned.school, school, "seed {seed}");
                assert_eq!(pending.len(), 1, "seed {seed}: one mob is added");
                if school {
                    schools += 1;
                } else {
                    loners += 1;
                }
            }
            assert!(
                loners > 0 && schools > 0,
                "{loners} loners, {schools} schools"
            );
        });
    }

    /// A spawner block: both checks hear `Spawner::Block` at the block; a `Default` listener on
    /// the position check leaves the draws, the real ids and the mobs that join as with none
    /// (the lent mob is the one that joins); a `Fail` adds no mob, uses no entity id and leaves
    /// no tracking entry. Spawn data with entity data lends the kind and position only.
    #[test]
    #[ignore = "daily"]
    fn spawner_checks_tell_the_block_and_keep_the_draws() {
        use horizon_client::chunk::block_entity::Next;
        use horizon_client::mobs::spawner::{SpawnData, SpawnDataExt};
        with_game(|game| {
            spawn_check_world(game, Vec3::new(0.5, 70.0, 0.5));
            let level = level_of(game);
            let key = (2, 70, 2);
            let block = mod_api::Spawner::Block {
                pos: mod_api::BlockPos::new(2, 70, 2),
            };
            let tick = |game: &mut Game<'_>, extra: Option<(&str, Tag)>| {
                let (mobs, entities, tracked) =
                    (game.mobs.len(), game.next_entity, game.persist.uuids.len());
                game.world.random.set_seed(7);
                let mut entity = Compound::default();
                entity.insert("id".into(), Tag::String(SULFUR_CUBE.into()));
                if let Some((name, value)) = extra {
                    entity.insert(name.into(), value);
                }
                let mut spawner = horizon_client::mobs::spawner::Spawner {
                    spawn_delay: 0,
                    next: Some(Next::Own(SpawnData::new(entity, None, None))),
                    ..Default::default()
                };
                game.server_tick_spawner_of(key, &mut spawner, None)
                    .unwrap();
                assert!(game.lent_mobs.borrow().is_empty(), "every lend ended");
                let added: Vec<Snap> = game.mobs[mobs..].iter().map(snap).collect();
                let out = (
                    added,
                    game.next_entity - entities,
                    game.persist.uuids.len() - tracked,
                    game.world.random.next_int(),
                );
                for m in game.mobs.drain(mobs..) {
                    game.persist.uuids.remove(&m.id);
                }
                game.next_entity = entities;
                out
            };
            let (unlistened, _) = with_checks(None, Vec::new, || tick(game, None));
            assert!(!unlistened.0.is_empty(), "the spawner spawns");
            let (listened, heard) =
                with_checks(Some(SpawnCheck::Default), Vec::new, || tick(game, None));
            assert_eq!(listened, unlistened, "same draws, ids and mobs");
            assert!(heard.iter().any(|h| h.hook == "placement"));
            for h in &heard {
                assert_eq!(
                    (h.kind.as_str(), h.level, h.spawner),
                    (SULFUR_CUBE, level, Some(block))
                );
                if let Some(reads) = &h.mob {
                    assert_eq!(reads.2, Ok(true), "a fresh spawn lends the whole mob");
                }
            }
            for m in &unlistened.0 {
                assert!(
                    heard
                        .iter()
                        .any(|h| h.mob.as_ref().is_some_and(|r| r.1 == Ok(m.2)))
                );
            }
            let (refused, heard) =
                with_checks(Some(SpawnCheck::Fail), Vec::new, || tick(game, None));
            assert!(heard.iter().any(|h| h.hook == "position"));
            assert_eq!(
                (refused.0.len(), refused.1, refused.2),
                (0, 0, 0),
                "no mob, no entity id, no tracking entry"
            );
            // Entity data: the mob is loaded after the tick, so the lend is its kind and position.
            let health = || Some(("Health", Tag::Float(5.0f32.to_bits())));
            let (_, heard) =
                with_checks(Some(SpawnCheck::Default), Vec::new, || tick(game, health()));
            let lent: Vec<_> = heard.iter().filter_map(|h| h.mob.clone()).collect();
            assert!(!lent.is_empty());
            for (kind, position, head) in lent {
                assert_eq!(kind, Ok(mod_api::Identifier::parse(SULFUR_CUBE).unwrap()));
                assert!(position.is_ok());
                assert_eq!(head, Err(mod_api::UnspawnedMobError::Unsupported));
            }
        });
    }

    /// A trial spawner: the position check (obstruction only) and the placement check hear
    /// `Spawner::Trial` at the block; a `Default` listener leaves the draws, ids and mob as with
    /// none; a `Fail` adds no mob and no tracking entry.
    #[test]
    #[ignore = "daily"]
    fn trial_spawner_checks_tell_the_block_and_keep_the_draws() {
        use horizon_client::mobs::spawner::{SpawnData, SpawnDataExt};
        use horizon_client::mobs::trial_spawner::{TrialSpawner, TrialState};
        with_game(|game| {
            spawn_check_world(game, Vec3::new(0.5, 70.0, 0.5));
            let level = level_of(game);
            let key = (2, 70, 2);
            let trial = mod_api::Spawner::Trial {
                pos: mod_api::BlockPos::new(2, 70, 2),
            };
            let tick = |game: &mut Game<'_>| {
                let (mobs, entities, tracked) =
                    (game.mobs.len(), game.next_entity, game.persist.uuids.len());
                game.world.random.set_seed(9);
                let mut entity = Compound::default();
                entity.insert("id".into(), Tag::String(SULFUR_CUBE.into()));
                let mut spawner = TrialSpawner {
                    next_spawn_data: Some(SpawnData::new(entity, None, None)),
                    ..Default::default()
                };
                game.server_tick_trial_spawner(key, &mut spawner, TrialState::Active, false)
                    .unwrap();
                assert!(game.lent_mobs.borrow().is_empty(), "every lend ended");
                let added: Vec<Snap> = game.mobs[mobs..].iter().map(snap).collect();
                let out = (
                    added,
                    game.next_entity - entities,
                    game.persist.uuids.len() - tracked,
                    game.world.random.next_int(),
                );
                for m in game.mobs.drain(mobs..) {
                    game.persist.uuids.remove(&m.id);
                }
                game.next_entity = entities;
                out
            };
            let (unlistened, _) = with_checks(None, Vec::new, || tick(game));
            assert_eq!(unlistened.0.len(), 1, "the trial spawner spawns one mob");
            assert!(unlistened.0[0].4, "a trial spawner's mob is persistent");
            let (listened, heard) = with_checks(Some(SpawnCheck::Default), Vec::new, || tick(game));
            assert_eq!(listened, unlistened, "same draws, ids and mob");
            let lent = (
                Ok(mod_api::Identifier::parse(SULFUR_CUBE).unwrap()),
                Ok(unlistened.0[0].2),
                Ok(true),
            );
            assert!(heard.iter().any(|h| h.mob.as_ref() == Some(&lent)));
            assert!(heard.iter().any(|h| h.hook == "placement"));
            for h in &heard {
                assert_eq!(
                    (h.kind.as_str(), h.level, h.spawner),
                    (SULFUR_CUBE, level, Some(trial))
                );
            }
            let (refused, heard) = with_checks(Some(SpawnCheck::Fail), Vec::new, || tick(game));
            assert!(heard.iter().any(|h| h.hook == "position"));
            assert_eq!(
                (refused.0.len(), refused.1, refused.2),
                (0, 0, 0),
                "no mob, no entity id, no tracking entry"
            );
        });
    }

    /// Answers `finalize_spawn` the way a test asks.
    #[derive(Clone, Copy)]
    enum FinalizeAnswer {
        Pass,
        SkipFinalize,
        StopSpawn,
    }
    struct FinalizeMod(FinalizeAnswer);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for FinalizeMod {
        fn finalize_spawn(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::FinalizeSpawnEvent<'_>,
        ) -> mod_api::Flow {
            match self.0 {
                FinalizeAnswer::Pass => {}
                FinalizeAnswer::SkipFinalize => return mod_api::Flow::Cancel,
                FinalizeAnswer::StopSpawn => event.spawn_cancelled = true,
            }
            mod_api::Flow::Continue
        }
    }

    /// No listener and a listener that changes nothing finalize and draw as vanilla; a cancel
    /// skips finalization and its draws, the mob still spawning; `spawn_cancelled` adds no mob.
    #[test]
    #[ignore = "daily"]
    fn finalize_spawn_cancels_pin_the_draws_and_the_outcome() {
        with_game(|game| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .cloned()
                .unwrap();
            let run = |game: &mut Game<'_>, answer: Option<FinalizeAnswer>| {
                game.world.random.set_seed(5);
                let mut mob = Mob::new(1, kind.clone(), Vec3::new(8.5, 64.0, 8.5), 0.0);
                let go = |game: &mut Game<'_>, mob: &mut Mob| {
                    game.finalize_with(mob, Reason::Natural, None)
                };
                let outcome = match answer {
                    None => go(game, &mut mob),
                    Some(a) => mod_platform::testing::with_mods(
                        vec![mod_api::ModEntry::new("finalize", Box::new(FinalizeMod(a)))].into(),
                        || go(game, &mut mob),
                    ),
                };
                let tag = match outcome {
                    Finalized::Done => "done",
                    Finalized::Skipped => "skipped",
                    Finalized::Cancelled => "cancelled",
                };
                (
                    tag,
                    game.world.random.next_int(),
                    mob.random.clone().next_int(),
                )
            };
            let none = run(game, None);
            assert_eq!(none.0, "done");
            assert_eq!(run(game, Some(FinalizeAnswer::Pass)), none, "pass-through");
            let fresh = LegacyRandom::new(5).next_int();
            let skipped = run(game, Some(FinalizeAnswer::SkipFinalize));
            assert_eq!(skipped.0, "skipped");
            assert_eq!(skipped.1, fresh, "a skipped finalization draws nothing");
            let stopped = run(game, Some(FinalizeAnswer::StopSpawn));
            assert_eq!(stopped.0, "cancelled");
            assert_eq!(stopped.1, fresh, "a stopped spawn draws nothing");
        });
    }

    /// Counts the `finalize_spawn` events it hears.
    struct CountFinalize(std::sync::Arc<std::sync::atomic::AtomicUsize>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for CountFinalize {
        fn finalize_spawn(
            &self,
            _: &dyn mod_api::Host,
            _: &mut mod_api::FinalizeSpawnEvent<'_>,
        ) -> mod_api::Flow {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            mod_api::Flow::Continue
        }
    }

    /// A site vanilla makes without `finalizeSpawn` (an infested block's silverfish) is not
    /// told; one it finalizes is.
    #[test]
    #[ignore = "daily"]
    fn finalize_spawn_is_told_only_where_vanilla_finalizes() {
        use super::super::creatures::SpawnSite;
        let heard = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mods = vec![mod_api::ModEntry::new(
            "count-finalize",
            Box::new(CountFinalize(heard.clone())),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            with_game(|game| {
                let at = [8.5, 64.0, 8.5];
                let count = || heard.load(std::sync::atomic::Ordering::Relaxed);
                assert!(
                    game.spawn_mob("minecraft:silverfish", at, false, SpawnSite::Plain)
                        .is_some()
                );
                assert_eq!(count(), 0, "a plain site is not told");
                assert!(
                    game.spawn_mob(
                        "minecraft:silverfish",
                        at,
                        false,
                        SpawnSite::Finalizing(Reason::Spawner)
                    )
                    .is_some()
                );
                assert_eq!(count(), 1, "a finalizing site is told once");
            });
        });
    }

    /// Records the kind and reason of every `finalize_spawn` event.
    struct RecordFinalize(std::sync::Arc<std::sync::Mutex<Vec<(String, mod_api::SpawnReason)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for RecordFinalize {
        fn finalize_spawn(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::FinalizeSpawnEvent<'_>,
        ) -> mod_api::Flow {
            self.0
                .lock()
                .unwrap()
                .push((event.kind.to_owned(), event.reason));
            mod_api::Flow::Continue
        }
    }

    /// `ZombieHorse.finalizeSpawn` finalizes its rider with the horse's own
    /// `spawnReason`, a baby zombie's chicken with `JOCKEY`.
    #[test]
    #[ignore = "daily"]
    fn jockeys_finalize_with_the_parents_reason() {
        use super::super::creatures::SpawnSite;
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mods = vec![mod_api::ModEntry::new(
            "record-finalize",
            Box::new(RecordFinalize(heard.clone())),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            with_game(|game| {
                game.ui.difficulty = 2;
                let at = [8.5, 64.0, 8.5];
                game.spawn_mob(
                    "minecraft:zombie_horse",
                    at,
                    false,
                    SpawnSite::Finalizing(Reason::Natural),
                )
                .unwrap();
                let heard = heard.lock().unwrap();
                let natural = Reason::Natural;
                assert_eq!(
                    *heard,
                    [
                        ("minecraft:zombie_horse".to_owned(), natural),
                        ("minecraft:zombie".to_owned(), natural)
                    ]
                );
            });
        });
    }

    /// Answers every `mob_despawn` event with the value in its cell and counts them.
    struct Despawns(
        std::sync::Arc<std::sync::Mutex<mod_api::Despawn>>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    );
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Despawns {
        fn mob_despawn(&self, _: &dyn mod_api::Host, event: &mut mod_api::MobDespawnEvent<'_>) {
            self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            *event.result = *self.0.lock().unwrap();
        }
    }

    /// `MobDespawnEvent` wraps the whole of `Mob.checkDespawn`: `Default` and no
    /// listener leave vanilla's checks and their `nextInt(800)` draw as they
    /// are, `Deny` keeps a peaceful-mode zombie and draws nothing, `Allow`
    /// discards it in normal and draws nothing. The mob's own random is the
    /// real draw source (a `LegacyRandom`), compared with an untouched copy.
    /// A mob in an unloaded chunk is never asked.
    #[test]
    #[ignore = "daily"]
    fn mob_despawn_answers_override_vanilla_and_default_passes_through() {
        use mod_api::Despawn::{Allow, Default as Vanilla, Deny};
        use std::sync::atomic::Ordering::Relaxed;
        let answer = Arc::new(std::sync::Mutex::new(Vanilla));
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mods = vec![mod_api::ModEntry::new(
            "despawns",
            Box::new(Despawns(answer.clone(), asked.clone())),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            with_game(|game| {
                let id = game
                    .spawn_mob(
                        "minecraft:zombie",
                        [8.5, 64.0, 8.5],
                        false,
                        super::super::creatures::SpawnSite::Plain,
                    )
                    .unwrap();
                // Asks the hook, then runs `despawn_check` for an idle zombie 40
                // blocks from the player. Returns whether it stayed and whether
                // its random is where an untouched copy of it is.
                let ask = |game: &mut super::Game<'_>, said, peaceful: bool| {
                    *answer.lock().unwrap() = said;
                    let mut mob = game.mobs.iter().find(|m| m.id == id).unwrap().clone();
                    mob.ai.no_action_time = 601;
                    let mut untouched = mob.random.clone();
                    let handle = mod_api::MobRef::new(mod_api::EntityRef::new(
                        game.native_lifecycle.epoch().unwrap(),
                        id,
                    ));
                    let pos = [mob.position.x, mob.position.y, mob.position.z];
                    crate::game::native_hooks::NativeHookHost { host: game }.native_mob_despawn(
                        "minecraft:overworld",
                        handle,
                        &mob.kind.id,
                        pos,
                        &mut mob.despawn,
                    );
                    let mut world = game.mob_world_base(&[]);
                    world.difficulty.effective = if peaceful { 0.0 } else { 2.0 };
                    let mut player = mob.position;
                    player.x += 40.0;
                    world.nearest_player = Some(player);
                    let kept = horizon_client::mobs::ai::despawn_check(
                        &mut mob,
                        &world,
                        world.nearest_player,
                        world.difficulty.effective == 0.0,
                    );
                    let untouched_random =
                        mob.random.next_int_bound(1 << 30) == untouched.next_int_bound(1 << 30);
                    (kept, untouched_random)
                };
                assert!(!ask(game, Vanilla, true).0, "Default: peaceful discards it");
                assert_eq!(
                    ask(game, Deny, true),
                    (true, true),
                    "Deny keeps it, no draw"
                );
                assert_eq!(
                    ask(game, Allow, false),
                    (false, true),
                    "Allow discards it, no draw"
                );
                assert!(
                    !ask(game, Vanilla, false).1,
                    "Default rolls vanilla's nextInt(800)"
                );
                assert_eq!(asked.load(Relaxed), 4);
                // No chunk is loaded here, so the mob loop skips the mob before
                // the hook: an unloaded mob is never asked.
                *answer.lock().unwrap() = Deny;
                game.tick_creatures().unwrap();
                assert_eq!(asked.load(Relaxed), 4, "an unloaded mob is not asked");
            });
        });
    }

    /// With no mod listening, `Mob.despawn` stays `Default` and vanilla's checks
    /// and draws run as before.
    #[test]
    #[ignore = "daily"]
    fn mob_despawn_with_no_listener_draws_as_vanilla() {
        with_game(|game| {
            let id = game
                .spawn_mob(
                    "minecraft:zombie",
                    [8.5, 64.0, 8.5],
                    false,
                    super::super::creatures::SpawnSite::Plain,
                )
                .unwrap();
            let mut mob = game.mobs.iter().find(|m| m.id == id).unwrap().clone();
            mob.ai.no_action_time = 601;
            let mut untouched = mob.random.clone();
            let mut world = game.mob_world_base(&[]);
            world.difficulty.effective = 2.0;
            let mut player = mob.position;
            player.x += 40.0;
            world.nearest_player = Some(player);
            horizon_client::mobs::ai::despawn_check(
                &mut mob,
                &world,
                world.nearest_player,
                world.difficulty.effective == 0.0,
            );
            assert_eq!(mob.despawn, mod_api::Despawn::Default);
            assert_ne!(
                mob.random.next_int_bound(1 << 30),
                untouched.next_int_bound(1 << 30),
                "vanilla's nextInt(800) is drawn"
            );
        });
    }

    /// Answers the group size limit of a type, reading the mob it is lent.
    struct ZombieClusters;
    #[mod_api::horizon_part]
    impl mod_api::EntityPart for ZombieClusters {
        fn spawn_cluster_size(
            &self,
            host: &dyn mod_api::Host,
            mob: mod_api::UnspawnedMobRef,
            reason: mod_api::SpawnReason,
            _: Option<mod_api::SpawnSource>,
            vanilla: u32,
        ) -> Option<u32> {
            assert_eq!(mob.kind(host).unwrap().to_string(), "minecraft:zombie");
            Some(if reason == mod_api::SpawnReason::Natural {
                vanilla * 2
            } else {
                1
            })
        }
    }
    /// A second part on the same type: asked only when the first does not answer.
    struct LaterClusters;
    #[mod_api::horizon_part]
    impl mod_api::EntityPart for LaterClusters {
        fn spawn_cluster_size(
            &self,
            _: &dyn mod_api::Host,
            _: mod_api::UnspawnedMobRef,
            _: mod_api::SpawnReason,
            _: Option<mod_api::SpawnSource>,
            _: u32,
        ) -> Option<u32> {
            Some(9)
        }
    }
    /// A part that leaves the limit to vanilla.
    struct SilentClusters;
    #[mod_api::horizon_part]
    impl mod_api::EntityPart for SilentClusters {}
    struct ClusterMod;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ClusterMod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.entity_part("minecraft:zombie", ZombieClusters);
            r.entity_part("minecraft:zombie", LaterClusters);
            r.entity_part("minecraft:skeleton", SilentClusters);
        }
    }

    /// The parts of the new mob's type answer the group size limit: a part's answer replaces
    /// vanilla's for its type and reason (the first part to answer wins), a part that does not
    /// answer, and a type with no part, leave it to vanilla.
    #[test]
    #[ignore = "daily"]
    fn entity_parts_answer_the_spawn_cluster_size() {
        use super::super::native_entity_refs::tests::run_fresh_cases;
        if run_fresh_cases(
            "game::natural_spawning::tests::entity_parts_answer_the_spawn_cluster_size",
            "HORIZON_SPAWN_CLUSTER_CHILD",
            &["valid"],
        ) {
            return;
        }
        let entries = vec![mod_api::ModEntry::new("clusters", Box::new(ClusterMod))];
        mod_platform::__private::install(entries.into());
        crate::game::api_values::install_parts(&[mod_api::ModEntry::new(
            "clusters",
            Box::new(ClusterMod),
        )])
        .unwrap();
        with_game(|game| {
            game.resolve_parts().unwrap();
            let mob = |id: &str| {
                let kind = game.res.mob_types().get(id).unwrap().clone();
                Mob::new(1, kind, Vec3::ZERO, 0.0)
            };
            let ask = |id: &str, reason| game.spawn_cluster_size(&mut mob(id), reason, None, 4);
            assert_eq!(
                ask("minecraft:zombie", mod_api::SpawnReason::Natural),
                Some(8)
            );
            assert_eq!(
                ask("minecraft:zombie", mod_api::SpawnReason::Spawner),
                Some(1)
            );
            assert_eq!(
                ask("minecraft:skeleton", mod_api::SpawnReason::Natural),
                None
            );
            assert_eq!(ask("minecraft:cow", mod_api::SpawnReason::Natural), None);
        });
    }

    /// `ServerLevel.tick` ticks the raids before the chunk source spawns
    /// (`raids.tick`, then `getChunkSource().tick`): a wave that lands in a
    /// tick joins before that tick's natural and custom spawns, with the
    /// lower entity ids. The phases name themselves in the spans they run in.
    #[test]
    #[ignore = "daily"]
    fn raids_tick_before_natural_and_custom_spawning() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        horizon_client::spans::record_here(true);
        let _ = horizon_client::spans::take_raw();
        game.tick_spawners();
        let raw = horizon_client::spans::take_raw();
        horizon_client::spans::record_here(false);
        let phases: Vec<&str> = raw
            .iter()
            .map(|s| s.name)
            .filter(|name| name.starts_with("spawn_"))
            .collect();
        assert_eq!(
            phases,
            ["spawn_raids", "spawn_natural", "spawn_custom"],
            "ServerLevel.tick ticks the raids before the chunk source's spawns"
        );
    }

    /// `NaturalLevel::spawn_hooks` only gates `potential_spawns`: loading a mod with unrelated
    /// hooks or other spawn hooks keeps the zero-allocation `mobs_at` fast path enabled.
    #[test]
    fn spawn_hooks_only_enables_potential_spawns_listeners() {
        struct UnrelatedMod;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for UnrelatedMod {
            fn entity_join_level(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::EntityJoinLevelEvent<'_>,
            ) -> mod_api::Flow {
                mod_api::Flow::Continue
            }
        }
        struct PlacementOnly;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for PlacementOnly {
            fn mob_spawn_placement_check(
                &self,
                _: &dyn mod_api::Host,
                _: &mut mod_api::MobSpawnPlacementCheckEvent<'_>,
            ) {
            }
        }
        struct PositionOnly;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for PositionOnly {
            fn mob_spawn_position_check(
                &self,
                _: &dyn mod_api::Host,
                _: &mut mod_api::MobSpawnPositionCheckEvent<'_>,
            ) {
            }
        }

        assert!(!potential_spawns_hooked());
        assert!(!NoGame.spawn_hooks());

        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("unrelated", Box::new(UnrelatedMod))].into(),
            || assert!(!potential_spawns_hooked()),
        );
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("placement", Box::new(PlacementOnly))].into(),
            || assert!(!potential_spawns_hooked()),
        );
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("position", Box::new(PositionOnly))].into(),
            || assert!(!potential_spawns_hooked()),
        );
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "finalize",
                Box::new(FinalizeMod(FinalizeAnswer::Pass)),
            )]
            .into(),
            || assert!(!potential_spawns_hooked()),
        );
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "potential",
                Box::new(SulfurCubesOnly),
            )]
            .into(),
            || {
                assert!(potential_spawns_hooked());
                assert!(!NoGame.spawn_hooks());
            },
        );
    }
}
