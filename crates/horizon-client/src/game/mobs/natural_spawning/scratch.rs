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
