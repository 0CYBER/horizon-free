//! A new world's spawn and its first player's position: MinecraftServer.
//! setInitialSpawn walks a chunk spiral around NoiseBasedChunkGenerator.
//! getOrigin, then PlayerSpawnFinder.findSpawn picks a free column around
//! the world spawn within the respawn radius.
use super::{Game, respawn_anchor::RespawnConfig};
use horizon_client::{
    Result,
    assets::Properties,
    collisions::{SceneCollisions, no_collision_or_liquid},
    world::World,
    world_spawn::{
        PlayerSpawnFinder, SpawnCandidate, SpawnLevel, level_respawn_pos, spawn_pos_in_chunk,
    },
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    nbt::Tag,
    position::{BlockPos, ChunkPos},
    random::RandomSource,
};
use horizon_world::{
    block_collision::BlockCollisionRegistry, collision_context::CollisionContext,
    heightmap::HeightmapType, level::flags::UPDATE_CLIENTS, registry::BlockStateId,
    worldgen::terrain::TerrainBlockStates,
};

/// The chunk a spawn search stopped at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SpawnWait {
    /// It is still loading: the caller keeps it asked for and searches on later.
    Loading((i32, i32)),
    /// Its generation failed, and it is the last place the search has.
    Failed((i32, i32)),
}

/// What a player is told whose place is in a chunk that cannot be generated.
pub(super) fn failed_spawn_chunk((x, z): (i32, i32)) -> horizon_client::text::Text {
    let key = "horizon.spawn.chunk_failed";
    let at = [x, z].map(|v| horizon_client::text::Text::literal(v.to_string()));
    horizon_client::text::Text::translate_with_fallback(key, &horizon_client::lang::get(key), &at)
}

/// A player's place is in a chunk that cannot be generated.
#[derive(Debug)]
pub(super) struct SpawnChunkFailed(pub(super) (i32, i32));
impl std::fmt::Display for SpawnChunkFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&failed_spawn_chunk(self.0).plain())
    }
}
impl std::error::Error for SpawnChunkFailed {}

/// A join keeps either the finder to retry or the place to wait for.
/// Only a new player needs their position and facing set after that wait.
pub(super) enum JoinSpawn {
    Searching(Option<PlayerSpawnFinder>),
    /// The place found, and the finder to search on with if its ground turns out bad.
    New([f64; 3], Option<PlayerSpawnFinder>),
    Returning([f64; 3]),
}

impl JoinSpawn {
    /// Restore the search from the game's pending join storage.
    pub(super) fn resume(
        finder: Option<PlayerSpawnFinder>,
        chosen: Option<[f64; 3]>,
        returning: bool,
    ) -> Self {
        match chosen {
            None => Self::Searching(finder),
            Some(feet) if returning => Self::Returning(feet),
            Some(feet) => Self::New(feet, finder),
        }
    }

    /// `PrepareSpawnTask` waits for a candidate's chunk, then keeps the whole
    /// area loading around the chosen place, including a saved position. A new player's search goes
    /// on when that area shows their ground cannot be drawn. `Err` is the
    /// place's own chunk when that failed to generate; others that fail stay out of the area.
    pub(super) fn ready(
        &mut self,
        game: &mut Game<'_>,
        spawn: [f64; 3],
    ) -> std::result::Result<Option<[f64; 3]>, (i32, i32)> {
        // The pending search belongs to the Overworld across level swaps.
        if game.dim != super::Dim::Overworld {
            return Ok(None);
        }
        loop {
            let feet = match self {
                Self::Searching(finder) => match game.server_player_spawn(spawn, finder) {
                    Ok(feet) => {
                        *self = Self::New(feet, finder.take());
                        feet
                    }
                    Err(SpawnWait::Loading(chunk)) => {
                        game.spawn_wait.push((super::Dim::Overworld, chunk));
                        return Ok(None);
                    }
                    Err(SpawnWait::Failed(chunk)) => return Err(chunk),
                },
                Self::New(feet, _) | Self::Returning(feet) => *feet,
            };
            let [x, y, z] = feet.map(|v| v.floor() as i32);
            let own = (x >> 4, z >> 4);
            let fails = game.spawn_chunk_fails(own);
            let area = game.spawn_area_to_load(feet);
            if !fails && !area.is_empty() {
                (game.spawn_wait).extend(area.into_iter().map(|c| (super::Dim::Overworld, c)));
                return Ok(None);
            }
            // A failure can show only now that the area has loaded.
            if let Self::New(_, finder) = self
                && !game.spawn_ground_shows(own)
                && let Some(mut finder) = finder.take()
            {
                if !fails {
                    finder.beside_failure.get_or_insert([x, y, z]);
                }
                *self = Self::Searching(Some(finder));
                continue;
            }
            return if fails { Err(own) } else { Ok(Some(feet)) };
        }
    }

    pub(super) fn defer(
        self,
        game: &mut Game<'_>,
        conn: u32,
        entities: Vec<horizon_client::lan::entity::EntityState>,
        spawn: [f64; 3],
        renamed: Option<String>,
    ) {
        let (finder, chosen, returning) = match self {
            Self::Searching(finder) => (finder, None, false),
            Self::New(feet, finder) => (finder, Some(feet), false),
            Self::Returning(feet) => (None, Some(feet), true),
        };
        game.pending_spawns
            .push((conn, finder, entities, spawn, renamed, chosen, returning));
    }
}

pub(super) fn spawn_area(feet: [f64; 3]) -> impl Iterator<Item = (i32, i32)> + Clone {
    let (cx, cz) = ((feet[0].floor() as i32) >> 4, (feet[2].floor() as i32) >> 4);
    (-3..=3).flat_map(move |dz| (-3..=3).map(move |dx| (cx + dx, cz + dz)))
}

/// The loaded world as the spawn searches query it.
struct Columns<'a, 'r> {
    world: &'a World,
    properties: &'a Properties,
    binding: &'r BlockCollisionRegistry,
    has_ceiling: bool,
    /// `ChunkGenerator.getSpawnHeight` (64 for the vanilla generators).
    spawn_height: i32,
}
impl SpawnLevel for Columns<'_, '_> {
    fn min_y(&self) -> i32 {
        self.world.bottom_y()
    }
    fn height(&self, kind: HeightmapType, x: i32, z: i32) -> i32 {
        (self.world.bottom_y()..self.world.top_y())
            .rev()
            .find(|&y| kind.is_opaque(self.properties.heightmap_state(self.world.block(x, y, z))))
            .map_or(self.world.bottom_y(), |y| y + 1)
    }
    fn has_fluid(&self, x: i32, y: i32, z: i32) -> bool {
        use horizon_world::heightmap::HeightmapState;
        self.properties
            .heightmap_state(self.world.block(x, y, z))
            .has_fluid()
    }
    fn top_face_full(&self, x: i32, y: i32, z: i32) -> bool {
        let mut scene = SceneCollisions {
            world: self.world,
            binding: self.binding,
            subject: None,
        };
        let state = self.world.block(x, y, z);
        let Ok(shape) = self.binding.collision_shape_with_context(
            &mut scene,
            state,
            BlockPos::new(x, y, z),
            &CollisionContext::empty(false),
        ) else {
            return false;
        };
        horizon_gameplay::initial_spawn::full_support(&shape)
    }
    fn has_ceiling(&self) -> bool {
        self.has_ceiling
    }
    fn spawn_height(&self) -> i32 {
        self.spawn_height
    }
}

/// A preset can move the first chunk of the search, never the final player
/// position. The preset id and its edited stem come from the same saved world.
fn preset_spawn_chunk(
    settings: &Tag,
    seed: i64,
    border: &horizon_client::worldborder::WorldBorder,
) -> Option<ChunkPos> {
    let Tag::String(preset) = settings.get("horizon:world_preset")? else {
        return None;
    };
    let provider = mod_api::__private::preset_spawn_center(&preset.to_string().ok()?)?;
    let Tag::Compound(stem) = settings.get("dimensions")?.get("minecraft:overworld")? else {
        return None;
    };
    let [x, z] = provider.center(seed, stem)?;
    border
        .contains(f64::from(x) + 0.5, f64::from(z) + 0.5)
        .then(|| BlockPos::new(x, 0, z).chunk())
}

/// The Horizon-only initial spawn search center of `horizon-extras` builds:
/// its chunk, when the saved center is inside the world border. Without the
/// feature there is no center, so a plain build keeps the vanilla origin.
#[cfg(feature = "horizon-extras")]
fn extras_spawn_chunk(
    settings: &Tag,
    border: &horizon_client::worldborder::WorldBorder,
) -> Option<ChunkPos> {
    let [x, z] = horizon_client::save::initial_spawn_search_center_in(settings)?;
    border
        .contains(f64::from(x) + 0.5, f64::from(z) + 0.5)
        .then(|| BlockPos::new(x, 0, z).chunk())
}

/// The plain-build counterpart of `extras_spawn_chunk`: never a center.
#[cfg(not(feature = "horizon-extras"))]
fn extras_spawn_chunk(
    _settings: &Tag,
    _border: &horizon_client::worldborder::WorldBorder,
) -> Option<ChunkPos> {
    None
}

impl Game<'_> {
    /// The world spawn's level (`level.dat` `spawn.dimension`): where a player
    /// without a point of its own comes back (`MinecraftServer.findRespawnDimension`).
    pub(super) fn world_spawn_dimension(&self) -> super::Dim {
        super::Dim::from_id(self.level.spawn_dimension())
    }
    /// `Level.getWorldBorderAdjustedRespawnData`: a world spawn outside the
    /// border moves to the border's centre column, at its motion-blocking
    /// height (where `PlayerSpawnFinder.fixupSpawnHeight` starts); the level
    /// and the angle stay. The border and the column read are the level in
    /// place's, so another level's spawn is used as it is stored.
    pub(super) fn border_adjusted_world_spawn(&self) -> Option<[i32; 3]> {
        let pos = self.level.world_spawn?;
        if self.world_spawn_dimension() != self.dim
            || self.border.contains(f64::from(pos[0]), f64::from(pos[2]))
        {
            return Some(pos);
        }
        let [cx, cz] = self.border.center();
        let (x, z) = (cx.floor() as i32, cz.floor() as i32);
        let y = self
            .spawn_columns()
            .height(HeightmapType::MotionBlocking, x, z);
        Some([x, y, z])
    }
    fn spawn_columns(&self) -> Columns<'_, '_> {
        Columns {
            world: &self.world,
            properties: &self.pack.assets.properties,
            binding: self.collision,
            // A ceiling starts the search at the generator's spawn height.
            has_ceiling: self.level_shapes.get(self.dim.id()).has_ceiling,
            spawn_height: if self.dim == super::Dim::Overworld {
                self.spawn_origin.map_or(64, |(_, height)| height)
            } else {
                64
            },
        }
    }
    /// ChunkGenerator.getOrigin and getSpawnHeight of the overworld.
    fn spawn_origin(&self) -> Result<((i32, i32), i32)> {
        let settings = self
            .level
            .world_gen_settings
            .clone()
            .or_else(|| horizon_client::save::world_gen_settings(&self.world_root));
        let flat = settings.as_ref().and_then(|s| {
            horizon_client::flatgen::FlatTerrain::from_settings(
                s,
                &self.pack.assets.registry,
                world_biomes!(self),
                self.level_shapes.overworld,
            )
        });
        // The Horizon-only center (behind `horizon-extras`) moves only the
        // origin chunk; it takes precedence over the flat and preset
        // origins, but a flat world's spawn height is preserved. Without
        // the feature the key is ignored, exactly as absent.
        if let Some(chunk) = settings
            .as_ref()
            .and_then(|s| extras_spawn_chunk(s, &self.border))
        {
            let height = flat.as_ref().map_or(64, |flat| flat.spawn_height());
            return Ok(((chunk.x, chunk.z), height));
        }
        if let Some(flat) = flat {
            return Ok(((0, 0), flat.spawn_height()));
        }
        if self.options.test_terrain {
            return Ok(((0, 0), 64));
        }
        let origin = match settings
            .as_ref()
            .and_then(|s| preset_spawn_chunk(s, self.level.seed, &self.border))
        {
            Some(chunk) => chunk,
            None => match self.end.locator() {
                Some(terrain) => terrain.origin()?,
                None => ChunkPos::new(0, 0),
            },
        };
        Ok(((origin.x, origin.z), 64))
    }
    /// MinecraftServer.setInitialSpawn: the first chunk of the spiral with a
    /// valid respawn column gives the world spawn, else the origin chunk's
    /// centre at the spawn height. None while a chunk to test is loading; one that failed to
    /// generate is passed over, as one without a valid column is, and one right beside such a
    /// chunk is taken only when no other is valid.
    pub(super) fn find_world_spawn(&mut self) -> Result<Option<[i32; 3]>> {
        if !self.spawn_hook_fired {
            self.spawn_hook_fired = true;
            let mut position = self.level.world_spawn.unwrap_or([0, 0, 0]);
            let mut rotation = self.level.world_spawn_angle;
            let mut cancel = false;
            self.native_create_spawn_position(&mut position, &mut rotation, &mut cancel);
            if cancel {
                self.spawn_hook_cancelled = true;
                self.level.world_spawn = Some(position);
                self.level.world_spawn_angle = rotation;
                return Ok(Some(position));
            }
        }
        let ((ox, oz), height) = match self.spawn_origin {
            Some(origin) => origin,
            None => *self.spawn_origin.insert(self.spawn_origin()?),
        };
        while let Some((dx, dz)) = self.spawn_spiral.current() {
            if self.spawn_spiral.tested() {
                let (cx, cz) = (ox + dx, oz + dz);
                if self.streaming.never_ready(&self.world, cx, cz) {
                    log::warn!(
                        "Horizon: chunk ({cx}, {cz}) did not generate; the world spawn is searched past it"
                    );
                    self.spawn_spiral.advance();
                    continue;
                }
                if self.is_dedicated_server() {
                    // getChunk(FULL) of the tested chunk alone: its 3x3 is decorated.
                    if !self.world.chunks.contains_key(&(cx, cz)) {
                        let area = [((cx, cz), -1)];
                        if !self.streaming.extra.contains(&area[0]) {
                            self.streaming.extra.push(area[0]);
                            self.streaming.rank_full_task(cx, cz);
                        }
                        return Ok(None);
                    }
                } else if !self.streaming.is_lit(cx, cz) {
                    self.streaming.center = (cx, cz);
                    return Ok(None);
                }
                if let Some(pos) = spawn_pos_in_chunk(&self.spawn_columns(), cx, cz) {
                    if self.spawn_ground_shows((cx, cz)) {
                        return Ok(Some(pos));
                    }
                    self.spawn_beside_failure.get_or_insert(pos);
                }
            }
            self.spawn_spiral.advance();
        }
        let origin = [ox * 16 + 8, height, oz * 16 + 8];
        Ok(Some(self.spawn_beside_failure.unwrap_or(origin)))
    }
    /// The chunk `find_world_spawn` waits for while a reset's spawn search runs, as an area to keep loading: the
    /// search walks outward from the origin and the players' own chunks do not reach it.
    pub(super) fn world_spawn_search_area(&self) -> Option<((i32, i32), i32)> {
        if !self.world_spawn_pending || self.dim != super::Dim::Overworld {
            return None;
        }
        let ((ox, oz), _) = self.spawn_origin?;
        let (dx, dz) = self.spawn_spiral.current()?;
        Some(((ox + dx, oz + dz), -1))
    }
    /// The world spawn a reset of the vanilla levels cleared, found again once the Overworld's chunks around the
    /// search origin are there: the Overworld's turn in the server tick calls this until it has the spawn.
    pub(super) fn find_pending_world_spawn(&mut self) -> Result<()> {
        if !self.world_spawn_pending {
            return Ok(());
        }
        let Some([x, y, z]) = self.find_world_spawn()? else {
            return Ok(());
        };
        self.level.spawn = Some([f64::from(x), f64::from(y), f64::from(z)]);
        self.level.world_spawn = Some([x, y, z]);
        self.spawn = Some(horizon_core::geometry::Vec3::new(
            f64::from(x) + 0.5,
            f64::from(y),
            f64::from(z) + 0.5,
        ));
        self.streaming.extra.clear();
        self.world_spawn_pending = false;
        // Players already placed hold the spawn from before the reset.
        self.lan_broadcast_world_spawn();
        Ok(())
    }
    /// MinecraftServer.setInitialSpawn's bonus chest: BonusChestFeature.place
    /// in the spawn chunk, a chest with the spawn bonus loot and a torch on
    /// each side that can hold one, on the first free column of a shuffled
    /// walk over the chunk. Skipped while the chunk is not loaded (on a
    /// dedicated server: not resident, its light may still be coming).
    pub(in crate::game) fn place_bonus_chest(&mut self, origin: [i32; 3]) -> Result<()> {
        use horizon_client::containers::BlockEntity;
        let (cx, cz) = (origin[0] >> 4, origin[2] >> 4);
        let loaded = if self.is_dedicated_server() {
            self.world.chunks.contains_key(&(cx, cz))
        } else {
            self.streaming.is_lit(cx, cz)
        };
        if !loaded {
            return Ok(());
        }
        // `MinecraftServer.setInitialSpawn`: the bonus-chest feature out of
        // the `CONFIGURED_FEATURE` registry, placed at the spawn — the
        // vanilla `bonus_chest` unless a data pack replaced it, in which
        // case the replacement is what places.
        let at = BlockPos::new(origin[0], origin[1], origin[2]);
        if let Some((_, entities)) = self.with_level(|b, level, ticks| {
            b.place_feature(level, ticks, "minecraft:bonus_chest", at)
        }) {
            // `level.addFreshEntity` in the feature, as `/place feature` hears.
            for entity in entities {
                self.spawn_entity_from_nbt(Tag::Compound(entity));
            }
            self.process_level_events()?;
            return Ok(());
        }
        // No feature to place (no worldgen bundle here, or the entry does
        // not decode): the vanilla feature's own placement below.
        let registry = &self.pack.assets.registry;
        let (Some(chest), Some(torch)) = (
            registry.default_state("minecraft:chest"),
            registry.default_state("minecraft:torch"),
        ) else {
            return Ok(());
        };
        // `level.getRandom()`. Util.toShuffledList of the chunk's x and z.
        let random = &mut self.world.random;
        let mut shuffled = |min: i32| -> [i32; 16] {
            let mut values: [i32; 16] = std::array::from_fn(|i| min + i as i32);
            for end in (2..=16usize).rev() {
                let other = random.next_int_bound(end as i32).unwrap_or(0) as usize;
                values.swap(end - 1, other);
            }
            values
        };
        let (xs, zs) = (shuffled(cx * 16), shuffled(cz * 16));
        for x in xs {
            for z in zs {
                let y = self
                    .spawn_columns()
                    .height(HeightmapType::MotionBlockingNoLeaves, x, z);
                if self.world.block(x, y, z) != self.world.air && !self.collision_empty([x, y, z]) {
                    continue;
                }
                self.set_block_clients([x, y, z], chest)?;
                let seed = self.world.random.next_long();
                self.world
                    .block_entities
                    .insert((x, y, z), BlockEntity::Chest(Vec::new()));
                self.load_block_entity_nbt(
                    [x, y, z],
                    &format!(
                        "{{LootTable:\"minecraft:chests/spawn_bonus_chest\",LootTableSeed:{seed}L}}"
                    ),
                );
                for [dx, dz] in [[0, -1], [1, 0], [0, 1], [-1, 0]] {
                    let at = [x + dx, y, z + dz];
                    let survives = self.with_level(|b, level, ticks| {
                        b.can_survive(level, ticks, BlockPos::new(at[0], at[1], at[2]), torch)
                    });
                    if survives {
                        self.set_block_clients(at, torch)?;
                    }
                }
                return Ok(());
            }
        }
        Ok(())
    }
    /// `Level.setBlock(pos, state, UPDATE_CLIENTS)`: no neighbour updates.
    fn set_block_clients(&mut self, pos: [i32; 3], state: BlockStateId) -> Result<()> {
        self.with_level(|b, level, ticks| {
            b.set_block(
                level,
                ticks,
                BlockPos::new(pos[0], pos[1], pos[2]),
                state,
                UPDATE_CLIENTS,
            );
        });
        self.process_level_events()
    }
    /// The block at `pos` has no collision shape.
    pub(super) fn collision_empty(&self, pos: [i32; 3]) -> bool {
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        self.collision
            .collision_shape_with_context(
                &mut scene,
                self.world.block(pos[0], pos[1], pos[2]),
                BlockPos::new(pos[0], pos[1], pos[2]),
                &CollisionContext::empty(false),
            )
            .is_ok_and(|shape| shape.is_empty())
    }
    /// PlayerSpawnFinder.findSpawn around the world spawn, as far as the loaded
    /// chunks allow: the feet of the first free column within the respawn
    /// radius, else the suggestion's own column. The finder waits in `state`
    /// (None to begin); Err gives the chunk of the candidate being waited for,
    /// which the caller must have loaded (the finder tries at most 1024
    /// columns). Columns in a chunk that failed to generate are passed over, and only
    /// a suggestion in such a chunk is an error. One right beside such a chunk is taken only when
    /// no other is free. `state` keeps the finder of a column found, to search on from there.
    pub(super) fn search_spawn(
        &mut self,
        suggestion: [i32; 3],
        state: &mut Option<PlayerSpawnFinder>,
    ) -> std::result::Result<Vec3, SpawnWait> {
        let mut finder = state
            .take()
            .unwrap_or_else(|| self.spawn_finder(suggestion));
        let suggestion = finder.suggestion;
        loop {
            // Another game may have looked through the last columns (`serve_waiting_joins`).
            let given = finder.next_candidate();
            let candidate = given.unwrap_or(SpawnCandidate::Suggestion);
            if candidate == SpawnCandidate::Suggestion
                && let Some(pos) = finder.beside_failure
            {
                return Ok(bottom_center(pos));
            }
            let (x, z) = match candidate {
                SpawnCandidate::Column(x, z) => (x, z),
                SpawnCandidate::Suggestion => (suggestion[0], suggestion[2]),
            };
            let chunk = (x >> 4, z >> 4);
            let failed = self.spawn_chunk_fails(chunk);
            if failed || !self.streaming.is_lit(chunk.0, chunk.1) {
                if failed && candidate != SpawnCandidate::Suggestion {
                    continue;
                }
                if given.is_some() {
                    finder.retry();
                }
                *state = Some(finder);
                return Err(if failed {
                    SpawnWait::Failed(chunk)
                } else {
                    SpawnWait::Loading(chunk)
                });
            }
            match candidate {
                SpawnCandidate::Column(x, z) => {
                    if let Some(pos) = level_respawn_pos(&self.spawn_columns(), x, z)
                        && self.player_fits(pos)
                    {
                        if self.spawn_ground_shows(chunk) {
                            *state = Some(finder);
                            return Ok(bottom_center(pos));
                        }
                        finder.beside_failure.get_or_insert(pos);
                    }
                }
                SpawnCandidate::Suggestion => return Ok(self.fixup_spawn_height(suggestion)),
            }
        }
    }
    /// PlayerSpawnFinder.findSpawn around the world spawn: the feet of a
    /// player who has no position yet. None while a candidate's chunk loads, an error
    /// when the spawn's own failed to generate.
    pub(super) fn find_player_spawn(&mut self, suggestion: [i32; 3]) -> Result<Option<Vec3>> {
        let mut state = self.player_spawn.take();
        match self.search_spawn(suggestion, &mut state) {
            Ok(feet) => Ok(Some(feet)),
            Err(SpawnWait::Loading(chunk)) => {
                self.streaming.center = chunk;
                self.player_spawn = state;
                Ok(None)
            }
            Err(SpawnWait::Failed(chunk)) => Err(SpawnChunkFailed(chunk).into()),
        }
    }
    /// A new PlayerSpawnFinder around `suggestion`: the respawn radius, cut
    /// by the world border; the suggestion itself in adventure mode. Vanilla
    /// draws the walk's start offset from `Level.random`, so two searches in
    /// one world walk the same columns.
    fn spawn_finder(&mut self, suggestion: [i32; 3]) -> PlayerSpawnFinder {
        if self.level.game_mode == 2 {
            let mut finder = PlayerSpawnFinder::new(suggestion, 0, |_| 0);
            finder.next_candidate();
            return finder;
        }
        let mut radius = self
            .ui
            .rules
            .int_at(horizon_client::gamerules::vanilla::RESPAWN_RADIUS)
            .max(0);
        let to_border = self
            .border
            .distance(f64::from(suggestion[0]), f64::from(suggestion[2]))
            .floor() as i32;
        if to_border < radius {
            radius = to_border;
        }
        if to_border <= 1 {
            radius = 1;
        }
        PlayerSpawnFinder::new(suggestion, radius, |n| {
            self.world.random.next_int_bound(n).unwrap_or(0)
        })
    }
    /// ServerPlayer.adjustSpawnLocation for a server's new player: where
    /// PlayerSpawnFinder.findSpawn puts their feet around the world spawn
    /// (`spawn`, the feet there), so that players new to a world don't all
    /// stand in one spot. As in vanilla, each candidate's chunk is waited
    /// for rather than passed over, unless it failed: `Err` is the chunk the search
    /// stopped at (kept in `state`'s finder, retried by the caller), `Ok` the feet.
    pub(super) fn server_player_spawn(
        &mut self,
        spawn: [f64; 3],
        state: &mut Option<PlayerSpawnFinder>,
    ) -> std::result::Result<[f64; 3], SpawnWait> {
        let suggestion = state.as_ref().map_or_else(
            || spawn.map(|v| v.floor() as i32),
            |finder| finder.suggestion,
        );
        self.search_spawn(suggestion, state)
            .map(|feet| [feet.x, feet.y, feet.z])
    }
    /// The 7x7 chunks around `feet`'s chunk while any of them is not there yet
    /// (neither resident nor lit), else none: `PrepareSpawnTask.Preparing`
    /// loads that area (`addTicketAndLoadWithRadius(PLAYER_SPAWN, spawnChunk,
    /// 3)`) and `Ready.spawn` waits for its entities before placing the
    /// player, so quarters of it still loading hold the placement back. The
    /// whole area is asked for until its last chunk is in: one that is done
    /// would unload again while the others generate. One that failed to generate is
    /// not waited for.
    pub(super) fn spawn_area_to_load(&self, feet: [f64; 3]) -> Vec<(i32, i32)> {
        let area = spawn_area(feet);
        // Their own chunk is sent to them only once it is lit.
        let own = ((feet[0].floor() as i32) >> 4, (feet[2].floor() as i32) >> 4);
        let missing = |key: (i32, i32)| {
            !self.streaming.is_lit(key.0, key.1)
                && (key == own || !self.world.chunks.contains_key(&key))
                && !self.regions.join_ready.contains(&key)
                && !self.spawn_chunk_fails(key)
        };
        if area.clone().any(missing) {
            area.collect()
        } else {
            Vec::new()
        }
    }
    /// Whether chunk `key` cannot be loaded for a player, here or in the region that owns it.
    fn spawn_chunk_fails(&self, key: (i32, i32)) -> bool {
        self.dim == super::Dim::Overworld && self.regions.join_failed.contains(&key)
            || self.streaming.never_ready(&self.world, key.0, key.1)
    }
    /// Whether a player could see the ground of chunk `key`: a client draws a chunk only once all
    /// those around it are there.
    fn spawn_ground_shows(&self, (x, z): (i32, i32)) -> bool {
        !(-1..=1).any(|dz| (-1..=1).any(|dx| self.spawn_chunk_fails((x + dx, z + dz))))
    }
    /// Whether a player's respawn block, or the place beside it where they would stand up, is in
    /// such a chunk.
    pub(super) fn respawn_point_fails(&mut self, config: RespawnConfig) -> bool {
        let [x, _, z] = config.pos;
        let fails = |game: &Self, x: i32, z: i32| game.spawn_chunk_fails((x >> 4, z >> 4));
        let mut sides = [(-2, -2), (-2, 2), (2, -2), (2, 2)].into_iter();
        fails(self, x, z)
            || sides.any(|(dx, dz)| fails(self, x + dx, z + dz))
                && matches!(self.find_respawn_and_use(config, false), Ok(Some((at, ..)))
                    if fails(self, at.x.floor() as i32, at.z.floor() as i32))
    }
    /// Whether the chunks within `reach` of a place a player is put at are in: lit, or not coming
    /// because of a failure. An error when that is the place's own chunk.
    pub(super) fn ground_ready(
        &self,
        (cx, cz): (i32, i32),
        reach: i32,
    ) -> std::result::Result<bool, SpawnChunkFailed> {
        let fails = |x, z| self.streaming.never_ready(&self.world, x, z);
        if fails(cx, cz) {
            return Err(SpawnChunkFailed((cx, cz)));
        }
        Ok((-reach..=reach).all(|dz| {
            (-reach..=reach).all(|dx| {
                let (x, z) = (cx + dx, cz + dz);
                self.streaming.is_lit(x, z) || fails(x, z)
            })
        }))
    }
    /// PlayerSpawnFinder.noCollisionNoLiquid: a player's box standing at the
    /// block's bottom centre touches no block or liquid.
    fn player_fits(&self, pos: [i32; 3]) -> bool {
        let feet = bottom_center(pos);
        let bounds = Aabb::new(
            Vec3::new(feet.x - 0.3, feet.y, feet.z - 0.3),
            Vec3::new(feet.x + 0.3, feet.y + 1.8, feet.z + 0.3),
        );
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        no_collision_or_liquid(&mut scene, bounds)
    }
    /// PlayerSpawnFinder.fixupSpawnHeight: up out of anything solid, then
    /// down onto the ground.
    fn fixup_spawn_height(&self, pos: [i32; 3]) -> Vec3 {
        bottom_center(horizon_gameplay::initial_spawn::fixup_height(
            pos,
            self.world.bottom_y(),
            self.world.top_y(),
            |at| self.player_fits(at),
        ))
    }
}

/// Vec3.atBottomCenterOf.
fn bottom_center(pos: [i32; 3]) -> Vec3 {
    Vec3::new(
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]),
        f64::from(pos[2]) + 0.5,
    )
}

#[cfg(test)]
mod preset_spawn_tests {
    use super::*;
    use crate::game::api_values::install_parts;
    use mod_api::{
        CreateSpawnPositionEvent, Flow, Hooks, ModEntry, PresetSpawnCenter, Registrar,
        RegistrationContext, ServerHost,
    };

    struct Islands;
    impl PresetSpawnCenter for Islands {
        fn center(&self, seed: i64, stem: &mod_api::Compound) -> Option<[i32; 2]> {
            let Tag::Int(x) = stem.get(&"generator".into())?.get("island_x")? else {
                return None;
            };
            Some([*x, i32::try_from(seed).ok()?])
        }
    }

    struct Registers(&'static [&'static str]);
    #[mod_api::__subscriptions]
    impl Hooks for Registers {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            for name in self.0 {
                r.register_preset_spawn_center(name, Islands);
            }
        }
    }

    struct FinalSpawn;
    #[mod_api::__subscriptions]
    impl Hooks for FinalSpawn {
        fn create_spawn_position(
            &self,
            _: &mut dyn ServerHost,
            event: &mut CreateSpawnPositionEvent<'_>,
        ) -> Flow {
            *event.position = [217, 90, -47];
            *event.rotation = [19.0, -12.0];
            Flow::Cancel
        }
    }

    fn settings(preset: &str, x: i32) -> Tag {
        let generator = Tag::compound([("island_x", Tag::Int(x))]);
        let stem = Tag::compound([("generator", generator)]);
        Tag::compound([
            ("horizon:world_preset", Tag::String(preset.into())),
            ("dimensions", Tag::compound([("minecraft:overworld", stem)])),
        ])
    }

    #[test]
    fn only_the_matching_preset_moves_the_search_and_each_world_supplies_its_stem() {
        install_parts(&[ModEntry::new("test", Box::new(Registers(&["islands"])))]).unwrap();
        let mut border = horizon_client::worldborder::WorldBorder::default();
        let first = settings("test:islands", -17);
        let second = settings("test:islands", 4104);
        assert_eq!(
            preset_spawn_chunk(&first, -1, &border),
            Some(ChunkPos::new(-2, -1))
        );
        assert_eq!(
            preset_spawn_chunk(&second, -1, &border),
            Some(ChunkPos::new(256, -1))
        );
        assert_eq!(
            preset_spawn_chunk(&first, 16, &border),
            Some(ChunkPos::new(-2, 1))
        );
        assert_eq!(preset_spawn_chunk(&first, i64::MAX, &border), None);
        assert_eq!(
            preset_spawn_chunk(&settings("test:other", 12), -1, &border),
            None
        );
        assert_eq!(
            preset_spawn_chunk(&settings("minecraft:normal", 12), -1, &border),
            None
        );
        assert_eq!(preset_spawn_chunk(&Tag::End, -1, &border), None);
        border.set_size(96.0);
        assert_eq!(preset_spawn_chunk(&second, -1, &border), None);
        assert_eq!(
            preset_spawn_chunk(&first, -1, &border),
            Some(ChunkPos::new(-2, -1))
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_cancelled_spawn_takes_precedence_over_a_saved_search_center() {
        let mods: mod_api::Mods = vec![
            ModEntry::new("test", Box::new(Registers(&["islands"]))),
            ModEntry::new("final_spawn", Box::new(FinalSpawn)),
        ]
        .into();
        mod_platform::testing::with_mods(mods.clone(), || {
            install_parts(&mods).unwrap();
            crate::game::native_entity_refs::tests::with_game(|game| {
                let scratch = tempfile::tempdir().unwrap();
                game.world_root = scratch.path().into();
                game.level.seed = -1;
                game.level.world_gen_settings = Some(settings("test:islands", -17));
                assert_eq!(game.spawn_origin().unwrap(), ((-2, -1), 64));
                assert_eq!(game.find_world_spawn().unwrap(), Some([217, 90, -47]));
                assert_eq!(game.level.world_spawn_angle, [19.0, -12.0]);
            });
        });
    }

    /// `setInitialSpawn` looks the bonus-chest feature up in the
    /// `CONFIGURED_FEATURE` registry: a data pack that replaced
    /// `minecraft:bonus_chest` sees its own feature placed at the spawn,
    /// and no chest is filled.
    #[test]
    #[ignore = "daily"]
    fn a_replaced_bonus_chest_feature_is_the_one_placed() {
        use horizon_world::worldgen::{
            generator::GeneratorData, live::LiveFeatures, overrides::WorldgenOverrides,
        };
        use std::sync::Arc;
        crate::game::native_entity_refs::tests::with_game(|game| {
            let mut overrides = WorldgenOverrides::default();
            overrides.set(
                "features",
                "minecraft:bonus_chest",
                r#"{"type":"minecraft:simple_block","to_place":{"type":"minecraft:simple","state":{"id":"minecraft:stone"}}}"#.into(),
            );
            let data = GeneratorData::load_with(
                &game.options.resources.join("worldgen"),
                &game.pack.assets.registry,
                &overrides,
            )
            .unwrap();
            game.res
                .behaviours()
                .set_live_features(Arc::new(LiveFeatures::new(&data).unwrap().unwrap()));
            // As in a dedicated server's settle: the spawn chunk resident.
            game.options.execution_role =
                crate::game::execution_role::ExecutionRole::DedicatedServer;
            for cx in -1..=1 {
                for cz in -1..=1 {
                    game.world.chunks.insert(
                        (cx, cz),
                        Arc::new(horizon_client::chunk::Chunk::empty(cx, cz)),
                    );
                    game.block_ticks
                        .add_empty_chunk(ChunkPos::new(cx, cz))
                        .unwrap();
                }
            }
            game.place_bonus_chest([8, 100, 8]).unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            assert_eq!(
                game.world.block(8, 100, 8),
                stone,
                "the replaced feature placed its block at the spawn"
            );
            assert!(
                game.world.block_entities.is_empty(),
                "no bonus chest was filled: {:?}",
                game.world.block_entities.keys().collect::<Vec<_>>()
            );
        });
    }

    #[test]
    fn duplicate_and_unowned_spawn_centers_are_refused() {
        for names in [
            &["islands", "test:islands"][..],
            &["other:islands"],
            &["minecraft:normal"],
            &["../islands"],
        ] {
            assert!(install_parts(&[ModEntry::new("test", Box::new(Registers(names)))]).is_err());
        }
    }
}

#[cfg(test)]
mod server_spawn_tests {
    use crate::game::native_guest_turn_tests::with_guests;

    /// `ServerPlayer.adjustSpawnLocation` waits for each candidate's chunk:
    /// a new guest whose spawn columns are unloaded is not placed (passed
    /// over) — the join waits, then places at the suggestion once the
    /// chunks around it are in.
    #[test]
    #[ignore = "daily"]
    fn a_new_guest_waits_for_its_spawn_chunk() {
        with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| g.placed = false)
                .unwrap();
            game.lan_guest_joined(13, &[], [1000.5, 64.0, 1000.5]);
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert!(!guest.placed, "the join waits on the spawn search");
            assert_eq!(game.pending_spawns.len(), 1);
            assert!(
                !game.spawn_wait.is_empty(),
                "the candidate chunk is kept loading"
            );
            // `PrepareSpawnTask` after the candidate: the whole 7x7 around
            // the spawn chunk (62, 62) loads before the placement, so the
            // last corner still withheld holds it back.
            for x in 59..=65 {
                for z in 59..=65 {
                    if (x, z) != (65, 65) {
                        game.streaming.insert_remote(
                            &mut game.world,
                            horizon_client::chunk::Chunk::empty(x, z),
                        );
                    }
                }
            }
            game.spawn_wait.clear();
            game.resume_pending_spawns();
            assert_eq!(game.pending_spawns.len(), 1, "the spawn area still loads");
            // The 48 that are in stay asked for, or they would unload meanwhile.
            let wait: std::collections::HashSet<_> = game.spawn_wait.iter().copied().collect();
            for x in 59..=65 {
                for z in 59..=65 {
                    let chunk = (crate::game::Dim::Overworld, (x, z));
                    assert!(wait.contains(&chunk), "({x}, {z}) may unload");
                }
            }
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert!(!guest.placed, "the placement waits for the last corner");
            game.streaming
                .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(65, 65));
            game.resume_pending_spawns();
            assert!(game.pending_spawns.is_empty());
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert!(guest.placed, "the finished search places the guest");
            assert_eq!(guest.position[0], 1000.5);
            assert_eq!(guest.position[2], 1000.5);
        });
    }

    /// `spawn_wait` is tagged by level: a pending Overworld spawn's wait
    /// is kept (not drained by another level's streaming) while another
    /// dimension is in place, and the search completes after the swap back.
    #[test]
    #[ignore = "daily"]
    fn a_pending_spawn_survives_a_dimension_swap() {
        with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| g.placed = false)
                .unwrap();
            game.lan_guest_joined(13, &[], [1000.5, 64.0, 1000.5]);
            assert_eq!(game.pending_spawns.len(), 1);
            assert!(
                game.spawn_wait
                    .iter()
                    .all(|(d, _)| *d == crate::game::Dim::Overworld)
                    && !game.spawn_wait.is_empty(),
                "the candidate chunk is kept loading for its level"
            );
            game.enter_level(crate::game::Dim::Nether).unwrap();
            assert!(
                game.spawn_wait
                    .iter()
                    .all(|(d, _)| *d == crate::game::Dim::Overworld),
                "the Overworld wait is kept for its own level, not drained here"
            );
            assert_eq!(game.pending_spawns.len(), 1, "the search itself survives");
            game.enter_level(crate::game::Dim::Overworld).unwrap();
            assert!(
                !game.spawn_wait.is_empty(),
                "the wait is still queued for the Overworld"
            );
            for x in 59..=65 {
                for z in 59..=65 {
                    game.streaming
                        .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(x, z));
                }
            }
            game.resume_pending_spawns();
            assert!(game.pending_spawns.is_empty());
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert!(guest.placed, "the finished search places the guest");
            assert_eq!(guest.position[0], 1000.5);
            assert_eq!(guest.position[2], 1000.5);
        });
    }

    /// `PrepareSpawnTask.Ready.spawn`'s wait covers a returning login too:
    /// the saved place's 7x7 loads before the player is placed, corner
    /// last.
    #[test]
    #[ignore = "daily"]
    fn a_returning_guest_waits_for_its_spawn_area() {
        with_guests(|game| {
            game.world_root = game.save.root.clone();
            let root = game.world_root.clone();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| {
                    g.placed = false;
                    g.position = [1000.5, 64.0, 1000.5];
                    g.dimension = crate::game::Dim::Overworld.id().into();
                    horizon_client::lan::playerdata::save_now_disk(g, &root, true).unwrap();
                })
                .unwrap();
            game.lan_guest_joined(13, &[], [1000.5, 64.0, 1000.5]);
            assert_eq!(game.pending_spawns.len(), 1, "the spawn area loads first");
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert!(!guest.placed, "the returning login waits");
            for x in 59..=65 {
                for z in 59..=65 {
                    if (x, z) != (65, 65) {
                        game.streaming.insert_remote(
                            &mut game.world,
                            horizon_client::chunk::Chunk::empty(x, z),
                        );
                    }
                }
            }
            game.resume_pending_spawns();
            assert_eq!(game.pending_spawns.len(), 1, "the last corner still loads");
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert!(!guest.placed, "the placement waits for the last corner");
            game.streaming
                .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(65, 65));
            game.resume_pending_spawns();
            assert!(game.pending_spawns.is_empty());
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert!(guest.placed, "the loaded area places the returning guest");
            assert_eq!(guest.position[0], 1000.5);
            assert_eq!(guest.position[2], 1000.5);
        });
    }
}
