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
fn direct_block_biome(
    chunk: &Chunk,
    shape: horizon_client::chunk::LevelShape,
    x: i32,
    y: i32,
    z: i32,
) -> Option<u16> {
    let at_y = y.clamp(shape.min_y, shape.max_y() - 1);
    chunk
        .block_biomes_at_y(at_y)
        .then(|| chunk.biome(x, at_y, z))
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
        let shape = self.w.world.shape;
        let chunk = self.chunk_at(x >> 4, z >> 4)?;
        if let Some(biome) = direct_block_biome(chunk, shape, x, y, z) {
            return Some(biome);
        }
        if BiomeZoom::stays_in_column(pos)
            && let Some(biome) = chunk.uniform_zoomed_biome_y(y, shape.min_y, shape.max_y() - 1)
        {
            return Some(biome);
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

#[cfg(test)]
mod level_view_tests {
    use super::direct_block_biome;
    use horizon_client::chunk::{Chunk, ColumnLayout, LevelShape};

    #[test]
    fn block_biome_sections_return_the_blocks_biome_clamped_to_dimension_bounds() {
        let shape = LevelShape::new(0, 32, 32, true, false).unwrap();
        let mut block = Chunk::with_layout(0, 0, ColumnLayout::new(-16, 48).unwrap());
        // Padding below min_y gets biome 9; valid dimension bottom gets biome 2 except (1, 0, 1) = 7.
        for y in -16..0 {
            block.set_biome_block(1, y, 1, 9);
        }
        for y in 0..32 {
            for z in 0..16 {
                for x in 0..16 {
                    block.set_biome_block(x, y, z, 2);
                }
            }
        }
        block.set_biome_block(1, 0, 1, 7);
        assert_eq!(direct_block_biome(&block, shape, 1, 0, 1), Some(7));
        assert_eq!(direct_block_biome(&block, shape, 0, 0, 0), Some(2));
        // Below min_y clamps to the dimension floor (0), not storage padding (-16).
        assert_eq!(direct_block_biome(&block, shape, 1, -5, 1), Some(7));
        assert_eq!(direct_block_biome(&block, shape, 1, 40, 1), Some(2));

        let quart = Chunk::with_layout(0, 0, ColumnLayout::new(0, 32).unwrap());
        assert_eq!(direct_block_biome(&quart, shape, 1, 0, 1), None);
    }
}
