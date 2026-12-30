//! A level's blocks, height and time through a `LevelRef`
//! (docs/modding/src/how-to/native-mods.md, "Entity and level handles", #7387). Server reads
//! reach any loaded level; both-side reads also reach the client's current level.
//! A handle of an earlier open or an unloaded block reads `None` (or `false`).
use super::Game;
use horizon_client::{
    mobs::spawn_rules,
    streaming::Streaming,
    ticket_levels::{self, ChunkTickets},
    world::World,
};
use horizon_core::{
    geometry::Direction,
    position::{BlockPos, ChunkPos},
};
use horizon_items::items::ItemStack;
use horizon_world::registry::BlockStateId;
use mod_api::world::mod_chunk_tickets::ModTicket;
use mod_api::{
    BlockHit, BlockTransformPreview, ChunkDeltaCursor, ChunkDeltas, ChunkRef, ChunkStatus,
    ChunkTicket, DimensionKey, FullChunkStatus, Hand, LevelRef, LightLayer, MapState, PlayerRef,
    RespawnData, TicketController, Vec3,
};

fn block_pos([x, y, z]: [i32; 3]) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn snow_start_offset(level: LevelRef) -> Option<i32> {
    horizon_core::LevelKey::parse(level.dimension_id())
        .ok()
        .and_then(horizon_world::level::client_tectonic_snow_start_offset_of)
}

/// Whether chunk `pos` lies inside the world (`/forceload`'s 30 million block bound).
pub(super) fn chunk_in_world(pos: [i32; 2]) -> bool {
    const LIMIT: i32 = 30_000_000 >> 4;
    pos.iter().all(|c| (-LIMIT..LIMIT).contains(c))
}

/// Whether the mod running owns `controller`: a mod uses only the controllers it registered.
pub(super) fn calling_mod_owns(controller: TicketController) -> bool {
    controller
        .owner()
        .is_some_and(|owner| mod_api::content::crash::current_native_mod() == Some(owner))
}

/// The stored light of `layer` at `pos` in `world`, as the game's own light query reads it.
pub(super) fn world_brightness(world: &World, layer: LightLayer, pos: [i32; 3]) -> i32 {
    let light = world.light(pos[0], pos[1], pos[2]);
    i32::from(match layer {
        LightLayer::Block => light & 15,
        LightLayer::Sky => light >> 4,
    })
}

/// Read-only view of one level for `Behaviours::fire_odds_read_only` and the
/// `fire_odds` block-part hook.
struct FireOddsView<'g, 'a> {
    game: &'g Game<'a>,
    world: &'g World,
    level: LevelRef,
    dimension: horizon_core::dimension::Dimension,
    authoritative: bool,
    random: horizon_core::random::LegacyRandom,
}

super::native_tags::impl_tags!(FireOddsView<'_, '_>, view, view.game.native_tag_items());

impl horizon_world::level::BlockEntityNeighbors for FireOddsView<'_, '_> {}

impl horizon_world::level::LevelAccess for FireOddsView<'_, '_> {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.world.block(pos.x, pos.y, pos.z)
    }
    fn set_raw(&mut self, _pos: BlockPos, _state: BlockStateId) -> Option<BlockStateId> {
        None
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.world.loaded(pos.x, pos.z)
    }
    fn random(&mut self) -> &mut horizon_core::random::LegacyRandom {
        &mut self.random
    }
    fn game_time(&self) -> i64 {
        self.world.game_time
    }
    fn min_y(&self) -> i32 {
        self.world.shape.min_y
    }
    fn max_y(&self) -> i32 {
        self.world.shape.max_y()
    }
    fn dimension(&self) -> horizon_core::dimension::Dimension {
        self.dimension
    }
    fn is_client_side(&self) -> bool {
        !self.authoritative
    }
    fn before_fire_odds(
        &self,
        state: BlockStateId,
        pos: BlockPos,
        face: Direction,
        odds: &mut Option<(i32, i32)>,
    ) {
        if !self.authoritative
            || !super::api_values::block_state::block_listens(mod_api::HookId::FireOdds, state)
        {
            return;
        }
        use super::api_values::TryIntoApi;
        let Ok(state) = state.try_into_api() else {
            return;
        };
        mod_api::dispatch_fire_odds(self, self.dimension, state, pos, face, odds);
    }
}

impl mod_api::LevelHost for FireOddsView<'_, '_> {
    fn block_entity_data(&self, entity: mod_api::BlockEntityRef) -> Option<mod_api::Compound> {
        use mod_api::__private::game::Fields;
        let fields = entity.fields();
        if fields.level != self.level {
            return None;
        }
        let [x, y, z] = fields.position;
        let key = (x, y, z);
        if self.world.block_entities.generation(&key) != Some(fields.generation) {
            return None;
        }
        let block_entity = self.world.block_entities.get(&key)?;
        let block = &self
            .game
            .pack
            .assets
            .registry
            .state(self.world.block(x, y, z))?
            .name;
        super::native_block_entity_refs::save_without_metadata(self.world, key, block_entity, block)
    }
    fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<mod_api::Compound> {
        let [x, y, z] = pos;
        let block = &self
            .game
            .pack
            .assets
            .registry
            .state(self.world.block(x, y, z))?
            .name;
        super::native_block_entity_refs::block_entity_data_at(self.world, block, pos)
    }
    fn block_state(&self, [x, y, z]: [i32; 3]) -> Option<mod_api::BlockState> {
        use super::api_values::TryIntoApi;
        self.world.block(x, y, z).try_into_api().ok()
    }
    fn state_block(&self, state: mod_api::BlockState) -> Option<&str> {
        use super::api_values::TryIntoEngine;
        self.game
            .pack
            .assets
            .registry
            .state(state.try_into_engine(&()).ok()?)
            .map(|s| &*s.name)
    }
    fn block_state_id(&self, name: &str) -> Option<mod_api::BlockState> {
        use super::api_values::TryIntoApi;
        self.game.block_state_id(name)?.try_into_api().ok()
    }
    fn block_state_default(&self, block: mod_api::BlockKey) -> Option<mod_api::BlockState> {
        use super::api_values::TryIntoApi;
        self.game.block_state_default(block)?.try_into_api().ok()
    }
    fn state_property(&self, state: mod_api::BlockState, key: &str) -> Option<&str> {
        use super::api_values::TryIntoEngine;
        super::native_hooks::state_property(
            &self.game.pack.assets.registry,
            state.try_into_engine(&()).ok()?,
            key,
        )
    }
    fn state_string(&self, state: mod_api::BlockState) -> Option<String> {
        use super::api_values::TryIntoEngine;
        self.game
            .block_state_string(state.try_into_engine(&()).ok()?)
    }
    fn min_y(&self) -> i32 {
        self.world.shape.min_y
    }
    fn height(&self) -> i32 {
        self.world.shape.height
    }
    fn block_in_tag(&self, block: mod_api::BlockKey, tag: &str) -> Option<bool> {
        super::native_world_read::block_in_tag(block, tag)
    }
    fn tags(&self) -> &dyn mod_api::Tags {
        self
    }
    fn block_states(&self) -> mod_api::BlockStates<'_> {
        mod_api::BlockStates::of(self.game)
    }
    fn fluid_state(&self, [x, y, z]: [i32; 3]) -> Option<mod_api::FluidState> {
        self.world
            .is_loaded_at(x, y, z)
            .then(|| self.world.block(x, y, z))
            .and_then(|state| self.game.state_fluid_state(state))
    }
    fn state_fluid_state(&self, state: mod_api::BlockState) -> Option<mod_api::FluidState> {
        use super::api_values::TryIntoEngine;
        self.game
            .state_fluid_state(state.try_into_engine(&()).ok()?)
    }
    fn fluid_in_tag(&self, fluid: &str, tag: &str) -> Option<bool> {
        Some(super::native_world_read::fluid_in_tag(
            self.game.items(),
            fluid,
            tag,
        ))
    }
    fn state_with_property(
        &self,
        state: mod_api::BlockState,
        key: &str,
        value: &str,
    ) -> Option<mod_api::BlockState> {
        use super::api_values::{TryIntoApi, TryIntoEngine};
        super::native_hooks::with_property(
            &self.game.pack.assets.registry,
            state.try_into_engine(&()).ok()?,
            key,
            value,
        )?
        .try_into_api()
        .ok()
    }
    fn brightness(&self, layer: LightLayer, pos: [i32; 3]) -> i32 {
        world_brightness(self.world, layer, pos)
    }
    fn raw_brightness(&self, pos: [i32; 3], sky_darken: i32) -> i32 {
        self.brightness(LightLayer::Block, pos)
            .max(self.brightness(LightLayer::Sky, pos) - sky_darken)
    }
    fn is_loaded(&self, [x, y, z]: [i32; 3]) -> bool {
        self.world.is_loaded_at(x, y, z)
    }
    fn is_raining_at(&self, pos: [i32; 3]) -> bool {
        self.game
            .level_is_raining_at(self.level, pos)
            .unwrap_or(false)
    }
    fn enabled_features(&self) -> mod_api::FeatureFlags {
        mod_api::FeatureFlags::new(self.game.enabled_feature_ids().clone())
    }
    fn has_item_capability(&self, pos: [i32; 3], side: Option<mod_api::Direction>) -> Option<bool> {
        crate::game::machines::native_items::world_has_item_capability(
            self.world,
            &self.game.pack.assets.registry,
            Some(self.level),
            self,
            pos,
            side,
        )
    }
}

/// A mod's registry id or `#tag`, namespaced as a command argument is.
fn normalized_selector(id: &str) -> String {
    use horizon_client::command::args::normalized;
    match id.strip_prefix('#') {
        Some(tag) => format!("#{}", normalized(tag)),
        None => normalized(id).into_owned(),
    }
}

/// Bound the synchronous generator work before constructing its spiral or height vector.
fn biome_search_within_budget(parameters: mod_api::BiomeSearch, height: i32) -> bool {
    if parameters.radius < 0
        || parameters.horizontal_step <= 0
        || parameters.vertical_step <= 0
        || height <= 0
    {
        return false;
    }
    let rings = parameters.radius as u64 / parameters.horizontal_step as u64;
    let width = 2 * rings + 1;
    // Clamping the origin into the build interval cannot increase this height count.
    let heights = (height as u64 - 1) / parameters.vertical_step as u64 + 1;
    width
        .checked_mul(width)
        .and_then(|columns| columns.checked_mul(heights))
        .is_some_and(|samples| samples <= mod_api::BiomeSearch::MAX_SAMPLES)
}

impl Game<'_> {
    pub(super) fn level_add_water_ticket(
        &mut self,
        level: LevelRef,
        min: [i32; 3],
        max: [i32; 3],
    ) -> Option<mod_api::WaterTicket> {
        let owner = mod_api::content::crash::current_native_mod()?;
        let owner_index = mod_api::__private::mod_index(owner)?;
        if !mod_api::__private::mod_index_on(owner_index) {
            return None;
        }
        self.native_level_world(level)?;
        let world = if level.dimension() == self.dim.key() {
            &mut self.world
        } else {
            self.levels.parked_world_mut_of(level.dimension_id())?
        };
        world
            .water_tickets
            .add(owner, min, max, || {
                mod_api::__private::mod_index_on(owner_index)
            })
            .map(|id| mod_api::WaterTicket::new(level, id))
    }

    pub(super) fn water_ticket_remove(&mut self, ticket: mod_api::WaterTicket) -> bool {
        let Some(owner) = mod_api::content::crash::current_native_mod() else {
            return false;
        };
        let Some(owner_index) = mod_api::__private::mod_index(owner) else {
            return false;
        };
        if !mod_api::__private::mod_index_on(owner_index) {
            return false;
        }
        let level = ticket.level();
        if self.native_level_world(level).is_none() {
            return false;
        }
        let world = if level.dimension() == self.dim.key() {
            &mut self.world
        } else if let Some(world) = self.levels.parked_world_mut_of(level.dimension_id()) {
            world
        } else {
            return false;
        };
        world.water_tickets.remove(owner, ticket.id())
    }

    pub(super) fn level_has_water_ticket(&self, level: LevelRef, pos: [i32; 3]) -> bool {
        self.native_level_world(level)
            .is_some_and(|world| world.water_tickets.contains(pos))
    }

    /// `ServerLevel.findClosestBiome3d`, using the same generator query as `/locate biome`.
    pub(super) fn level_find_closest_biome(
        &self,
        level: LevelRef,
        biome: &str,
        parameters: mod_api::BiomeSearch,
    ) -> Option<mod_api::BiomeSearchResult> {
        let world = self.native_level_world(level)?;
        if !biome_search_within_budget(parameters, world.shape.max_y() - world.shape.min_y) {
            return None;
        }
        let terrain = if level.dimension() == self.dim.key() {
            self.end.locator()
        } else {
            self.levels.parked_locator_of(level.dimension_id())
        }?;
        let selector = normalized_selector(biome);
        let allowed = |name: &str| self.biome_matches(&selector, name);
        let query = horizon_world::worldgen::generator::BiomeSearch {
            allowed: &allowed,
            origin: parameters.origin,
            radius: parameters.radius,
            horizontal: parameters.horizontal_step,
            vertical: parameters.vertical_step,
            // Resident columns are padded to the Overworld's storage span.
            // BiomeSource searches use the dimension's build range instead.
            min_y: world.shape.min_y,
            max_y: world.shape.max_y() - 1,
        };
        terrain
            .find_closest_biome(&query)
            .map(|(biome, position)| mod_api::BiomeSearchResult::new(biome, position))
    }

    /// `ServerLevel.findNearestMapStructure` without skipping known starts, through
    /// the generator search `/locate structure` runs.
    pub(super) fn level_find_nearest_structure(
        &self,
        level: LevelRef,
        structure: &str,
        parameters: mod_api::StructureSearch,
    ) -> Option<mod_api::StructureSearchResult> {
        self.native_level_world(level)?;
        // Inside the world the placement cells' chunks stay far from overflowing.
        if !(0..=mod_api::StructureSearch::MAX_RADIUS).contains(&parameters.radius)
            || !horizontal_in_bounds(parameters.origin)
        {
            return None;
        }
        let terrain = if level.dimension() == self.dim.key() {
            self.end.locator()
        } else {
            self.levels.parked_locator_of(level.dimension_id())
        }?;
        let names = self.structure_names(&normalized_selector(structure));
        terrain
            .locate(&names, parameters.origin, parameters.radius)
            .map(|(structure, position)| mod_api::StructureSearchResult::new(structure, position))
    }

    /// `StructureManager.getStructureAt` and `getStructureWithPieceAt`: the starts the chunk
    /// at `pos` refers to whose box holds it, through the read the location predicate uses.
    pub(super) fn level_structures_at(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<Vec<mod_api::StructureAt>> {
        let world = self.native_level_world(level)?;
        // The starts behind the chunk's references come from the terrain that locates them, and
        // only from those it holds: a mod's read loads no chunk and builds no start. A level that
        // can't resolve a reference can't say which structures are there, which isn't "none".
        let locator = || {
            if level.dimension() == self.dim.key() {
                self.end.locator()
            } else {
                self.levels.parked_locator_of(level.dimension_id())
            }
        };
        Some(
            super::structures::cached_structures_reaching_in(world, &locator, pos)?
                .into_iter()
                .map(|reach| mod_api::StructureAt::new(reach.name, reach.in_box, reach.in_piece))
                .collect(),
        )
    }

    /// The starts chunk `chunk` refers to (`LevelChunk.getAllReferences`), with their pieces as
    /// a save writes them, under the limits of `level_structures_at`.
    pub(super) fn level_structure_starts(
        &self,
        level: LevelRef,
        chunk: [i32; 2],
    ) -> Option<Vec<mod_api::StructureStartAt>> {
        let world = self.native_level_world(level)?;
        let locator = || {
            if level.dimension() == self.dim.key() {
                self.end.locator()
            } else {
                self.levels.parked_locator_of(level.dimension_id())
            }
        };
        Some(
            super::structures::cached_starts_of_chunk(world, &locator, chunk)?
                .into_iter()
                .map(|start| {
                    let pieces = start.pieces.iter().filter_map(|p| p.save()).collect();
                    mod_api::StructureStartAt::new(
                        start.name.clone(),
                        [start.chunk.x, start.chunk.z],
                        pieces,
                    )
                })
                .collect(),
        )
    }

    /// `LevelReader.getBiome`: the noise cell selected by this level's BiomeManager zoom.
    /// Unlike a generating server query, an absent selected column returns None.
    fn native_read_biome(&self, level: LevelRef, pos: [i32; 3]) -> Option<String> {
        let biome = self.native_biome_index(level, pos, true)?;
        Some(world_biomes!(self).get(biome).name.clone())
    }

    /// The biome at `pos` in the world's biome table: `zoomed`, `LevelReader.getBiome` through
    /// the level's biome zoom; otherwise the noise biome of the block's quart
    /// (`BiomeManager.getNoiseBiomeAtPosition`). None for a stale level or an unloaded column.
    pub(super) fn native_biome_index(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        zoomed: bool,
    ) -> Option<u16> {
        let world = self.native_level_read_world(level)?;
        // A 26.4 server's sections hold a biome per block: the block's, or for the noise
        // biome its quart cell's centre block (`chunk::noise_biomes_of`).
        let chunk_here = world.chunks.get(&(pos[0] >> 4, pos[2] >> 4));
        let y = pos[1].clamp(world.shape.min_y, world.shape.max_y() - 1);
        if let Some(chunk) = chunk_here
            && chunk.block_biomes_at_y(y)
        {
            let at = [pos[0], y, pos[2]];
            let at = if zoomed { at } else { at.map(|v| v & !3 | 2) };
            return Some(chunk.biome(at[0], at[1], at[2]));
        }
        let [qx, qy, qz] = if zoomed {
            let streaming = if level.dimension() == self.native_level_key() {
                &self.streaming
            } else {
                self.levels.parked_streaming_of(level.dimension_id())?
            };
            if let Some(chunk) = chunk_here
                && horizon_core::biome::BiomeZoom::stays_in_column(block_pos(pos))
                && let Some(biome) =
                    chunk.uniform_zoomed_biome_y(pos[1], world.shape.min_y, world.shape.max_y() - 1)
            {
                return Some(biome);
            }
            streaming.biome_zoom.quart_at_block(block_pos(pos))
        } else {
            pos.map(|v| v >> 2)
        };
        let chunk = world.chunks.get(&(qx >> 2, qz >> 2))?;
        // ChunkAccess clamps to the dimension's height, not our padded storage.
        // Clamp before conversion to preserve signed block-coordinate extremes.
        let min_qy = world.shape.min_y >> 2;
        let max_qy = (world.shape.max_y() - 1) >> 2;
        let y = qy.clamp(min_qy, max_qy) << 2;
        Some(chunk.biome(qx << 2, y, qz << 2))
    }

    /// The authoritative server's `LevelReader.getBiome`, including parked levels.
    pub(super) fn level_biome_at(&self, level: LevelRef, pos: [i32; 3]) -> Option<String> {
        if !self.is_logical_server() {
            return None;
        }
        self.native_read_biome(level, pos)
    }

    /// The client's current copy of `LevelReader.getBiome`, never an authoritative server read.
    pub(super) fn level_client_biome(&self, level: LevelRef, pos: [i32; 3]) -> Option<String> {
        if self.is_logical_server() {
            return None;
        }
        self.native_read_biome(level, pos)
    }

    /// A biome's natural spawners by category from the world's biome table.
    pub(super) fn level_biome_spawners(
        &self,
        level: LevelRef,
        biome: &str,
    ) -> Option<Vec<mod_api::world::biome::BiomeSpawners>> {
        self.native_level_read_world(level)?;
        world_biomes!(self).spawners(biome)
    }

    /// A biome's own sky, fog and water colours from the world's biome table.
    pub(super) fn level_biome_effects(
        &self,
        level: LevelRef,
        biome: &str,
    ) -> Option<mod_api::world::biome::BiomeEffects> {
        self.native_level_read_world(level)?;
        world_biomes!(self).effects(biome)
    }

    /// Whether a biome is in a biome tag, by the world's live tag tables.
    pub(super) fn level_biome_in_tag(
        &self,
        level: LevelRef,
        biome: &str,
        tag: &str,
    ) -> Option<bool> {
        self.native_level_read_world(level)?;
        if !world_biomes!(self).contains(biome) {
            return None;
        }
        let features = self.res.behaviours().live_features()?;
        Some(features.biome_in_tag(biome, tag.strip_prefix('#').unwrap_or(tag)))
    }

    /// A biome's `Biome.ClimateSettings` from the world's biome table, data packs included.
    pub(super) fn level_biome_properties(
        &self,
        level: LevelRef,
        biome: &str,
    ) -> Option<mod_api::BiomeProperties> {
        self.native_level_read_world(level)?;
        world_biomes!(self).properties(biome)
    }

    /// `Biome.getHeightAdjustedTemperature` for the zoomed biome at `pos` using the level's sea level.
    pub(super) fn level_temperature_at(&self, level: LevelRef, pos: [i32; 3]) -> Option<f32> {
        let biome = self.native_biome_index(level, pos, true)?;
        let sea_level = crate::game::Dim::sea_level_of_id(level.dimension_id());
        Some(
            world_biomes!(self)
                .get(biome)
                .temperature_at_with_snow_start_offset(
                    block_pos(pos),
                    sea_level,
                    snow_start_offset(level),
                ),
        )
    }

    /// `Biome.getPrecipitationAt` for the zoomed biome at `pos` using the level's sea level.
    pub(super) fn level_precipitation_at(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<mod_api::BiomePrecipitation> {
        use horizon_world::worldgen::biome_temperature::Precipitation;

        let biome = self.native_biome_index(level, pos, true)?;
        let sea_level = crate::game::Dim::sea_level_of_id(level.dimension_id());
        Some(
            match world_biomes!(self)
                .get(biome)
                .precipitation_at_with_snow_start_offset(
                    block_pos(pos),
                    sea_level,
                    snow_start_offset(level),
                ) {
                Precipitation::None => mod_api::BiomePrecipitation::None,
                Precipitation::Rain => mod_api::BiomePrecipitation::Rain,
                Precipitation::Snow => mod_api::BiomePrecipitation::Snow,
            },
        )
    }

    /// `ServerLevel.getLogicalHeight`: the dimension's logical height, not its build height.
    pub(super) fn level_logical_height(&self, level: LevelRef) -> Option<i32> {
        Some(self.native_level_read_world(level)?.shape.logical_height)
    }

    /// `BlockGetter.getBlockFloorHeight` with an empty collision context.
    /// Uses the normal dynamic shapes, querying below only when this shape is empty.
    pub(super) fn level_block_floor_height(
        &self,
        level: LevelRef,
        [x, y, z]: [i32; 3],
    ) -> Option<f64> {
        let world = self.native_level_read_world(level)?;
        if !world.loaded(x, z) || !world.shape.contains_y(y) {
            return None;
        }
        let here = self.block_collision_shape_in(world, [x, y, z]);
        let below = if here.is_empty() {
            self.block_collision_shape_in(world, [x, y.checked_sub(1)?, z])
        } else {
            horizon_core::geometry::VoxelShape::empty()
        };
        Some(horizon_core::geometry::block_floor_height(&here, || &below))
    }

    /// The border of a resident server level, through the handle's lifetime check.
    /// Returns the level's own border (active or parked), not a shared one.
    pub(super) fn level_world_border(&self, level: LevelRef) -> Option<[f64; 4]> {
        self.native_level_world(level)?;
        let dim = super::Dim::from_id(level.dimension_id());
        Some(self.border_of(dim).bounds())
    }
    /// `getDamagePerBlock` / `getSafeZone`: how strongly the border damages players past
    /// the safe zone, and how far outside they are safe.
    pub(super) fn level_world_border_damage(&self, level: LevelRef) -> Option<(f64, f64)> {
        self.native_level_world(level)?;
        let dim = super::Dim::from_id(level.dimension_id());
        let border = self.border_of(dim);
        Some((border.damage_per_block, border.safe_zone))
    }
    /// `getWarningBlocks` / `getWarningTime`: how near the border, in blocks, and how soon a
    /// shrinking border reaches the player, in ticks, before their screen tints red.
    pub(super) fn level_world_border_warning(&self, level: LevelRef) -> Option<(i32, i32)> {
        self.native_level_world(level)?;
        let dim = super::Dim::from_id(level.dimension_id());
        let border = self.border_of(dim);
        Some((border.warning_distance, border.warning_time))
    }
    /// The world a handle names now, or None for a stale or foreign one.
    pub(super) fn native_level_world(&self, level: LevelRef) -> Option<&World> {
        self.native_level_world_result(level).ok()
    }
    /// The single residency boundary for typed server-level reads.
    pub(super) fn native_level_world_result(
        &self,
        level: LevelRef,
    ) -> Result<&World, mod_api::LevelReadError> {
        if !self.is_logical_server() {
            return Err(mod_api::LevelReadError::Unavailable);
        }
        if !self.level_handle_current(level) {
            return Err(mod_api::LevelReadError::Stale);
        }
        if level.dimension() == self.dim.key() {
            return Ok(&self.world);
        }
        self.levels
            .parked_world_of(level.dimension_id())
            .ok_or(mod_api::LevelReadError::Stale)
    }
    /// The world a handle names for a read that works on both sides: the
    /// server's level, or on a client the one it shows (`Minecraft.level`, its
    /// copy of the server's). None for a stale handle or another dimension.
    pub(super) fn native_level_read_world(&self, level: LevelRef) -> Option<&World> {
        if self.is_logical_server() {
            return self.native_level_world(level);
        }
        (self.remote.as_ref().is_some_and(|r| r.logged_in)
            && self.level_handle_current(level)
            && level.dimension() == self.native_level_key())
        .then_some(&self.world)
    }
    /// Find a loaded chunk in an open level: a server level in place or parked, or on a client
    /// the level it shows or one it views.
    pub(super) fn chunk(&self, level: LevelRef, pos: [i32; 2]) -> Option<ChunkRef> {
        self.native_level_view_world(level)?
            .chunks
            .contains_key(&(pos[0], pos[1]))
            .then_some(mod_api::__private::game::chunk_ref(level, pos))
    }
    /// Every loaded chunk of an open level as handles, ordered by chunk x then z: a server
    /// level in place or parked, or on a client the level it shows or one it views. None for a
    /// stale handle. Loads nothing.
    pub(super) fn level_loaded_chunks(&self, level: LevelRef) -> Option<Vec<ChunkRef>> {
        let mut positions: Vec<(i32, i32)> = self
            .native_level_view_world(level)?
            .chunks
            .keys()
            .copied()
            .collect();
        positions.sort_unstable();
        Some(
            positions
                .into_iter()
                .map(|(x, z)| mod_api::__private::game::chunk_ref(level, [x, z]))
                .collect(),
        )
    }
    /// Read the current client level's residency and content journal without loading any chunk.
    pub(super) fn level_chunk_deltas(
        &self,
        level: LevelRef,
        since: Option<ChunkDeltaCursor>,
    ) -> Option<ChunkDeltas> {
        if self.native_client_level()? != level {
            return None;
        }
        let chunks = &self.world.chunks;
        let now = chunks.touch_cursor();
        let cursor = ChunkDeltaCursor::new(level, now);
        let touched = since
            .and_then(|since| since.for_level(level))
            .filter(|&(_, seq)| seq <= now.1)
            .and_then(|since| chunks.touched_since(since));
        let loaded = |&(x, z)| mod_api::__private::built::chunk_delta([x, z], true);
        let full = touched.is_none();
        let mut changes: Vec<_> = match touched {
            Some(keys) => keys.map(loaded).collect(),
            None => chunks.keys().map(loaded).collect(),
        };
        changes.sort_unstable_by_key(|delta| delta.pos);
        if !full {
            changes.dedup_by_key(|delta| delta.pos);
            for delta in &mut changes {
                let [x, z] = delta.pos;
                delta.loaded = chunks.contains_key(&(x, z));
            }
        }
        Some(mod_api::__private::built::chunk_deltas(
            cursor, full, changes,
        ))
    }
    /// Whether this chunk is loaded (on a server or a client); false for a stale handle.
    pub(super) fn chunk_loaded(&self, chunk: ChunkRef) -> bool {
        self.chunk(chunk.level(), chunk.pos()).is_some()
    }
    /// The status of a loaded chunk. Proto chunks are not exposed here.
    pub(super) fn chunk_status(&self, chunk: ChunkRef) -> Option<ChunkStatus> {
        self.chunk(chunk.level(), chunk.pos())
            .map(|_| ChunkStatus::Full)
    }
    /// Ticket state belongs to the same resident server level as the chunk, not necessarily
    /// the level being ticked. Looking at a parked chunk does not switch the level in.
    fn resident_chunk_ticket_sources(
        &self,
        level: LevelRef,
        chunk: (i32, i32),
    ) -> Option<(&ChunkTickets, &Streaming)> {
        if !self.is_logical_server() || !self.level_handle_current(level) {
            return None;
        }
        if level.dimension() == self.dim.key() {
            return self
                .world
                .chunks
                .contains_key(&chunk)
                .then_some((&self.tickets, &self.streaming));
        }
        self.levels
            .parked_of(level.dimension_id())?
            .resident_chunk_ticket_sources(chunk)
    }
    /// `ChunkHolder.getFullStatus`: the loading track alone determines a resident chunk's status.
    pub(super) fn chunk_full_status(&self, chunk: ChunkRef) -> Option<FullChunkStatus> {
        let [x, z] = chunk.pos();
        let (tickets, streaming) = self.resident_chunk_ticket_sources(chunk.level(), (x, z))?;
        let mut level = tickets.loading_level(x, z);
        if streaming.has_unknown_ticket((x, z)) {
            level = level.min(ticket_levels::FULL);
        }
        Some(match level {
            ..=ticket_levels::ENTITY_TICKING => FullChunkStatus::EntityTicking,
            ticket_levels::BLOCK_TICKING => FullChunkStatus::BlockTicking,
            ticket_levels::FULL => FullChunkStatus::Full,
            _ => FullChunkStatus::Inaccessible,
        })
    }
    /// Direct tickets only: the scheduler's sources and the individual owners of its forced input.
    pub(super) fn chunk_tickets(&self, chunk: ChunkRef) -> Option<Vec<ChunkTicket>> {
        let [x, z] = chunk.pos();
        let pos = (x, z);
        let (tickets, streaming) = self.resident_chunk_ticket_sources(chunk.level(), pos)?;
        let mut direct = Vec::new();
        let mut push = |kind: &str, level| direct.push(ChunkTicket::new(kind.into(), level));
        tickets.visit_direct_tickets(pos, &mut push);
        let forced_level = i32::from(ticket_levels::ENTITY_TICKING);
        if streaming.is_commanded(pos.0, pos.1) {
            push("forced", forced_level);
        }
        for controller in streaming
            .mod_tickets()
            .controllers_at(pos)
            .filter_map(TicketController::from_slot)
        {
            push(controller.id(), forced_level);
        }
        if streaming.has_unknown_ticket(pos) {
            push("unknown", i32::from(ticket_levels::FULL));
        }
        direct.sort_unstable_by(|a, b| (&a.kind, a.level).cmp(&(&b.kind, b.level)));
        Some(direct)
    }
    /// The section Y coordinates (bottom up) of a loaded chunk whose palette may hold
    /// any state of `block` (`PalettedContainer.maybeHas`). None on a client, for a
    /// stale handle, or when the chunk is not loaded.
    pub(super) fn chunk_sections_with_block(
        &self,
        chunk: ChunkRef,
        block: mod_api::BlockKey,
    ) -> Option<Vec<i32>> {
        let world = self.native_level_view_world(chunk.level())?;
        let [cx, cz] = chunk.pos();
        let loaded = world.chunks.get(&(cx, cz))?;
        let name = block.id(self);
        if name.is_empty() {
            return Some(Vec::new());
        }
        let registry = &self.pack.assets.registry;
        let min_section = loaded.min_y() >> 4;
        Some(
            loaded
                .sections
                .iter()
                .enumerate()
                .filter(|(_, section)| {
                    section.blocks.maybe_has(|v| {
                        registry
                            .state(BlockStateId(v))
                            .is_some_and(|s| s.name == name)
                    })
                })
                .map(|(index, _)| min_section + index as i32)
                .collect(),
        )
    }
    /// A handle for chunk `pos` of an open level, loaded or not, so a mod can
    /// force an unloaded chunk. None for a stale handle, on a client, and for
    /// a chunk outside the world (`ChunkPos` past 30 million blocks).
    pub(super) fn level_chunk_ref(&self, level: LevelRef, pos: [i32; 2]) -> Option<ChunkRef> {
        self.native_level_world(level)?;
        chunk_in_world(pos).then_some(ChunkRef::new(level, pos))
    }
    /// The streaming of the level a handle names now, or None for a stale or
    /// foreign one.
    pub(super) fn native_level_streaming(&self, level: LevelRef) -> Option<&Streaming> {
        self.native_level_world(level)?;
        if level.dimension() == self.dim.key() {
            return Some(&self.streaming);
        }
        self.levels.parked_streaming_of(level.dimension_id())
    }
    /// Whether `/forceload` holds the chunk (`ServerLevel.getForcedChunks`),
    /// loaded or not; a mod's own ticket on it does not count. None for a stale handle or on a client.
    pub(super) fn chunk_forced(&self, chunk: ChunkRef) -> Option<bool> {
        let [x, z] = chunk.pos();
        // Kept by stored chunk: a chunk named at any alias is forced as its stored one is.
        Some(
            self.native_level_streaming(chunk.level())?
                .is_commanded(x, z),
        )
    }
    /// `/forceload add` or `remove` of one chunk (`ServerLevel.setChunkForced`):
    /// true when the forced set changed. A forced chunk is kept loaded and
    /// entity ticking, saved with the level, and the level keeps ticking
    /// without a player. This is the world's own `/forceload` state, not a
    /// ticket the mod owns: the chunk stays forced across restarts, and after
    /// the mod is unloaded or removed, until `set_forced(false)` or
    /// `/forceload remove` clears it. Adding a newly forced chunk loads it
    /// before returning, as vanilla does.
    /// False for a stale handle, on a client, and for a level the server
    /// has not opened.
    pub(super) fn chunk_set_forced(&mut self, chunk: ChunkRef, forced: bool) -> bool {
        if self.native_level_streaming(chunk.level()).is_none() {
            return false;
        }
        let [x, z] = chunk.pos();
        if chunk.level().dimension() == self.dim.key() {
            self.streaming
                .set_forced_loaded(&mut self.world, x, z, forced)
        } else {
            self.levels
                .force_parked_chunk(chunk.level().dimension_id(), x, z, forced)
                .unwrap_or(false)
        }
    }
    /// The mods validate the chunk tickets `dim`'s level loaded from its save,
    /// controller by controller (`LoadingValidationCallback.validateTickets`),
    /// and the survivors take hold. Tickets a mod added since the load (in
    /// `level_load`, say) are not candidates, and a controller registered
    /// without a validator keeps all of its tickets. Nothing is built while no
    /// mod listens.
    pub(super) fn validate_mod_chunk_tickets(&mut self, dim: super::Dim) {
        let mut loaded = self.streaming.take_loaded_tickets();
        if !loaded.is_empty() && mod_api::__private::listened(mod_api::HookId::ValidateTickets) {
            let mut controllers: Vec<u32> = loaded.iter().map(|t| t.controller).collect();
            controllers.sort_unstable();
            controllers.dedup();
            for slot in controllers {
                let Some(controller) = TicketController::from_slot(slot) else {
                    continue;
                };
                let Some(owner) = controller.owner().filter(|_| controller.validates()) else {
                    continue;
                };
                let (own, rest): (Vec<_>, Vec<_>) =
                    loaded.into_iter().partition(|t| t.controller == slot);
                let mut validation =
                    mod_api::world::mod_chunk_tickets::ControllerTickets::new(owner, own.clone());
                self.native_validate_tickets(dim.id(), controller, &mut validation);
                let removed = validation.into_removed();
                loaded = rest;
                loaded.extend(own.into_iter().filter(|t| !removed.contains(t)));
            }
        }
        for ticket in loaded {
            let footprint = TicketController::from_slot(ticket.controller).map_or(
                mod_api::TicketFootprint::Vanilla,
                TicketController::footprint,
            );
            self.streaming.set_mod_forced(ticket, footprint, true);
        }
    }
    /// The chunk ticket of `controller` for `owner` on `chunk`
    /// (`TicketController.forceChunk`): true when the controller's tickets
    /// changed. The controller must be the calling mod's own.
    /// A chunk stays forced, entity ticking and saved, and its level keeps
    /// ticking, while any ticket or `/forceload` holds it. With
    /// `natural_spawning` the chunk joins the spawning chunks (inhabited
    /// time, thunder, a spawn attempt) while it lies in the spawning area of a
    /// player (`ChunkMap.collectSpawningChunks`); the local mob cap still lets
    /// mobs spawn only with a non-spectator within 128 blocks. One
    /// owner holds a plain and a natural-spawning ticket on a chunk apart. Tickets are
    /// scoped by (controller, owner, chunk), so two owners in one chunk, or
    /// two controllers, release separately. They are saved in
    /// `data/horizon/mod_chunk_tickets.dat` under the controller's id; when
    /// the world loads, those of a controller no loaded mod registers stay
    /// in the file and force nothing. False outside a mod's hook, for another mod's controller, on
    /// a client, for a chunk outside the world and for a level the server has
    /// not opened.
    pub(super) fn chunk_set_mod_forced(
        &mut self,
        chunk: ChunkRef,
        controller: TicketController,
        owner: mod_api::TicketOwner,
        forced: bool,
        natural_spawning: bool,
    ) -> bool {
        let [x, z] = chunk.pos();
        let ticket = ModTicket {
            controller: controller.slot(),
            owner,
            chunk: (x, z),
            natural_spawning,
        };
        let footprint = controller.footprint();
        self.mod_ticket_streaming(chunk, controller)
            .is_some_and(|streaming| streaming.set_mod_forced(ticket, footprint, forced))
    }
    /// A runtime-only ticket of `controller` for `operation` on `chunk`, as
    /// `chunk_set_mod_forced` holds a saved one, with the same refusals. Kept
    /// apart from the saved tickets: never written, never validated, never
    /// listed by `level_mod_forced_chunks`, and gone when its level closes.
    pub(super) fn chunk_set_transient_forced(
        &mut self,
        chunk: ChunkRef,
        controller: TicketController,
        operation: u128,
        forced: bool,
        natural_spawning: bool,
    ) -> bool {
        let [x, z] = chunk.pos();
        let ticket = horizon_client::mod_chunk_tickets::TransientTicket {
            controller: controller.slot(),
            operation,
            chunk: (x, z),
            natural_spawning,
        };
        let footprint = controller.footprint();
        self.mod_ticket_streaming(chunk, controller)
            .is_some_and(|streaming| streaming.set_transient_forced(ticket, footprint, forced))
    }
    /// `chunk_set_transient_forced` with natural spawning for the loader block `loader`.
    pub(super) fn chunk_set_transient_loader(
        &mut self,
        chunk: ChunkRef,
        controller: TicketController,
        operation: u128,
        loader: mod_api::ChunkLoader,
        forced: bool,
    ) -> bool {
        if !forced {
            return self.chunk_set_transient_forced(chunk, controller, operation, false, true);
        }
        let [x, z] = chunk.pos();
        let ticket = horizon_client::mod_chunk_tickets::TransientTicket {
            controller: controller.slot(),
            operation,
            chunk: (x, z),
            natural_spawning: true,
        };
        let footprint = controller.footprint();
        self.mod_ticket_streaming(chunk, controller)
            .is_some_and(|streaming| streaming.hold_transient_loader(ticket, footprint, loader))
    }
    /// The streaming of `chunk`'s level for a ticket of `controller`: None
    /// outside the calling mod's own controller, for a chunk outside the
    /// world and for a level the server has not opened.
    pub(super) fn mod_ticket_streaming(
        &mut self,
        chunk: ChunkRef,
        controller: TicketController,
    ) -> Option<&mut Streaming> {
        if !calling_mod_owns(controller) {
            return None;
        }
        if self.native_level_streaming(chunk.level()).is_none() || !chunk_in_world(chunk.pos()) {
            return None;
        }
        let dimension = chunk.level().dimension_id();
        if dimension == self.dim.id() {
            Some(&mut self.streaming)
        } else {
            self.levels.parked_streaming_of_mut(dimension)
        }
    }

    /// The chunk tickets `controller` holds in the level, as (owner, chunk
    /// position, natural_spawning), in order. None for a stale handle, on a
    /// client, outside a mod's hook and for another mod's controller.
    pub(super) fn level_mod_forced_chunks(
        &self,
        level: LevelRef,
        controller: TicketController,
    ) -> Option<Vec<(mod_api::TicketOwner, [i32; 2], bool)>> {
        if !calling_mod_owns(controller) {
            return None;
        }
        let tickets = self.native_level_streaming(level)?.mod_tickets();
        Some(
            tickets
                .of_controller(controller.slot())
                .map(|t| (t.owner, [t.chunk.0, t.chunk.1], t.natural_spawning))
                .collect(),
        )
    }
    /// The level's force-loaded chunks (`/forceload query`), sorted as
    /// the command lists them. None for a stale handle or on a client.
    pub(super) fn level_forced_chunks(&self, level: LevelRef) -> Option<Vec<[i32; 2]>> {
        let mut forced: Vec<(i32, i32)> = self
            .native_level_streaming(level)?
            .commanded()
            .iter()
            .copied()
            .collect();
        forced.sort_unstable_by_key(|&(x, z)| ChunkPos::new(x, z).pack());
        Some(forced.into_iter().map(|(x, z)| [x, z]).collect())
    }
    /// The block state ID at `pos` (`Level.getBlockState`), without formatting a string.
    /// None for a chunk that isn't loaded or a `y` outside the world. On a client, the state
    /// the server sent for a column the client holds, of its own level or a viewed one.
    pub(super) fn level_block_state(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockStateId> {
        let world = self.native_level_view_world(level)?;
        if let Some((at, state)) = self.client_block_notice.get()
            && at == pos
            && std::ptr::eq(world, &self.world)
        {
            return Some(state);
        }
        let [x, y, z] = pos;
        world.is_loaded_at(x, y, z).then(|| world.block(x, y, z))
    }
    /// Preview a held tool's transformation without changing the block or stack. The existing
    /// block-tool hook fires with `simulated` true; listeners must not mutate the level in a
    /// simulation. The player must be live in the level in place, and the block must be loaded;
    /// parked levels cannot provide the hook's level context. A stale handle, invalid face,
    /// unavailable player or level, or no transformation returns None.
    pub(super) fn level_block_transform(
        &self,
        level: LevelRef,
        player: PlayerRef,
        hand: Hand,
        stack: &ItemStack,
        pos: [i32; 3],
        hit: BlockHit,
    ) -> Option<BlockTransformPreview> {
        use super::native_server::PlayerRead;
        let world = self.native_level_read_world(level)?;
        if level.dimension() != self.dim.key()
            || !world.is_loaded_at(pos[0], pos[1], pos[2])
            || !matches!(
                hit.face,
                [1, 0, 0] | [-1, 0, 0] | [0, 1, 0] | [0, -1, 0] | [0, 0, 1] | [0, 0, -1]
            )
        {
            return None;
        }
        let (offhand, sneaking) = match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } if self.dim.key() == level.dimension() => {
                (self.offhand.as_ref(), self.keys.held(super::Mapping::Sneak))
            }
            PlayerRead::Guest(guest) if guest.dimension == level.dimension_id() => {
                (guest.offhand.as_ref(), guest.sneaking)
            }
            _ => return None,
        };
        let blocking = !sneaking && offhand.is_some_and(|s| self.blocks_attacks(s).is_some());
        let hit = super::Hit {
            pos,
            face: hit.face,
            point: hit.point,
            inside: hit.inside,
        };
        let (state, sound, loot, durability, particle, .., update_from_neighbors) = self
            .block_transform_in(
                stack,
                &hit,
                super::TransformContext {
                    world,
                    player: Some(player.entity().id()),
                    hand,
                    blocking,
                    simulated: true,
                },
                None,
            )?;
        // Execution adjusts the new state to its neighbours when the
        // transform asks (`Block.updateFromNeighbourShapes` in
        // `use_block_transformer`), so the preview must report that adjusted
        // state. The adjustment runs on a read-only view of the level's
        // world with throwaway ticks: scheduled ticks and random draws stay
        // in the preview, as `DryLevel` keeps them for a client's guess.
        let state = if update_from_neighbors {
            let mut view = super::native_level_world::RainView {
                world,
                facts: self.res.facts(),
                biomes: world_biomes!(self),
                dimension: super::Dim::from_id(level.dimension_id()).level(),
                raining: self.level_is_raining(level).unwrap_or(false),
                random: horizon_core::random::LegacyRandom::new(0),
            };
            let mut ticks = horizon_world::level::Ticks::default();
            self.res.behaviours().update_from_neighbour_shapes(
                &mut view,
                &mut ticks,
                block_pos(pos),
                state,
            )
        } else {
            state
        };
        use crate::game::api_values::TryIntoApi;
        Some(BlockTransformPreview::new(
            state.try_into_api().ok()?,
            sound,
            loot,
            durability,
            particle,
        ))
    }
    /// `FluidState.getFlow` at `pos`: the current that pushes an entity there, after the
    /// `fluid_flow` hook, as entities feel it. Zero where no fluid flows. None as for
    /// `block_state`.
    pub(super) fn level_fluid_flow(&self, level: LevelRef, pos: [i32; 3]) -> Option<Vec3> {
        let world = self.native_level_read_world(level)?;
        let [x, y, z] = pos;
        world.is_loaded_at(x, y, z).then(|| {
            let flow = horizon_client::entities::fluid_flow(
                world,
                &self.res.motion().fluids,
                &self.loop_context,
                block_pos(pos),
            );
            Vec3::new(flow.x, flow.y, flow.z)
        })
    }
    /// `LivingEntity.hasLineOfSight`'s clip between two points (collider shapes, no fluids):
    /// whether it misses. None on unloaded columns or errors.
    pub(super) fn level_line_of_sight(
        &self,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
    ) -> Option<bool> {
        match self.level_clip_typed(
            level,
            from,
            to,
            mod_api::ClipBlock::Collider,
            mod_api::ClipFluid::None,
            mod_api::CollisionContext::Empty,
        ) {
            Ok(mod_api::ClipOutcome::Miss) => Some(true),
            Ok(mod_api::ClipOutcome::Hit(_)) => Some(false),
            _ => None,
        }
    }
    /// The block at `pos` without its properties: `minecraft:oak_stairs`.
    /// None as for `block_state`. API 381.
    pub(super) fn level_block(&self, level: LevelRef, pos: [i32; 3]) -> Option<mod_api::BlockKey> {
        self.level_block_state(level, pos)
            .and_then(|state| mod_api::__private::block_key(&self.res.facts().get(state).name))
    }
    /// Property `key` of the block state at `pos` (`BlockState.getValue`):
    /// `east` for `facing`. None for a block without it, or as for
    /// `block_state`. API 381.
    pub(super) fn level_block_property(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        key: &str,
    ) -> Option<String> {
        let state = self.level_block_state(level, pos)?;
        self.pack
            .assets
            .registry
            .state(state)?
            .properties
            .get(key)
            .cloned()
    }
    /// Whether this is the level in place: the one the server ticks now, whose block entities
    /// the game's own capabilities read and write and whose capabilities
    /// `LevelRef::capability` looks up. False for a level parked while the server ticks
    /// another (its blocks can still be read), for a handle of an earlier open, and on a
    /// client.
    pub(super) fn level_in_place(&self, level: LevelRef) -> bool {
        self.is_logical_server()
            && self.level_handle_current(level)
            && self.dim.key() == level.dimension()
    }
    /// `f` over the game's own `SignalGetter` for the level in place, as the level's blocks
    /// and mods' parts answer it; `None` for another level, a stale handle or a client.
    /// A shared borrow also lends Parts their restricted read-only level host. Comparator
    /// outputs and moving-piston state come from this level's live tick state.
    fn native_level_signals<R>(
        &self,
        level: LevelRef,
        f: impl FnOnce(
            &horizon_world::level::Signals<'_, super::native_level_signals::ReadLevel<'_, '_>>,
        ) -> R,
    ) -> Option<R> {
        if !self.level_in_place(level) {
            return None;
        }
        let view = super::native_level_signals::ReadLevel { game: self, level };
        Some(f(&self.res.behaviours().signals(&view, &self.block_ticks)))
    }
    /// How strongly the block at `pos` powers the block on its `direction` side, power it
    /// conducts included (`SignalGetter.getSignal(pos, direction)`, as a block reads its
    /// neighbour `pos` that lies `direction` from it), 0 to 15. None for another level, a stale
    /// handle or a client. Takes a shared host and opens no transaction.
    pub(super) fn level_signal(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        direction: Direction,
    ) -> Option<i32> {
        self.native_level_signals(level, |s| s.signal(block_pos(pos), direction))
    }
    /// The strong power alone that the block at `pos` gives that way
    /// (`SignalGetter.getDirectSignal(pos, direction)`), 0 to 15. None as for `signal`.
    pub(super) fn level_direct_signal(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        direction: Direction,
    ) -> Option<i32> {
        self.native_level_signals(level, |s| s.direct_signal(block_pos(pos), direction))
    }
    /// The strongest strong power reaching the block at `pos` from its six neighbours
    /// (`SignalGetter.getDirectSignalTo`), 0 to 15. None as for `signal`.
    pub(super) fn level_direct_signal_to(&self, level: LevelRef, pos: [i32; 3]) -> Option<i32> {
        self.native_level_signals(level, |s| s.direct_signal_to(block_pos(pos)))
    }
    /// The strongest power reaching the block at `pos` from its six neighbours
    /// (`SignalGetter.getBestNeighborSignal`, what a dispenser or a piston reads), 0 to 15.
    /// None as for `signal`.
    pub(super) fn level_best_neighbor_signal(&self, level: LevelRef, pos: [i32; 3]) -> Option<i32> {
        self.native_level_signals(level, |s| s.best_neighbor_signal(block_pos(pos)))
    }
    /// Whether any neighbour powers the block at `pos` (`SignalGetter.hasNeighborSignal`),
    /// asking no side past the first that does. False where `signal` is None.
    pub(super) fn level_has_neighbor_signal(&self, level: LevelRef, pos: [i32; 3]) -> bool {
        self.native_level_signals(level, |s| s.has_neighbor_signal(block_pos(pos)))
            .unwrap_or(false)
    }
    /// `BlockState.isRedstoneConductor(level, pos)` for the block at `pos`, through the redstone
    /// engine's own query so the two never disagree. None for a position that isn't loaded, and
    /// as for `signal`.
    pub(super) fn level_is_redstone_conductor(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        let state = self.level_block_state(level, pos)?;
        self.native_level_signals(level, |s| s.is_redstone_conductor(state, block_pos(pos)))
    }
    /// `BlockState.isRedstoneConductor(level, pos)` for the block at `pos` in
    /// this game's own level, through the redstone engine's query
    /// ([`Self::level_is_redstone_conductor`]): an opening shulker box does
    /// not conduct, which the state's static flag alone cannot say. The flag
    /// answers where the level has no handle or the chunk is not held.
    pub(in crate::game) fn own_block_conducts_redstone(&self, pos: [i32; 3]) -> bool {
        let flag = self
            .res
            .behaviours()
            .facts(self.world.block(pos[0], pos[1], pos[2]))
            .flags
            & horizon_world::level::data::state_flags::CONDUCTOR
            != 0;
        let Some(level) = self.level(self.dim.id()) else {
            return flag;
        };
        self.level_is_redstone_conductor(level, pos).unwrap_or(flag)
    }
    /// Validate `level`, `pos` and `state` for a read-only block query on either side,
    /// guarding against nested queries.
    fn native_level_block_query<R>(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
        f: impl FnOnce(&World, bool) -> R,
    ) -> Result<R, mod_api::LevelReadError> {
        use std::cell::Cell;
        thread_local! {
            static IN_BLOCK_QUERY: Cell<bool> = const { Cell::new(false) };
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                IN_BLOCK_QUERY.with(|busy| busy.set(false));
            }
        }
        let entered = IN_BLOCK_QUERY.with(|busy| {
            if busy.get() {
                false
            } else {
                busy.set(true);
                true
            }
        });
        if !entered {
            return Err(mod_api::LevelReadError::Unavailable);
        }
        let _reset = Reset;

        let (world, authoritative) = if self.is_logical_server() {
            (self.native_level_world_result(level)?, true)
        } else {
            if !self.remote.as_ref().is_some_and(|r| r.logged_in) {
                return Err(mod_api::LevelReadError::Unavailable);
            }
            if !self.level_handle_current(level) {
                return Err(mod_api::LevelReadError::Stale);
            }
            let world = self
                .client_view_world(level)
                .ok_or(mod_api::LevelReadError::Unavailable)?;
            (world, false)
        };
        if !world.is_loaded_at(pos[0], pos[1], pos[2])
            || self.pack.assets.registry.state(state).is_none()
        {
            return Err(mod_api::LevelReadError::Unavailable);
        }
        Ok(f(world, authoritative))
    }
    /// `FireBlock.getIgniteOdds` and `getBurnOdds` for `state` at `pos` from `face`,
    /// through the same block-part -> `neoforge:flammable` data-map -> vanilla-table
    /// priority chain as fire spread.
    pub(super) fn level_fire_odds(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
        face: Direction,
    ) -> Result<(i32, i32), mod_api::LevelReadError> {
        self.native_level_block_query(level, pos, state, |world, authoritative| {
            let view = FireOddsView {
                game: self,
                world,
                level,
                dimension: super::Dim::from_id(level.dimension_id()).level(),
                authoritative,
                random: horizon_core::random::LegacyRandom::new(0),
            };
            self.res
                .behaviours()
                .fire_odds_read_only(&view, state, block_pos(pos), face)
        })
    }
    /// Whether `pos` is inside the world's height and its chunk is loaded
    /// (`Level.isLoaded`, which is false outside `isInValidBounds`): a block
    /// read or write there finds the world. False on a client or for a stale
    /// handle: the position is not loaded here. On a client, a chunk it holds is loaded
    /// (`ClientLevel.hasChunkAt`). API 381.
    pub(super) fn level_is_loaded(&self, level: LevelRef, pos: [i32; 3]) -> bool {
        self.native_level_read_world(level)
            .is_some_and(|w| w.is_loaded_at(pos[0], pos[1], pos[2]))
    }
    pub(super) fn level_has_item_capability(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        side: Option<mod_api::Direction>,
    ) -> Option<bool> {
        use mod_api::LevelHost;
        if !self.level_in_place(level) {
            return None;
        }
        super::native_level_signals::ReadLevel { game: self, level }.has_item_capability(pos, side)
    }
    /// Whether `pos` is inside a village (`ServerLevel.isVillage`: within one section of an
    /// occupied village POI section, using the same occupied POI sections as raid logic).
    /// Reads already-loaded chunks only, without loading chunks or adding tickets.
    pub(super) fn level_is_village(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Result<bool, mod_api::LevelReadError> {
        let world = self.native_level_world_result(level)?;
        if !world.is_loaded_at(pos[0], pos[1], pos[2]) {
            return Err(mod_api::LevelReadError::Unavailable);
        }
        let mobs: &[horizon_client::mobs::Mob] = if level.dimension() == self.dim.key() {
            &self.mobs
        } else {
            self.levels
                .parked_mobs_of(level.dimension_id())
                .ok_or(mod_api::LevelReadError::Stale)?
        };
        let centers = self.village_centers_for(world, mobs);
        Ok(horizon_gameplay::village_siege::is_village(&centers, pos))
    }
    /// The stored light of one layer at `pos` (`BlockAndLightGetter.getBrightness`), 0 to 15.
    /// None as for `block_state`: a position that isn't loaded has no light to read.
    pub(super) fn level_brightness(
        &self,
        level: LevelRef,
        layer: LightLayer,
        pos: [i32; 3],
    ) -> Option<i32> {
        // On a client, the level it shows or a level the server opened for viewing. On a server,
        // the level in place or parked (`native_level_world`).
        let world = self.native_level_view_world(level)?;
        world
            .is_loaded_at(pos[0], pos[1], pos[2])
            .then(|| world_brightness(world, layer, pos))
    }
    /// `BlockAndLightGetter.canSeeSky`: sky light is 15 (false without a sky layer).
    pub(super) fn level_can_see_sky(&self, level: LevelRef, pos: [i32; 3]) -> Option<bool> {
        let world = self.native_level_view_world(level)?;
        Some(super::native_viewed_levels::world_can_see_sky(world, pos))
    }
    /// `LevelReader.canSeeSkyFromBelowWater`: at and above the level's sea level `canSeeSky`;
    /// below it, the sky seen at sea level and nothing on the way down that dampens light but
    /// water, lava and bubble columns. The spawn rules' own scan. None on a client, for a stale
    /// handle and for a position that isn't loaded.
    pub(super) fn level_can_see_sky_from_below_water(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        let world = self.native_level_world(level)?;
        let [x, y, z] = pos;
        if !world.is_loaded_at(x, y, z) {
            return None;
        }
        let sea = self.level_sea_level(level)?;
        let facts = self.res.facts();
        Some(spawn_rules::sky_from_below_water(
            sea,
            y,
            |y| world_brightness(world, LightLayer::Sky, [x, y, z]) >= 15,
            |y| spawn_rules::lets_the_sky_through(facts, world.block(x, y, z)),
        ))
    }
    /// `LevelLightEngine.checkBlock` at `pos`, queued with the level's light edits: the next
    /// update asks a `dynamic_light` block's parts again (`ask_edited_light_emission`) and
    /// relights the cell, which `LightTables::differs` lets through for such a state set to
    /// itself. A check already queued there since the last ask queues nothing, as vanilla's
    /// queue is a set. False off the level in place, for a stale handle, on a client and for a
    /// position that isn't loaded.
    pub(super) fn level_check_light(&mut self, level: LevelRef, pos: [i32; 3]) -> bool {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return false;
        }
        let [x, y, z] = pos;
        let edits = &self.world.light_edits;
        if let Some(&i) = self.world.light_checks.get(&(x, y, z))
            && edits.get(i).is_some_and(|edit| edit.0 == (x, y, z))
        {
            return true;
        }
        self.world.light_checks.insert((x, y, z), edits.len());
        let state = self.world.block(x, y, z).0;
        self.world.light_edits.push(((x, y, z), state, state));
        true
    }
    /// The capability generation at `pos`, in an active or parked level. None for a stale
    /// handle, a client, an unloaded position and one outside build height.
    pub(super) fn level_capability_generation(
        &self,
        level: LevelRef,
        [x, y, z]: [i32; 3],
    ) -> Option<u64> {
        let world = self.native_level_world(level)?;
        (world.loaded(x, z) && world.shape.contains_y(y))
            .then(|| world.capability_generations.get((x, y, z)))
    }
    /// Moves the capability generation at `pos` on, at the root commit inside a transaction.
    /// False off the level in place, for a stale handle, on a client and for a position that
    /// isn't loaded.
    pub(super) fn level_invalidate_capabilities(
        &mut self,
        level: LevelRef,
        [x, y, z]: [i32; 3],
    ) -> bool {
        if !self.level_in_place(level)
            || !self.world.loaded(x, z)
            || !self.world.shape.contains_y(y)
        {
            return false;
        }
        self.after_commit_here(super::transactions::After::Capabilities((x, y, z)));
        true
    }
    /// Apply one brush stroke to the brushable block entity at `pos` on `face`
    /// (`BrushableBlockEntity.brush`), reusing [`Game::brush_block`] with an explicit tool and
    /// optional acting player. Returns `true` only on the completing tenth stroke.
    pub(super) fn level_brush_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        face: Direction,
        player: Option<PlayerRef>,
        tool: Option<&ItemStack>,
    ) -> bool {
        if !self.transactions.is_empty()
            || !self.native_level_write_allowed(level, pos)
            || self.dim.key() != level.dimension()
        {
            return false;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if !matches!(
            &*self.res.facts().get(state).name,
            "minecraft:suspicious_sand" | "minecraft:suspicious_gravel"
        ) || !matches!(
            self.world.block_entities.get(&(pos[0], pos[1], pos[2])),
            Some(horizon_client::containers::BlockEntity::Brushable(_))
        ) {
            return false;
        }
        let normal = face.normal();
        let Some(player) = player else {
            return self.brush_block(pos, normal, super::brush::BrushTool::Explicit(tool), false);
        };
        match self.player_handle_read(player) {
            Some(super::native_server::PlayerRead::Acting { body, .. })
                if body.is_some_and(|p| p.health.health() > 0.0) => {}
            Some(super::native_server::PlayerRead::Guest(guest))
                if !guest.dead && guest.dimension == self.dim.id() => {}
            _ => return false,
        }
        let mut completed = false;
        self.native_as_player_handle(player, |game| {
            completed =
                game.brush_block(pos, normal, super::brush::BrushTool::Explicit(tool), true);
        }) && completed
    }
    /// Whether `level` is a current handle on the server: what the world's own data (its
    /// respawn data and maps, shared by its levels) needs.
    fn native_world_data_allowed(&self, level: LevelRef) -> bool {
        self.is_logical_server() && self.level_handle_current(level)
    }
    /// `LevelData.getRespawnData`: the world spawn and its facing. None on a client, for a
    /// stale handle, and before the world has chosen its spawn.
    pub(super) fn level_respawn_data(&self, level: LevelRef) -> Option<RespawnData> {
        if !self.native_world_data_allowed(level) {
            return None;
        }
        let [yaw, pitch] = self.level.world_spawn_angle;
        Some(RespawnData {
            pos: self.level.world_spawn?,
            yaw,
            pitch,
        })
    }
    /// `/setworldspawn`'s write (`set_world_spawn`), for the Overworld's handle. False for
    /// another level, a stale handle, a client, a non-finite angle and a position outside the
    /// spawnable bounds.
    pub(super) fn level_set_respawn_data(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        yaw: f32,
        pitch: f32,
    ) -> bool {
        if !self.native_world_data_allowed(level)
            || level.dimension() != DimensionKey::OVERWORLD
            || !(yaw.is_finite() && pitch.is_finite())
            || self.level_in_spawnable_bounds(level, pos) != Some(true)
        {
            return false;
        }
        self.set_world_spawn(pos, [yaw, pitch]);
        true
    }
    /// For a client mod: filled map `id`'s saved data as this client holds it. None outside
    /// a client world, for an id no map has and for a map this client has not received.
    pub(super) fn map_data(&self, id: i32) -> Option<MapState> {
        self.maps.data.get(id).map(|map| MapState {
            center: map.center,
            scale: map.scale,
            dimension: map.dimension.clone(),
            locked: map.locked,
            tracking: map.tracking,
            unlimited: map.unlimited,
            colors: map.colors.clone(),
        })
    }
    /// For a client mod: a counter for map `id` that changes whenever its client data
    /// is created or changes. None in the same cases as `map_data`.
    pub(super) fn map_revision(&self, id: i32) -> Option<u64> {
        self.maps.data.get(id).map(|map| map.revision)
    }
    /// For a client mod: the 62 vanilla map base colours (`MAP_COLORS`) as ARGB, indexed
    /// by the upper six bits of a packed pixel. Transparent entry 0 stays 0; the rest are opaque.
    pub(super) fn map_palette(&self) -> Vec<u32> {
        let mut palette = horizon_client::blocks::MAP_COLORS.to_vec();
        for colour in &mut palette[1..] {
            *colour |= 0xFF00_0000;
        }
        palette
    }
    /// Map `id`'s saved data as it stands (`with_map`). None on a client, for a stale handle
    /// and for a map nothing made.
    pub(super) fn level_map_data(&self, level: LevelRef, id: i32) -> Option<MapState> {
        if !self.native_world_data_allowed(level) {
            return None;
        }
        self.with_map(id, |map| MapState {
            center: map.center,
            scale: map.scale,
            dimension: map.dimension.clone(),
            locked: map.locked,
            tracking: map.tracking,
            unlimited: map.unlimited,
            colors: map.colors.clone(),
        })
    }
    /// Repaint map `id` (`MapData::paint`). False for another length, a stale handle, a
    /// client, a map nothing made and a map whose pixels are all as given.
    pub(super) fn level_set_map_data(&mut self, level: LevelRef, id: i32, colors: &[u8]) -> bool {
        if !self.native_world_data_allowed(level) {
            return false;
        }
        self.map(id)
            .and_then(|mut map| map.paint(colors))
            .unwrap_or(false)
    }
    /// Reads the per-map mod data entry stored under `key` on map `id`.
    pub(super) fn level_map_custom_data(
        &self,
        level: LevelRef,
        id: i32,
        key: &str,
    ) -> Option<horizon_core::nbt::Compound> {
        if key.is_empty() || !self.level_handle_current(level) {
            return None;
        }
        if self.is_logical_server() {
            self.with_map(id, |map| map.custom_data.get(key).cloned())
                .flatten()
        } else {
            self.maps
                .data
                .get(id)
                .and_then(|map| map.custom_data.get(key).cloned())
        }
    }
    /// `MapItemSavedData.setLocked` for a mod's call (`set_locked`). False on a client, for a
    /// stale handle and a map nothing made; true otherwise, the flag set as given.
    pub(super) fn level_set_map_locked(&mut self, level: LevelRef, id: i32, locked: bool) -> bool {
        if !self.native_world_data_allowed(level) {
            return false;
        }
        match self.map(id) {
            Some(mut map) => {
                map.set_locked(locked);
                true
            }
            None => false,
        }
    }
    /// Writes or removes a per-map mod data entry under `key` on map `id`.
    pub(super) fn level_set_map_custom_data(
        &mut self,
        level: LevelRef,
        id: i32,
        key: &str,
        data: Option<horizon_core::nbt::Compound>,
    ) -> bool {
        if key.is_empty() || !self.native_world_data_allowed(level) {
            return false;
        }
        match self.map(id) {
            Some(mut map) => map.set_custom_data(key, data),
            None => false,
        }
    }
    /// `MapItem.create` for a mod's call: a new map in `level`'s dimension, centred on `center`
    /// as given, at `scale` with `colors`. None on a client, for a stale handle, a scale over 4
    /// and a colour list that is not 128 by 128.
    pub(super) fn level_new_map(
        &mut self,
        level: LevelRef,
        center: [i32; 2],
        scale: u8,
        colors: &[u8],
    ) -> Option<i32> {
        if !self.native_world_data_allowed(level) || scale > 4 || colors.len() != 128 * 128 {
            return None;
        }
        let mut data = crate::game::maps::MapData::fresh(0.0, 0.0, scale, level.dimension_id());
        data.center = center;
        data.colors.copy_from_slice(colors);
        Some(self.new_map_id(data))
    }
    /// Queue the level to be saved at the start of the next server tick. False for a stale
    /// handle and on a client.
    pub(super) fn level_request_save(&mut self, level: LevelRef) -> bool {
        if self.native_level_world(level).is_none() {
            return false;
        }
        self.levels
            .request_save(super::Dim::from_id(level.dimension_id()));
        true
    }
    /// Check the queue before accepting even a deferred request. A loaded chunk can
    /// have its ticks lent to a region, and aliased positions share the stored queue.
    fn scheduled_tick_pos(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        queue: &horizon_core::ticks::LevelTicks,
    ) -> Option<BlockPos> {
        if self.dim.key() != level.dimension() || !self.native_level_write_allowed(level, pos) {
            return None;
        }
        let (x, z) = self.block_ticks.alias().chunk(pos[0] >> 4, pos[2] >> 4);
        queue.chunk(ChunkPos::new(x, z))?;
        Some(block_pos(pos))
    }
    pub(super) fn level_schedule_block_tick(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        block: mod_api::BlockKey,
        delay: i32,
    ) -> bool {
        let Some(at) = self.scheduled_tick_pos(level, pos, &self.block_ticks.blocks) else {
            return false;
        };
        let Some(block) = super::api_values::behavior_block(block, self.res.behaviours()) else {
            return false;
        };
        self.after_commit_here(super::transactions::After::BlockTick(at, block, delay));
        true
    }
    pub(super) fn level_schedule_fluid_tick(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        fluid: mod_api::FluidKey,
        delay: i32,
    ) -> bool {
        let Some(at) = self.scheduled_tick_pos(level, pos, &self.block_ticks.fluids) else {
            return false;
        };
        let Some(fluid) = super::native_world_read::engine_fluid_kind(fluid) else {
            return false;
        };
        self.after_commit_here(super::transactions::After::FluidTick(at, fluid, delay));
        true
    }
    /// The due tick path for the block at `pos` now (`Behaviours::due_block_tick`). False for
    /// a refused write, a stale or parked handle, a client and an unloaded or out-of-height
    /// position.
    pub(super) fn level_block_tick(&mut self, level: LevelRef, pos: [i32; 3]) -> bool {
        if !self.native_level_tick_allowed(level, pos) {
            return false;
        }
        let at = block_pos(pos);
        self.with_level(|b, level, ticks| b.due_block_tick(level, ticks, at));
        let _ = self.process_level_events();
        true
    }
    /// The flow step of the fluid at `pos` now (`Behaviours::scheduled_fluid_tick`, the body of
    /// a due fluid tick). False as for `level_block_tick`.
    pub(super) fn level_fluid_tick(&mut self, level: LevelRef, pos: [i32; 3]) -> bool {
        if !self.native_level_tick_allowed(level, pos) {
            return false;
        }
        let at = block_pos(pos);
        self.with_level(|b, level, ticks| b.scheduled_fluid_tick(level, ticks, at));
        let _ = self.process_level_events();
        true
    }
    /// `tickChunk`'s random tick of `pos` now (`Behaviours::random_tick`). False as for
    /// `level_block_tick`.
    pub(super) fn level_block_random_tick(&mut self, level: LevelRef, pos: [i32; 3]) -> bool {
        if !self.native_level_tick_allowed(level, pos) {
            return false;
        }
        let at = block_pos(pos);
        self.with_level(|b, level, ticks| b.random_tick(level, ticks, at));
        let _ = self.process_level_events();
        true
    }
    /// Whether a tick may run at `pos`: a current handle of the level in place on the server,
    /// a loaded position inside the build height.
    fn native_level_tick_allowed(&self, level: LevelRef, pos: [i32; 3]) -> bool {
        self.native_world_data_allowed(level)
            && self.dim.key() == level.dimension()
            && self.world.loaded(pos[0], pos[2])
            && self.world.shape.contains_y(pos[1])
    }
    /// `ServerLevel.findLightningTargetAround` (`lightning_target`) for the column at `pos`,
    /// in the level in place. None for another level, a stale handle, a client and an
    /// unloaded column.
    pub(super) fn level_lightning_target(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<[i32; 3]> {
        if !self.native_world_data_allowed(level) || self.dim.key() != level.dimension() {
            return None;
        }
        self.lightning_target(pos[0], pos[2])
    }
    /// The lowest block `y` and the height of the level
    /// (`LevelHeightAccessor.getMinY`, `getHeight`). Reads any loaded server level
    /// or the client's current level. None for a stale handle, before client login,
    /// or for a dimension unavailable on this side. Does not load chunks. API 381.
    pub(super) fn level_height(&self, level: LevelRef) -> Option<(i32, i32)> {
        self.native_level_read_world(level)
            .map(|w| (w.shape.min_y, w.shape.height))
    }
    /// `Level.isInWorldBounds`: `pos` within 30,000,000 blocks on x and z and inside the level's
    /// build height. None as for `level_height`. Does not load chunks.
    pub(in crate::game) fn level_in_world_bounds(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        let (min_y, height) = self.level_height(level)?;
        Some(horizontal_in_bounds(pos) && pos[1] >= min_y && pos[1] < min_y.saturating_add(height))
    }
    /// `Level.isInSpawnableBounds`: 30,000,000 blocks on x and z, 20,000,000 on y. None as for
    /// `level_height`. Does not load chunks.
    pub(in crate::game) fn level_in_spawnable_bounds(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        self.native_level_read_world(level)?;
        Some(horizontal_in_bounds(pos) && (-20_000_000..20_000_000).contains(&pos[1]))
    }
    /// The ticks the server has run (`Level.getGameTime`), shared by every
    /// level as in vanilla. API 381.
    pub(super) fn level_game_time(&self, level: LevelRef) -> Option<i64> {
        self.native_level_read_world(level)?;
        Some(self.world.game_time)
    }
    /// The time of day in ticks (`Level.getOverworldClockTime`), shared by
    /// every level; it keeps counting past 24000. On a client, the synchronized
    /// Overworld clock, advanced at its server-supplied rate, even when the
    /// displayed dimension has a different default clock. API 381.
    pub(super) fn level_day_time(&self, level: LevelRef) -> Option<i64> {
        self.native_level_read_world(level)?;
        if self.is_logical_server() {
            Some(self.command_clock_time("minecraft:overworld"))
        } else {
            self.remote.as_ref().map(|r| r.overworld_clock_time())
        }
    }
    /// The time of the level's own clock (its dimension type's `default_clock`) in ticks: what the
    /// level's sky, spawning and beds go by, and what `/time` sets there. None for a level without
    /// a default clock, a stale handle and a client.
    pub(in crate::game) fn level_clock_time(&self, level: LevelRef) -> Option<i64> {
        self.native_level_read_world(level)?;
        if !self.is_logical_server() {
            return None;
        }
        let dim = super::Dim::from_id(level.dimension_id());
        self.dimension_type_of(dim).default_clock.as_ref()?;
        Some(self.command_clock_time(&self.level_clock_name(dim)))
    }
    /// The displayed client level's configured tick rate
    /// (`ClientLevel.tickRateManager().tickrate()`), including while frozen.
    pub(super) fn level_tick_rate(
        &self,
        level: LevelRef,
    ) -> Result<Option<f32>, mod_api::LevelReadError> {
        if self.native_client_level() != Some(level) {
            return Ok(None);
        }
        Ok(Some(self.clock.rate()))
    }
}

/// `Level.isInWorldBoundsHorizontal`: x and z inside the 30,000,000-block limit.
fn horizontal_in_bounds(pos: [i32; 3]) -> bool {
    (-30_000_000..30_000_000).contains(&pos[0]) && (-30_000_000..30_000_000).contains(&pos[2])
}

#[cfg(test)]
mod tests {
    use super::super::api_values::TryIntoApi;
    use super::super::{Dim, native_entity_refs::tests::with_game};
    use horizon_client::chunk::Chunk;
    use horizon_core::geometry::Direction;
    use horizon_core::position::BlockPos;
    use mod_api::BlockUpdateFlags;
    use mod_api::{ChunkRef, LevelRef, LightLayer, WorldEpoch};
    use std::sync::{Arc, Mutex};

    #[test]
    #[ignore = "daily"]
    fn client_host_map_reads_client_maps_and_palette() {
        use mod_api::prelude::ClientViewClientHost;
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Setup);
            let id = 12;
            assert_eq!(ClientViewClientHost::map_data(game, id), None);

            let mut map = crate::game::maps::MapData::fresh(0.0, 0.0, 0, "minecraft:overworld");
            map.locked = true;
            map.colors[3 + 4 * 128] = 34;
            game.maps.data.insert(id, map);

            let read = ClientViewClientHost::map_data(game, id).unwrap();
            assert_eq!((read.center, read.scale), ([0, 0], 0));
            assert_eq!(read.dimension, "minecraft:overworld");
            assert_eq!(
                (read.locked, read.tracking, read.unlimited),
                (true, true, false)
            );
            assert_eq!(read.colors.len(), 128 * 128);
            assert_eq!(read.colors[3 + 4 * 128], 34);
            assert_eq!(ClientViewClientHost::map_data(game, id + 1), None);

            let palette = ClientViewClientHost::map_palette(game);
            assert_eq!(palette.len(), 62);
            assert_eq!(
                (palette[0], palette[1], palette[34], palette[61]),
                (0, 0xFF7F_B238, 0xFF81_5631, 0xFF7F_A796)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn review_climate_literals() {
        with_game(|game| {
            let level = game.level("minecraft:overworld").unwrap();
            for (name, temperature, downfall, precipitation, frozen) in [
                ("plains", 0.8, 0.4, true, false),
                ("desert", 2.0, 0.0, false, false),
                ("snowy_plains", 0.0, 0.5, true, false),
                ("ocean", 0.5, 0.5, true, false),
                ("frozen_ocean", 0.0, 0.5, true, true),
            ] {
                let actual = game
                    .level_biome_properties(level, &format!("minecraft:{name}"))
                    .unwrap();
                assert_eq!(
                    actual,
                    mod_api::BiomeProperties {
                        temperature,
                        downfall,
                        has_precipitation: precipitation,
                        frozen
                    },
                    "{name}"
                );
            }
            for id in ["minecraft:no_such_biome", "", "!malformed::id"] {
                assert_eq!(game.level_biome_properties(level, id), None);
            }
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            assert_eq!(game.level_biome_properties(stale, "minecraft:plains"), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_with_its_own_clock_counts_apart_from_the_overworlds() {
        with_game(|game| {
            game.world.day_time = 100;
            game.enter_level(Dim::End).unwrap();
            assert_eq!(game.active_clock(), "minecraft:the_end");
            assert_eq!(game.world.day_time, 0, "the End's clock has its own total");
            game.world.day_time = 50;
            assert_eq!(game.command_clock_time("minecraft:overworld"), 100);
            game.enter_level(Dim::Nether).unwrap();
            assert_eq!(
                game.world.day_time, 100,
                "a level without a clock follows the Overworld's"
            );
            assert_eq!(game.command_clock_time("minecraft:the_end"), 50);
            game.enter_level(Dim::Overworld).unwrap();
            assert_eq!(game.world.day_time, 100);
        });
    }

    #[test]
    fn biome_search_budget_bounds_columns_and_heights_before_sampling() {
        use mod_api::BiomeSearch;
        let allowed = |radius, horizontal, vertical, height| {
            super::biome_search_within_budget(
                BiomeSearch::new([i32::MIN, i32::MAX, i32::MAX], radius, horizontal, vertical),
                height,
            )
        };
        assert!(allowed(0, 1, i32::MAX, 384));
        assert!(allowed(i32::MAX, i32::MAX, i32::MAX, 384));
        assert!(allowed(127, 1, i32::MAX, 256));
        assert!(!allowed(128, 1, i32::MAX, 256));
        assert!(allowed(15, 1, 4, 256));
        assert!(!allowed(16, 1, 4, 256));
        assert!(!allowed(i32::MAX, 1, 1, i32::MAX));
        for (radius, horizontal, vertical, height) in [
            (-1, 1, 1, 384),
            (0, 0, 1, 384),
            (0, -1, 1, 384),
            (0, 1, 0, 384),
            (0, 1, -1, 384),
            (0, 1, 1, 0),
        ] {
            assert!(!allowed(radius, horizontal, vertical, height));
        }
    }

    /// A logical server with its worker queue running rather than the
    /// title-screen streamer's paused placeholder.
    fn with_chunk_streaming(test: impl FnOnce(&mut super::Game<'_>)) {
        with_game(|game| {
            game.options.headless = true;
            game.streaming.paused = false;
            game.streaming.mesh = false;
            game.streaming.radius = 0;
            test(game);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_transform_preview_preserves_state_and_marks_simulation() {
        use super::super::native_guest_turn_tests::with_guests;
        use horizon_client::items::ItemStack;
        use mod_api::{BlockHit, BlockToolModificationEvent, Flow, Hand, Host};

        struct Observer(Arc<Mutex<Vec<bool>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn block_tool_modification(
                &self,
                _: &dyn Host,
                event: &mut BlockToolModificationEvent<'_>,
            ) -> Flow {
                self.0.lock().unwrap().push(event.tool.simulated);
                Flow::Continue
            }
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![mod_api::ModEntry::new(
            "preview_test",
            Box::new(Observer(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_guests(|game| {
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let pos = [0, 64, 0];
                let log = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:oak_log")
                    .unwrap();
                game.world.set(pos[0], pos[1], pos[2], log).unwrap();
                let tool = ItemStack::new("minecraft:iron_axe", 1);
                {
                    let value = Some(tool.clone());
                    game.lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |g| g.inventory[0] = value);
                }
                let player = game.player(12).unwrap();
                let level = game.level(game.dim.id()).unwrap();
                let hit = BlockHit::new([0.5, 65.0, 0.5], [0, 1, 0], false);
                let preview = level
                    .block_transform(
                        game,
                        player,
                        Hand::Main,
                        &tool.try_into_api().unwrap(),
                        pos,
                        hit,
                    )
                    .unwrap();
                let stripped = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stripped_oak_log")
                    .unwrap();
                assert_eq!(preview.state, stripped.try_into_api().unwrap());
                assert_eq!(preview.durability, 1);
                assert_eq!(game.world.block(pos[0], pos[1], pos[2]), log);
                assert_eq!(
                    game.lan.as_ref().unwrap().hub.guests[0].inventory[0],
                    Some(tool.clone())
                );
                assert!(
                    level
                        .block_transform(
                            game,
                            player,
                            Hand::Main,
                            &tool.try_into_api().unwrap(),
                            [16, 64, 0],
                            hit
                        )
                        .is_none()
                );
                game.as_guest(12, |game| {
                    let hit = super::super::Hit {
                        pos,
                        face: hit.face,
                        point: hit.point,
                        inside: hit.inside,
                    };
                    assert!(game.use_block_transformer(&tool, &hit).unwrap());
                })
                .unwrap();
                assert_eq!(game.world.block(pos[0], pos[1], pos[2]), stripped);
                assert_eq!(
                    game.lan.as_ref().unwrap().hub.guests[0].inventory[0]
                        .as_ref()
                        .unwrap()
                        .damage,
                    1
                );
            })
        });
        assert_eq!(*heard.lock().unwrap(), vec![true, false]);
    }

    #[test]
    #[ignore = "daily"]
    fn shared_level_signal_dispatches_and_clamps_part_output() {
        use mod_api::Host;

        mod_platform::__private::part_tests::signal_game_thread();
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let y = game.world.bottom_y() + 1;
            let glass = game
                .pack
                .assets
                .registry
                .default_state("minecraft:glass")
                .unwrap();
            game.world.set(1, y, 1, glass).unwrap();
            let level = game.level(game.dim.id()).unwrap();
            let host: &dyn Host = game;
            assert_eq!(level.signal(host, [1, y, 1], Direction::East), Some(15));
            assert_eq!(
                level.direct_signal(host, [1, y, 1], Direction::East),
                Some(0)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn shared_level_signal_reads_live_comparator_and_refuses_other_levels() {
        use mod_api::Host;

        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let y = game.world.bottom_y() + 1;
            let registry = &game.pack.assets.registry;
            let redstone = registry.default_state("minecraft:redstone_block").unwrap();
            game.world.set(1, y, 1, redstone).unwrap();
            let comparator = registry.default_state("minecraft:comparator").unwrap();
            let mut comparator_state = registry.state(comparator).unwrap().clone();
            comparator_state
                .properties
                .insert("powered".into(), "true".into());
            comparator_state
                .properties
                .insert("facing".into(), "east".into());
            let comparator = registry.resolve(&comparator_state).unwrap();
            game.world.set(4, y, 4, comparator).unwrap();
            game.block_ticks
                .comparator_outputs
                .insert(BlockPos::new(4, y, 4), 9);
            let level = game.level(game.dim.id()).unwrap();
            let host: &dyn Host = game;
            assert_eq!(level.signal(host, [1, y, 1], Direction::East), Some(15));
            assert_eq!(level.best_neighbor_signal(host, [2, y, 1]), Some(15));
            assert!(level.has_neighbor_signal(host, [2, y, 1]));
            assert_eq!(level.signal(host, [4, y, 4], Direction::East), Some(9));
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            let other = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
            for unavailable in [stale, other] {
                assert_eq!(unavailable.signal(host, [1, y, 1], Direction::East), None);
                assert!(!unavailable.has_neighbor_signal(host, [2, y, 1]));
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn respawn_data_maps_and_ticks_write_through_the_handle_and_refuse_others() {
        with_game(|game| {
            let level = game.level("minecraft:overworld").unwrap();
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);

            // RespawnData.of: the yaw wraps to -180..180 and the pitch clamps to -90..90.
            assert!(level.set_respawn_data(game, [10, 70, -4], 270.0, 120.0));
            let data = level.respawn_data(game).unwrap();
            assert_eq!(data.pos, [10, 70, -4]);
            assert_eq!((data.yaw, data.pitch), (-90.0, 90.0));
            assert_eq!(
                game.level.world_spawn,
                Some([10, 70, -4]),
                "level.dat's spawn"
            );
            assert!(
                !nether.set_respawn_data(game, [0, 64, 0], 0.0, 0.0),
                "Overworld only"
            );
            assert!(!level.set_respawn_data(game, [0, 64, 0], f32::NAN, 0.0));
            assert!(!level.set_respawn_data(game, [30_000_001, 64, 0], 0.0, 0.0));
            assert!(!stale.set_respawn_data(game, [0, 64, 0], 0.0, 0.0));
            assert_eq!(stale.respawn_data(game), None);
            assert_eq!(
                level.respawn_data(game).unwrap().pos,
                [10, 70, -4],
                "refusals change nothing"
            );

            // A map repainted through the handle reads back and is marked to save and redraw.
            let fresh = crate::game::maps::MapData::fresh(0.0, 0.0, 0, "minecraft:overworld");
            let id = game.new_map_id(fresh);
            let mut colors = level.map_data(game, id).unwrap().colors;
            assert_eq!(colors.len(), 128 * 128);
            colors[5 + 2 * 128] = 34;
            assert!(level.set_map_data(game, id, &colors));
            assert!(
                !level.set_map_data(game, id, &colors),
                "nothing left to change"
            );
            assert!(!level.set_map_data(game, id, &colors[..10]));
            let read = level.map_data(game, id).unwrap();
            assert_eq!(read.colors[5 + 2 * 128], 34);
            assert_eq!((read.center, read.scale), ([0, 0], 0));
            assert_eq!(stale.map_data(game, id), None);
            assert!(!stale.set_map_data(game, id, &colors));
            assert_eq!(level.map_data(game, i32::MAX), None, "a map nothing made");

            // The locked flag changes alone: the pixels stay; refusals change nothing.
            assert!(level.set_map_locked(game, id, true));
            assert!(
                level.set_map_locked(game, id, true),
                "already locked is still true"
            );
            let locked = level.map_data(game, id).unwrap();
            assert_eq!((locked.locked, locked.colors[5 + 2 * 128]), (true, 34));
            assert!(!stale.set_map_locked(game, id, false));
            assert!(
                !level.set_map_locked(game, i32::MAX, false),
                "a map nothing made"
            );
            assert!(level.map_data(game, id).unwrap().locked);
            // A new map keeps the centre, scale and colours it is given, in the level's dimension.
            let mut painted = vec![0u8; 128 * 128];
            painted[7 + 3 * 128] = 52;
            let made = level.new_map(game, [64, -64], 2, &painted).unwrap();
            assert_ne!(made, id);
            let new = level.map_data(game, made).unwrap();
            assert_eq!(new.center, [64, -64]);
            assert_eq!(
                (new.scale, new.dimension.as_str()),
                (2, "minecraft:overworld")
            );
            assert_eq!((new.colors[7 + 3 * 128], new.locked), (52, false));
            assert_eq!(
                level.new_map(game, [0, 0], 5, &painted),
                None,
                "scale over 4"
            );
            assert_eq!(level.new_map(game, [0, 0], 0, &painted[..10]), None);
            assert_eq!(stale.new_map(game, [0, 0], 0, &painted), None);

            // Ticks run only in the level in place, at a loaded position inside its height.
            let height = level.height(game).unwrap();
            assert!(!level.block_tick(game, [0, height.0, 0]));
            assert!(!level.block_random_tick(game, [0, height.0, 0]));
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            assert!(level.block_tick(game, [0, height.0, 0]));
            assert!(level.block_random_tick(game, [0, height.0, 0]));
            assert!(
                !level.block_tick(game, [0, height.0 - 1, 0]),
                "below the world"
            );
            assert!(
                !level.block_random_tick(game, [1_000_000, 64, 1_000_000]),
                "unloaded"
            );
            assert!(!stale.block_tick(game, [0, height.0, 0]));
            assert!(
                !nether.block_random_tick(game, [0, height.0, 0]),
                "a level not in place"
            );
            assert_eq!(stale.can_see_sky(game, [0, height.0, 0]), None);
            assert_eq!(stale.line_of_sight(game, [0.5; 3], [4.5, 0.5, 0.5]), None);
            assert_eq!(stale.lightning_target(game, [0, 64, 0]), None);
            assert_eq!(nether.lightning_target(game, [0, 64, 0]), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn loaded_chunks_lists_the_level_in_order_without_loading() {
        with_game(|game| {
            let level = game.level("minecraft:overworld").unwrap();
            let before = level.loaded_chunks(game).unwrap().len();
            for pos in [(2, -1), (0, 5), (0, -3)] {
                game.world
                    .chunks
                    .insert(pos, Arc::new(Chunk::empty(pos.0, pos.1)));
            }
            let chunks = level.loaded_chunks(game).unwrap();
            assert_eq!(chunks.len(), before + 3);
            let positions: Vec<[i32; 2]> = chunks.iter().map(|chunk| chunk.pos()).collect();
            assert!(
                positions.windows(2).all(|pair| pair[0] <= pair[1]),
                "ordered"
            );
            assert!(positions.contains(&[0, -3]) && positions.contains(&[2, -1]));
            let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
            assert_eq!(nether.loaded_chunks(game), None, "not opened yet");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn bounds_reads_follow_the_level_without_loading_chunks() {
        with_game(|game| {
            let level = game.level("minecraft:overworld").unwrap();
            let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
            assert_eq!(level.in_world_bounds(game, [0, 64, 0]), Some(true));
            assert_eq!(level.in_world_bounds(game, [0, -65, 0]), Some(false));
            assert_eq!(level.in_world_bounds(game, [0, 320, 0]), Some(false));
            assert_eq!(
                level.in_world_bounds(game, [30_000_000, 64, 0]),
                Some(false)
            );
            assert_eq!(level.in_world_bounds(game, [0, i32::MAX, 0]), Some(false));
            assert_eq!(level.in_spawnable_bounds(game, [0, 320, 0]), Some(true));
            assert_eq!(
                level.in_spawnable_bounds(game, [29_999_999, 19_999_999, -30_000_000]),
                Some(true)
            );
            assert_eq!(
                level.in_spawnable_bounds(game, [0, 20_000_000, 0]),
                Some(false)
            );
            assert_eq!(
                nether.in_world_bounds(game, [0, 64, 0]),
                None,
                "not opened yet"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn world_border_reads_refuse_stale_and_unopened_levels() {
        with_game(|game| {
            let level = game.level("minecraft:overworld").unwrap();
            game.border.set_center([12.0, -8.0]);
            game.border.set_size(40.0);
            assert_eq!(level.world_border(game), Some([-8.0, -28.0, 32.0, 12.0]));
            let stale_epoch = WorldEpoch::new(level.epoch().get() + 1);
            let stale = LevelRef::new(stale_epoch, level.dimension());
            assert_eq!(stale.world_border(game), None);
            assert_eq!(stale.world_border_damage(game), None);
            assert_eq!(stale.world_border_warning(game), None);
            let unopened = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
            assert_eq!(unopened.world_border(game), None);
            assert_eq!(unopened.world_border_damage(game), None);
            assert_eq!(unopened.world_border_warning(game), None);
            game.border.set_center([0.0, 0.0]);
            assert_eq!(level.world_border(game), Some([-20.0, -20.0, 20.0, 20.0]));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn height_reads_server_levels_and_the_joined_client_level() {
        use super::super::execution_role::ExecutionRole;
        use horizon_client::chunk::LevelShape;
        use horizon_protocol::connection::Pipe;
        use mod_api::Host;

        with_game(|game| {
            let overworld = game.level("minecraft:overworld").unwrap();
            let nether = LevelRef::new(overworld.epoch(), mod_api::DimensionKey::NETHER);
            assert_eq!(overworld.height(game), Some((-64, 384)));
            assert_eq!(nether.height(game), None, "not opened yet");
            game.enter_level(Dim::Nether).unwrap();
            assert_eq!(nether.height(game), Some((0, 256)));
            assert_eq!(overworld.height(game), Some((-64, 384)), "parked level");
            game.enter_level(Dim::Overworld).unwrap();

            game.options.execution_role = ExecutionRole::Client;
            game.options.dedicated = None;
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "HeightReadTest").unwrap();
            assert!(game.level("minecraft:overworld").is_none());
            assert_eq!(overworld.height(game), None, "not logged in");
            game.remote.as_mut().unwrap().logged_in = true;
            game.world.shape = LevelShape::new(-128, 512, 512, true, false).unwrap();
            let level = game.level("minecraft:overworld").unwrap();
            let host: &dyn Host = game;
            assert_eq!(level.height(host), Some((-128, 512)), "client's own shape");
            assert_eq!(
                nether.height(host),
                None,
                "parked server level is not visible"
            );
            assert!(host.level("minecraft:the_nether").is_none());
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            assert_eq!(stale.height(host), None);
            game.remote.as_mut().unwrap().logged_in = false;
            assert_eq!(level.height(game), None, "logged out");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn block_state_reads_stored_ids_and_refuses_unloaded_positions() {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let bottom = game.world.bottom_y();
            let top = game.world.top_y();
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let stairs = registry.default_state("minecraft:oak_stairs").unwrap();
            let air = registry.default_state("minecraft:air").unwrap();
            for (pos, expected) in [([0, bottom, 0], stone), ([15, top - 1, 15], stairs)] {
                game.world.set(pos[0], pos[1], pos[2], expected).unwrap();
                assert_eq!(
                    level.block_state(game, pos),
                    Some(expected.try_into_api().unwrap())
                );
            }
            assert_eq!(
                level.block_state(game, [1, bottom, 1]),
                Some(air.try_into_api().unwrap())
            );
            assert_eq!(level.block_state(game, [16, bottom, 0]), None);
            assert_eq!(level.block_state(game, [0, bottom - 1, 0]), None);
            assert_eq!(level.block_state(game, [0, top, 0]), None);
        });
    }

    /// `FlowingFluid.getFlow`: water one level below a source beside it flows away from the
    /// source, normalized; so does the source, toward it; a source with only air on stone
    /// around it, and air, have none.
    #[test]
    #[ignore = "daily"]
    fn fluid_flow_reads_the_current_that_pushes_entities() {
        use mod_api::Vec3;

        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let water = registry.default_state("minecraft:water").unwrap();
            let mut state = registry.state(water).unwrap().clone();
            state.properties.insert("level".into(), "1".into());
            let flowing = registry.resolve(&state).unwrap();
            let y = game.world.bottom_y() + 1;
            for x in 0..16 {
                for z in 0..16 {
                    game.world.set(x, y - 1, z, stone).unwrap();
                }
            }
            game.world.set(1, y, 1, water).unwrap();
            game.world.set(2, y, 1, flowing).unwrap();
            game.world.set(8, y, 8, water).unwrap();
            let east = Some(Vec3::new(1.0, 0.0, 0.0));
            assert_eq!(level.fluid_flow(game, [2, y, 1]), east);
            assert_eq!(level.fluid_flow(game, [1, y, 1]), east);
            assert_eq!(level.fluid_flow(game, [8, y, 8]), Some(Vec3::ZERO));
            assert_eq!(level.fluid_flow(game, [5, y, 5]), Some(Vec3::ZERO));
            assert_eq!(level.fluid_flow(game, [16, y, 0]), None);
        });
    }

    /// `can_see_sky_from_below_water` is the spawn rules' scan down from sea level: kelp stops
    /// it, a bubble column (`liquid()`) and water don't, and the block at the position itself
    /// isn't scanned; at and above sea level it is `can_see_sky`. A position that isn't loaded
    /// and a stale handle read None.
    #[test]
    #[ignore = "daily"]
    fn the_sky_from_below_water_stops_at_kelp_and_not_at_a_bubble_column() {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let sea = level.sea_level(game).unwrap();
            let registry = &game.pack.assets.registry;
            let water = registry.default_state("minecraft:water").unwrap();
            let kelp = registry.default_state("minecraft:kelp").unwrap();
            let column = registry.default_state("minecraft:bubble_column").unwrap();
            for x in 0..3 {
                for y in sea - 12..sea {
                    game.world.set(x, y, 0, water).unwrap();
                }
            }
            game.world.set(0, sea - 8, 0, kelp).unwrap();
            game.world.set(1, sea - 8, 0, column).unwrap();
            assert_eq!(level.can_see_sky(game, [0, sea, 0]), Some(true));
            let below = |x, y| level.can_see_sky_from_below_water(game, [x, y, 0]);
            assert_eq!(below(0, sea - 12), Some(false), "kelp stops the scan");
            assert_eq!(
                below(1, sea - 12),
                Some(true),
                "a bubble column is liquid()"
            );
            assert_eq!(below(2, sea - 12), Some(true), "open water");
            assert_eq!(below(0, sea - 8), Some(true), "the kelp's own position");
            assert_eq!(below(0, sea + 4), Some(true), "above sea level");
            assert_eq!(below(1_000_000, sea - 12), None, "not loaded");
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            assert_eq!(
                stale.can_see_sky_from_below_water(game, [2, sea - 12, 0]),
                None
            );
        });
    }

    /// A stone floor under chunk (0, 0) at `y - 1` and the standing level `y` returned, with
    /// `fluids` placed `dy` blocks above it: each a block id and its `level` property (0 is a
    /// source).
    fn pool(game: &mut super::super::Game<'_>, fluids: &[([i32; 3], &str, &str)]) -> i32 {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let y = game.world.bottom_y() + 1;
        for x in 0..16 {
            for z in 0..16 {
                game.world.set(x, y - 1, z, stone).unwrap();
            }
        }
        for &([x, dy, z], name, level) in fluids {
            let mut state = registry
                .state(registry.default_state(name).unwrap())
                .unwrap()
                .clone();
            state.properties.insert("level".into(), level.into());
            game.world
                .set(x, y + dy, z, registry.resolve(&state).unwrap())
                .unwrap();
        }
        y
    }

    /// Vanilla's fluid facts at a position, each against a value worked out by hand: water's 5
    /// and lava's 30 ticks (10 where lava flows fast), an empty fluid's 0, a source 8/9 high
    /// under air and a full block under water, flowing water of level 5 a third high, the
    /// camera's full block under a sturdy ceiling, and what water and lava replace.
    #[test]
    #[ignore = "daily"]
    fn fluid_queries_answer_vanilla_values_at_a_position() {
        use mod_api::{Direction, Host};

        with_game(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let y = pool(
                game,
                &[
                    ([1, 0, 1], "minecraft:water", "0"),
                    ([1, 0, 4], "minecraft:water", "0"),
                    ([1, 1, 4], "minecraft:water", "0"),
                    ([1, 0, 7], "minecraft:water", "5"),
                    ([1, 0, 10], "minecraft:lava", "0"),
                    ([1, 0, 12], "minecraft:lava", "5"),
                ],
            );
            let stone = game.pack.assets.registry.default_state("minecraft:stone");
            game.world.set(1, y + 1, 1, stone.unwrap()).unwrap();
            let (water, flowing_water, lava, flowing_lava, empty) = {
                let host: &dyn Host = game;
                let key = |id| host.fluid_key(id).unwrap();
                (
                    key("minecraft:water"),
                    key("minecraft:flowing_water"),
                    key("minecraft:lava"),
                    key("minecraft:flowing_lava"),
                    key("minecraft:empty"),
                )
            };
            let tank_only = game.fluid_key("horizon:definition_test").unwrap();
            let host: &dyn Host = game;
            let at = |x, y, z| [x, y, z];

            // `Fluid.getTickDelay`: water 5 and lava 30 in the Overworld, a flowing form as its source.
            for (fluid, delay) in [
                (water, 5),
                (flowing_water, 5),
                (lava, 30),
                (flowing_lava, 30),
                (empty, 0),
            ] {
                assert_eq!(
                    level.fluid_tick_delay(host, fluid, at(1, y, 1)),
                    Some(delay)
                );
            }
            assert_eq!(level.fluid_tick_delay(host, tank_only, at(1, y, 1)), None);
            assert_eq!(level.fluid_tick_delay(host, water, at(16, y, 0)), None);
            let height = level.height(host).unwrap();
            assert_eq!(
                level.fluid_tick_delay(host, water, at(1, height.0, 1)),
                Some(5)
            );
            assert_eq!(
                level.fluid_tick_delay(host, water, at(1, height.0 - 1, 1)),
                None
            );

            // The surface: 8/9 under air, a full block under the same fluid, `amount / 9` flowing.
            let ninth = |n: f32| n / 9.0;
            assert_eq!(level.fluid_height(host, at(1, y, 4)), Some(1.0));
            assert_eq!(level.fluid_height(host, at(1, y + 1, 4)), Some(ninth(8.0)));
            assert_eq!(level.fluid_height(host, at(1, y, 7)), Some(ninth(3.0)));
            assert_eq!(level.fluid_height(host, at(1, y, 9)), Some(0.0));
            assert_eq!(level.fluid_height(host, at(16, y, 0)), None);
            // The camera sees a source under a sturdy block as full, and nothing else differently.
            assert_eq!(level.fluid_height_for_camera(host, at(1, y, 1)), Some(1.0));
            assert_eq!(level.fluid_height(host, at(1, y, 1)), Some(ninth(8.0)));
            assert_eq!(
                level.fluid_height_for_camera(host, at(1, y + 1, 4)),
                Some(ninth(8.0))
            );
            assert_eq!(
                level.fluid_height_for_camera(host, at(1, y, 7)),
                Some(ninth(3.0))
            );

            // Water gives way to lava flowing down only, lava to water from 4/9 of a block high.
            let replaced = |fluid, x, z, direction| {
                level.fluid_can_be_replaced_with(host, at(x, y, z), fluid, direction)
            };
            assert_eq!(replaced(lava, 1, 1, Direction::Down), Some(true));
            assert_eq!(replaced(lava, 1, 1, Direction::East), Some(false));
            assert_eq!(replaced(water, 1, 1, Direction::Down), Some(false));
            assert_eq!(replaced(flowing_water, 1, 10, Direction::East), Some(true));
            assert_eq!(replaced(flowing_water, 1, 12, Direction::East), Some(false));
            assert_eq!(replaced(lava, 1, 10, Direction::East), Some(false));
            assert_eq!(replaced(water, 1, 9, Direction::Up), Some(true));
            assert_eq!(replaced(tank_only, 1, 9, Direction::Up), Some(false));
            assert_eq!(
                level.fluid_can_be_replaced_with(host, at(16, y, 0), water, Direction::Down),
                None
            );
        });
    }

    /// Lava flows fast in the Nether: the delay follows the level's own dimension.
    #[test]
    #[ignore = "daily"]
    fn lava_ticks_every_ten_in_a_fast_lava_level() {
        use mod_api::Host;

        with_game(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let y = pool(game, &[]);
            game.world.fast_lava = true;
            let host: &dyn Host = game;
            let delay = |id| level.fluid_tick_delay(host, host.fluid_key(id).unwrap(), [1, y, 1]);
            assert_eq!(delay("minecraft:lava"), Some(10));
            assert_eq!(delay("minecraft:flowing_lava"), Some(10));
            assert_eq!(delay("minecraft:water"), Some(5));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn scheduled_ticks_keep_the_first_deadline_and_run_the_matching_type() {
        use horizon_core::position::ChunkPos;

        with_game(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let y = pool(game, &[([8, 0, 8], "minecraft:water", "0")]);
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            let registry = &game.pack.assets.registry;
            let off = registry.default_state("minecraft:redstone_lamp").unwrap();
            let mut lit = registry.state(off).unwrap().clone();
            lit.properties.insert("lit".into(), "true".into());
            let on = registry.resolve(&lit).unwrap();
            game.world.set(3, y, 3, on).unwrap();

            let lamp = game.block_key("minecraft:redstone_lamp").unwrap();
            let stone = game.block_key("minecraft:stone").unwrap();
            let water = game.fluid_key("minecraft:water").unwrap();
            let flowing = game.fluid_key("minecraft:flowing_water").unwrap();
            game.world.game_time = 100;
            assert!(level.schedule_block_tick(game, [3, y, 3], stone, 0));
            assert!(level.schedule_block_tick(game, [3, y, 3], lamp, 3));
            assert!(level.schedule_block_tick(game, [3, y, 3], lamp, 0));
            assert!(level.schedule_fluid_tick(game, [8, y, 8], water, 5));
            assert!(level.schedule_fluid_tick(game, [8, y, 8], flowing, 0));

            // Let the fixture's single chunk tick without a player or ticket radius.
            let step = |game: &mut super::super::Game<'_>, time| {
                game.world.game_time = time;
                game.with_level(|b, world, ticks| {
                    ticks.begin_handling_tick();
                    for fluids in [false, true] {
                        let queue = if fluids {
                            &mut ticks.fluids
                        } else {
                            &mut ticks.blocks
                        };
                        queue.begin_tick(time, 65536, |_| true).unwrap();
                        while b.scheduled_step(world, ticks, fluids) {}
                        b.scheduled_finish(ticks, fluids);
                    }
                    ticks.end_handling_tick();
                });
            };
            step(game, 102);
            assert_eq!(game.world.block(3, y, 3), on);
            step(game, 103);
            assert_eq!(game.world.block(3, y, 3), off);
            step(game, 104);
            assert_eq!(level.fluid_state(game, [9, y, 8]).unwrap().amount, 0);
            step(game, 105);
            assert_eq!(level.fluid_state(game, [9, y, 8]).unwrap().amount, 7);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn scheduled_ticks_publish_only_on_root_commit() {
        use horizon_core::position::ChunkPos;

        with_game(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let pos = [8, pool(game, &[]), 8];
            let chunk = ChunkPos::new(0, 0);
            game.block_ticks.add_empty_chunk(chunk).unwrap();
            let block = game.block_key("minecraft:sand").unwrap();
            let water = game.fluid_key("minecraft:water").unwrap();
            let queued = |game: &super::super::Game<'_>| {
                [&game.block_ticks.blocks, &game.block_ticks.fluids].map(|ticks| {
                    ticks
                        .chunk(chunk)
                        .unwrap()
                        .pack(game.world.game_time)
                        .first()
                        .map(|tick| tick.delay)
                })
            };
            for commit in [false, true] {
                let outer = game.transaction_open();
                let inner = game.transaction_open();
                assert!(level.schedule_block_tick(game, pos, block, 2));
                assert!(level.schedule_fluid_tick(game, pos, water, 5));
                game.transaction_close(&inner, true);
                assert_eq!(queued(game), [None, None]);
                game.transaction_close(&outer, commit);
                if commit {
                    assert_eq!(queued(game), [Some(2), Some(5)]);
                } else {
                    assert_eq!(queued(game), [None, None]);
                }
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn scheduled_ticks_refuse_unavailable_targets_without_loading_chunks() {
        use horizon_core::position::ChunkPos;

        with_game(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
            let y = pool(game, &[]);
            let here = [8, y, 8];
            let block = game.block_key("minecraft:sand").unwrap();
            let water = game.fluid_key("minecraft:water").unwrap();
            let tank = game.fluid_key("horizon:definition_test").unwrap();
            let refused = |game: &mut super::super::Game<'_>, target: LevelRef, pos| {
                assert!(!target.schedule_block_tick(game, pos, block, 1));
                assert!(!target.schedule_fluid_tick(game, pos, water, 1));
            };
            refused(game, level, here); // Loaded, but its queues are unavailable.
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            refused(game, stale, here);
            refused(game, nether, here);
            refused(game, level, [8, y - 2, 8]);
            refused(game, level, [1_000_000, y, 1_000_000]);
            assert!(!level.schedule_fluid_tick(game, here, tank, 1));
            assert!(!game.world.loaded(1_000_000, 1_000_000));
            assert_eq!(game.block_ticks.blocks.count(), 0);
            assert_eq!(game.block_ticks.fluids.count(), 0);
        });
    }

    /// An explicit fluid tick runs the flow step: a water source on a floor fills its four
    /// neighbours with flowing water of level 1 (amount 7), once; an empty cell, an unloaded
    /// column, a position below the world, a stale handle and a level not in place do nothing.
    #[test]
    #[ignore = "daily"]
    fn an_explicit_fluid_tick_spreads_a_source_and_refuses_other_positions() {
        with_game(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            let nether = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
            let y = pool(game, &[([8, 0, 8], "minecraft:water", "0")]);
            let amounts = |game: &mut super::super::Game<'_>| {
                [[9, 8], [7, 8], [8, 9], [8, 7], [8, 8]]
                    .map(|[x, z]| level.fluid_state(game, [x, y, z]).map(|f| f.amount))
            };
            assert_eq!(amounts(game), [Some(0), Some(0), Some(0), Some(0), Some(8)]);
            assert!(level.fluid_tick(game, [8, y, 8]));
            assert_eq!(amounts(game), [Some(7), Some(7), Some(7), Some(7), Some(8)]);
            let flowing = level.fluid_state(game, [9, y, 8]).unwrap();
            assert!(!flowing.is_source() && !flowing.falling);

            // Ticking the empty fluid is allowed and changes nothing.
            assert!(level.fluid_tick(game, [3, y, 3]));
            assert_eq!(
                level.fluid_state(game, [3, y, 3]).map(|f| f.amount),
                Some(0)
            );
            assert!(
                !level.fluid_tick(game, [1_000_000, y, 1_000_000]),
                "unloaded"
            );
            let below = game.world.bottom_y() - 1;
            assert!(!level.fluid_tick(game, [8, below, 8]), "below the world");
            assert!(!stale.fluid_tick(game, [8, y, 8]));
            assert!(!nether.fluid_tick(game, [8, y, 8]), "a level not in place");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn forced_chunks_set_clear_and_query_like_forceload() {
        with_chunk_streaming(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let far = game.level_chunk_ref(level, [40, -7]).unwrap();
            let near = game.level_chunk_ref(level, [-3, 2]).unwrap();
            assert_eq!(game.chunk_forced(far), Some(false));
            assert_eq!(game.level_forced_chunks(level), Some(vec![]));
            // A synchronous load leaves existing columns for the normal owner
            // update to save and unload, including their entity data.
            let old = std::sync::Arc::new(horizon_client::chunk::Chunk::empty(-40, 40));
            game.world.chunks.insert((-40, 40), old.clone());
            game.world.mark_dirty((-40, 40));
            assert!(!game.chunk_loaded(far));
            assert!(game.chunk_set_forced(far, true));
            assert!(game.chunk_loaded(far), "loaded before returning");
            assert!(std::sync::Arc::ptr_eq(&old, &game.world.chunks[&(-40, 40)]));
            assert!(game.world.modified.contains(&(-40, 40)));
            assert!(!game.chunk_set_forced(far, true), "already forced");
            assert!(game.chunk_set_forced(near, true));
            assert_eq!(game.chunk_forced(far), Some(true));
            // The command's own set and order.
            assert!(game.streaming.forced.contains(&(40, -7)));
            let listed = game.level_forced_chunks(level).unwrap();
            // Signed packed positions: z first, then x.
            assert_eq!(listed, vec![[40, -7], [-3, 2]]);
            assert!(game.chunk_set_forced(far, false));
            assert!(!game.chunk_set_forced(far, false), "already clear");
            assert_eq!(game.level_forced_chunks(level), Some(vec![[-3, 2]]));
            assert!(!game.streaming.forced.contains(&(40, -7)));
            // Outside the world.
            // Unchanged adds and removals do not load a missing column.
            let pending = game.level_chunk_ref(level, [200, 200]).unwrap();
            assert!(game.streaming.set_forced(200, 200, true));
            assert!(!game.chunk_loaded(pending));
            assert!(!game.chunk_set_forced(pending, true));
            assert!(!game.chunk_loaded(pending));
            assert!(game.chunk_set_forced(pending, false));
            assert!(!game.chunk_loaded(pending));
            assert!(game.level_chunk_ref(level, [1_875_000, 0]).is_none());
            assert!(game.level_chunk_ref(level, [0, -1_875_001]).is_none());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn forced_chunk_changes_the_ticket_sources_and_the_saved_set() {
        with_chunk_streaming(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let chunk = game.level_chunk_ref(level, [5, 6]).unwrap();
            assert!(game.chunk_set_forced(chunk, true));
            assert!(game.levels_to_tick().contains(&game.dim));
            game.save_chunk_tickets().unwrap();
            assert!(game.save.load_forced_chunks().contains(&(5, 6)));
            assert!(game.chunk_set_forced(chunk, false));
            game.save_chunk_tickets().unwrap();
            assert!(game.save.load_forced_chunks().is_empty());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn forced_chunks_of_a_parked_level_and_stale_handles() {
        with_chunk_streaming(|game| {
            let stale_epoch = WorldEpoch::new(game.native_lifecycle.epoch().unwrap().get() + 1);
            let level = game.level(game.dim.id()).unwrap();
            let stale_level = LevelRef::new(stale_epoch, level.dimension());
            let stale = ChunkRef::new(stale_level, [0, 0]);
            assert_eq!(game.chunk_forced(stale), None);
            assert!(!game.chunk_set_forced(stale, true));
            assert_eq!(game.level_forced_chunks(stale_level), None);
            assert!(game.level_chunk_ref(stale_level, [0, 0]).is_none());
            // A level the server has not opened.
            let other = if game.dim == Dim::Nether {
                Dim::End
            } else {
                Dim::Nether
            };
            let parked = LevelRef::new(level.epoch(), other.key());
            let chunk = ChunkRef::new(parked, [1, 1]);
            assert_eq!(game.chunk_forced(chunk), None);
            assert!(!game.chunk_set_forced(chunk, true));
            // Opened, then parked.
            let back = game.dim;
            game.enter_level(other).unwrap();
            game.enter_level(back).unwrap();
            assert_eq!(game.chunk_forced(chunk), Some(false));
            assert!(!game.chunk_loaded(chunk));
            assert!(game.chunk_set_forced(chunk, true));
            assert!(
                game.chunk_loaded(chunk),
                "parked level loaded before returning"
            );
            assert_eq!(game.dim, back, "forcing must not switch the acting level");
            assert_eq!(game.level_forced_chunks(parked), Some(vec![[1, 1]]));
            assert_eq!(game.level_forced_chunks(level), Some(vec![]));
            assert!(game.levels_to_tick().contains(&other));
            assert!(game.chunk_set_forced(chunk, false));
            assert!(!game.levels_to_tick().contains(&other));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_ref_draws_from_its_levels_own_stream() {
        use horizon_core::random::RandomSource;

        with_game(|game| {
            let level = game.level(game.dim.id()).unwrap();
            // The level in place: the draws advance `World.random` itself.
            let mut expected = game.world.random.clone();
            let host: &mut dyn ServerHost = game;
            let drawn: Vec<i32> = (0..3)
                .map(|_| level.with_random(&mut *host, |r| r.next_int()).unwrap())
                .collect();
            let want: Vec<i32> = (0..3).map(|_| expected.next_int()).collect();
            assert_eq!(drawn, want);
            assert_eq!(game.world.random.next_int(), expected.next_int());

            // A parked level answers with its own stream, not the one in place.
            let other = if game.dim == Dim::Nether {
                Dim::End
            } else {
                Dim::Nether
            };
            let parked = LevelRef::new(level.epoch(), other.key());
            let host: &mut dyn ServerHost = game;
            assert!(parked.random(&*host).is_none(), "not open yet");
            let back = game.dim;
            game.enter_level(other).unwrap();
            game.enter_level(back).unwrap();
            let mut expected = game
                .levels
                .parked_world_of(other.id())
                .unwrap()
                .random
                .clone();
            let in_place = game.world.random.clone();
            let host: &mut dyn ServerHost = game;
            let drawn = parked.with_random(&mut *host, |r| r.next_long()).unwrap();
            assert_eq!(drawn, expected.next_long());
            let mut after = game
                .levels
                .parked_world_of(other.id())
                .unwrap()
                .random
                .clone();
            assert_eq!(after.next_long(), expected.next_long());
            let mut untouched = in_place;
            assert_eq!(game.world.random.next_long(), untouched.next_long());

            // A handle of an earlier open names nothing.
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), game.dim.key());
            let host: &mut dyn ServerHost = game;
            assert!(stale.with_random(&mut *host, |r| r.next_int()).is_none());
        });
    }

    fn in_mod(id: &'static str) -> mod_api::content::crash::ModGuard {
        mod_platform::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
            id,
            hook: "test",
            part: None,
        })
    }

    use horizon_client::mod_chunk_tickets::{ModTicket, TicketOwner};
    use mod_api::{
        self, Hooks, ModEntry, Registrar, ServerHost, TicketController, ValidateTicketsEvent,
        testing,
    };

    /// Registers three controllers: `quarry` and `drill` validate, `plain` doesn't. `quarry`'s
    /// validation prunes the block at [1, 64, 1]; each validation tells what it was shown.
    struct Machines;
    #[mod_api::__subscriptions]
    impl Hooks for Machines {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            r.register_ticket_controller("quarry", true);
            r.register_ticket_controller("machines:drill", true);
            r.register_ticket_controller("plain", false);
        }
        fn validate_tickets(&self, _: &mut dyn ServerHost, e: &mut ValidateTicketsEvent<'_>) {
            SEEN.with_borrow_mut(|seen| {
                seen.push((
                    e.controller.id(),
                    e.validation
                        .block_tickets()
                        .into_iter()
                        .map(|(pos, _)| pos)
                        .collect(),
                ))
            });
            if e.controller.id() == "machines:quarry" {
                e.validation.remove_block_tickets([1, 64, 1]);
            }
        }
    }
    /// Registers one validating controller, and prunes everything it is shown.
    struct Other;
    #[mod_api::__subscriptions]
    impl Hooks for Other {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            r.register_ticket_controller("vault", true);
        }
        fn validate_tickets(&self, _: &mut dyn ServerHost, e: &mut ValidateTicketsEvent<'_>) {
            SEEN.with_borrow_mut(|seen| {
                seen.push((
                    e.controller.id(),
                    e.validation
                        .block_tickets()
                        .into_iter()
                        .map(|(pos, _)| pos)
                        .collect(),
                ))
            });
            e.validation.remove_block_tickets([1, 64, 1]);
        }
    }
    thread_local! {
        /// What each validation was shown: its controller, then the block positions.
        static SEEN: std::cell::RefCell<Vec<(&'static str, Vec<[i32; 3]>)>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    fn mods() -> mod_api::Mods {
        vec![
            ModEntry::new("machines", Box::new(Machines)),
            ModEntry::new("other", Box::new(Other)),
        ]
        .into()
    }
    fn controller(id: &str) -> TicketController {
        testing::ticket_controller(id).unwrap()
    }
    /// The slot of a registered controller id.
    fn known_slot(id: &str) -> Option<u32> {
        TicketController::from_id(id).map(TicketController::slot)
    }
    fn quarry() -> TicketController {
        controller("machines:quarry")
    }
    /// A game whose mods are `Machines` and `Other`, with their controllers registered.
    fn with_machines(test: impl FnOnce(&mut super::super::Game<'_>)) {
        mod_platform::testing::with_mods(mods(), || with_chunk_streaming(test));
    }

    /// A request made without generation for a chunk the save lacks answers `Absent` and holds
    /// nothing; with generation it holds the chunk and is `Pending`; the ticket is the calling
    /// mod's own, released once, and another mod can neither read nor release it.
    #[test]
    #[ignore = "daily"]
    fn chunk_requests_hold_only_what_they_ask_for_and_release_once() {
        use mod_api::ChunkTicketState;
        with_machines(|game| {
            let level = game.level(game.dim.id()).unwrap();
            // Outside a mod's hook there is no caller to own a request.
            assert_eq!(
                game.level_request_chunk(level, [50, 50], quarry(), true),
                None
            );
            let guard = in_mod("machines");
            assert_eq!(
                game.level_request_chunk(level, [50, 50], controller("other:vault"), true),
                None,
                "another mod's controller"
            );
            let absent = game
                .level_request_chunk(level, [50, 50], quarry(), false)
                .unwrap();
            assert_eq!(
                game.chunk_request_ticket_state(absent),
                Some(ChunkTicketState::Absent)
            );
            assert!(
                !game.streaming.mod_tickets().holds((50, 50)),
                "nothing held"
            );
            let held = game
                .level_request_chunk(level, [51, 51], quarry(), true)
                .unwrap();
            assert_eq!(
                game.chunk_request_ticket_state(held),
                Some(ChunkTicketState::Pending)
            );
            assert!(game.streaming.mod_tickets().holds((51, 51)));
            drop(guard);
            let _other = in_mod("other");
            assert_eq!(
                game.chunk_request_ticket_state(held),
                None,
                "not the owner's"
            );
            assert!(!game.chunk_request_ticket_release(held));
            drop(_other);
            let _guard = in_mod("machines");
            assert!(game.chunk_request_ticket_release(held));
            assert!(!game.chunk_request_ticket_release(held), "released once");
            assert_eq!(game.chunk_request_ticket_state(held), None);
            assert!(!game.streaming.mod_tickets().holds((51, 51)));
            assert!(game.chunk_request_ticket_release(absent));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn chunk_ticket_diagnostics_distinguish_direct_sources_and_propagated_status() {
        use crate::game::execution_role::ExecutionRole;
        use horizon_client::{
            motion::PlayerMotion,
            ticket_levels::{Sources, ViewedTicket},
        };
        use horizon_core::geometry::Vec3;
        use mod_api::FullChunkStatus::{self, BlockTicking, EntityTicking, Full, Inaccessible};

        with_machines(|game| {
            let insert = |game: &mut super::Game<'_>, level: LevelRef, [x, z]: [i32; 2]| {
                game.world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::empty(x, z)));
                game.chunk(level, [x, z]).unwrap()
            };
            let reads = |game: &super::Game<'_>,
                         chunk: ChunkRef,
                         status: FullChunkStatus,
                         direct: &[(&str, i32)]| {
                assert_eq!(chunk.full_status(game), Some(status), "{chunk:?}");
                let tickets = chunk.tickets(game).unwrap();
                let actual: Vec<_> = tickets.iter().map(|t| (t.kind.as_str(), t.level)).collect();
                assert_eq!(actual, direct, "{chunk:?}");
            };
            let unavailable = |game: &super::Game<'_>, chunk: ChunkRef| {
                assert_eq!(chunk.full_status(game), None, "{chunk:?}");
                assert_eq!(chunk.tickets(game), None, "{chunk:?}");
            };

            let overworld = game.level(Dim::Overworld.id()).unwrap();
            let end = LevelRef::new(overworld.epoch(), Dim::End.key());
            let player = insert(game, overworld, [0, 0]);
            let player_view = insert(game, overworld, [2, 0]);
            let player_ring = insert(game, overworld, [3, 0]);
            let forced = insert(game, overworld, [20, 0]);
            let forced_ring = insert(game, overworld, [21, 1]);
            let full_ring = insert(game, overworld, [22, 2]);
            let idle = insert(game, overworld, [23, 3]);
            let portal = insert(game, overworld, [40, 0]);
            let portal_neighbor = insert(game, overworld, [41, 1]);
            let mod_only = insert(game, overworld, [60, 0]);
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.settings.render_distance = 2;
            game.settings.simulation_distance = 6;
            assert!(forced.set_forced(game, true));
            {
                let _guard = in_mod("machines");
                assert!(forced.set_mod_forced(
                    game,
                    quarry(),
                    TicketOwner::Block([320, 64, 0]),
                    true,
                    false
                ));
                assert!(forced.set_transient_forced(game, quarry(), 1, true, false));
                assert!(mod_only.set_transient_forced(game, quarry(), 2, true, false));
            }
            game.tickets.add_portal((40, 0));
            game.update_chunk_tickets();
            let count = game.world.chunks.len();

            reads(
                game,
                player,
                EntityTicking,
                &[("player_loading", 31), ("player_simulation", 25)],
            );
            reads(game, player_view, EntityTicking, &[("player_loading", 31)]);
            // Simulation permits entities here, but the loading track is only block ticking.
            assert!(game.tickets.levels().in_entity_ticking_range(3, 0));
            reads(game, player_ring, BlockTicking, &[]);
            let forced_sources = [
                ("forced", 31),
                ("machines:quarry", 31),
                ("machines:quarry", 31),
            ];
            reads(game, forced, EntityTicking, &forced_sources);
            reads(game, forced_ring, BlockTicking, &[]);
            reads(game, full_ring, Full, &[]);
            reads(game, idle, Inaccessible, &[]);
            reads(game, portal, EntityTicking, &[("portal", 30)]);
            reads(game, portal_neighbor, EntityTicking, &[]);
            reads(game, mod_only, EntityTicking, &[("machines:quarry", 31)]);
            assert_eq!(idle.status(game), Some(mod_api::ChunkStatus::Full));

            game.world.chunks.remove(&(21, 1)).unwrap();
            game.world.chunks.remove(&(60, 0)).unwrap();
            unavailable(game, forced_ring);
            unavailable(game, mod_only);
            unavailable(game, ChunkRef::new(end, forced.pos()));
            let stale = LevelRef::new(
                WorldEpoch::new(overworld.epoch().get() + 1),
                overworld.dimension(),
            );
            unavailable(game, ChunkRef::new(stale, forced.pos()));
            assert_eq!(game.world.chunks.len(), count - 2, "reads must not load");
            assert_eq!(
                game.tickets.portal_tickets()[0].ticks_left,
                300,
                "reads must not age tickets"
            );

            game.player = None;
            game.world_root = game.save.root.clone();
            game.enter_level(Dim::End).unwrap();
            let viewed = insert(game, end, forced.pos());
            let arena = insert(game, end, [0, 0]);
            let arena_ring = insert(game, end, [9, 9]);
            let ticking_view = insert(game, end, [2000, 2000]);
            // Supply these inputs to the real scheduler without joining a remote viewer.
            game.tickets.update(Some(Sources {
                dragon: Some((0, 0)),
                viewed: vec![
                    ViewedTicket {
                        center: (19, 0),
                        radius: 1,
                        ticking: false,
                    },
                    ViewedTicket {
                        center: (2000, 2000),
                        radius: 0,
                        ticking: true,
                    },
                ],
                ..Sources::default()
            }));
            reads(game, viewed, Full, &[("viewed", 33)]);
            reads(game, ticking_view, EntityTicking, &[("viewed", 31)]);
            reads(game, arena, EntityTicking, &[("dragon", 24)]);
            reads(game, arena_ring, Full, &[]);
            reads(game, forced, EntityTicking, &forced_sources);
            assert_eq!(game.dim, Dim::End, "parked reads must not switch levels");

            game.options.execution_role = ExecutionRole::Client;
            unavailable(game, arena);
            game.options.execution_role = ExecutionRole::IntegratedServer;
            game.native_lifecycle.begin_close();
            game.native_lifecycle_world_closed();
            unavailable(game, arena);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn water_tickets_hydrate_real_farmland_and_preserve_vanilla_water_and_rain() {
        with_machines(|game| {
            game.install_live_features();
            let level = game.level(game.dim.id()).unwrap();
            let registry = &game.pack.assets.registry;
            let dry = registry.default_state("minecraft:farmland").unwrap();
            let wheat = registry.default_state("minecraft:wheat").unwrap();
            let air = registry.default_state("minecraft:air").unwrap();
            let water = registry.default_state("minecraft:water").unwrap();
            let stone = registry.default_state("minecraft:stone").unwrap();
            let plains = game.res.biomes().id("minecraft:plains");
            let mut chunk = Chunk::empty(0, 0);
            for qy in 0..game.world.shape.height / 4 {
                for qx in 0..4 {
                    for qz in 0..4 {
                        chunk.set_biome_cell(qx, qy, qz, plains);
                    }
                }
            }
            game.world.chunks.insert((0, 0), Arc::new(chunk));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            assert!(level.set_weather_levels(game, 0.0, 0.0));
            let moisture = |game: &super::super::Game<'_>, pos| {
                level
                    .block_property(game, pos, "moisture")
                    .unwrap()
                    .parse::<i32>()
                    .unwrap()
            };
            for x in 4..9 {
                for z in 4..9 {
                    game.world.set(x, 64, z, dry).unwrap();
                    game.world.set(x, 65, z, wheat).unwrap();
                }
            }
            game.world.set(9, 64, 4, dry).unwrap();
            game.world.set(9, 65, 4, wheat).unwrap();
            let guard = in_mod("machines");
            let ticket = level
                .add_water_ticket(game, [4, 64, 4], [9, 65, 9])
                .unwrap();
            for x in 4..9 {
                for z in 4..9 {
                    assert!(level.has_water_ticket(game, [x, 64, z]));
                    assert!(level.block_random_tick(game, [x, 64, z]));
                    assert_eq!(moisture(game, [x, 64, z]), 7);
                }
            }
            assert!(!level.has_water_ticket(game, [9, 64, 4]));
            assert!(level.block_random_tick(game, [9, 64, 4]));
            assert_eq!(moisture(game, [9, 64, 4]), 0);
            assert!(ticket.remove(game));
            assert!(!ticket.remove(game));
            for expected in (0..7).rev() {
                for x in 4..9 {
                    for z in 4..9 {
                        assert!(level.block_random_tick(game, [x, 64, z]));
                        assert_eq!(moisture(game, [x, 64, z]), expected);
                    }
                }
            }
            // A real water block at vanilla's four-block edge still hydrates without a ticket.
            game.world.set(0, 64, 4, water).unwrap();
            assert!(level.block_random_tick(game, [4, 64, 4]));
            assert_eq!(moisture(game, [4, 64, 4]), 7);
            game.world.set(0, 64, 4, air).unwrap();
            game.world.set(4, 64, 4, dry).unwrap();
            game.world.set(4, 65, 4, air).unwrap();
            assert!(level.set_weather_levels(game, 1.0, 0.0));
            assert_eq!(level.is_raining_at(game, [4, 65, 4]), Some(true));
            assert!(level.block_random_tick(game, [4, 64, 4]));
            assert_eq!(moisture(game, [4, 64, 4]), 7);
            // A roof still excludes rain: tickets have not replaced the rain predicate.
            game.world.set(4, 66, 4, stone).unwrap();
            assert_eq!(level.is_raining_at(game, [4, 65, 4]), Some(false));
            assert!(level.block_random_tick(game, [4, 64, 4]));
            assert_eq!(moisture(game, [4, 64, 4]), 6);
            drop(guard);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn water_ticket_handles_isolate_dimensions_owners_and_unload_lifetimes() {
        with_machines(|game| {
            let overworld = game.level(game.dim.id()).unwrap();
            assert!(
                overworld
                    .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
                    .is_none()
            );
            let guard = in_mod("machines");
            let a = overworld
                .add_water_ticket(game, [-17, 64, -1], [18, 65, 2])
                .unwrap();
            let stale = LevelRef::new(
                WorldEpoch::new(overworld.epoch().get() + 1),
                overworld.dimension(),
            );
            assert!(!stale.has_water_ticket(game, [0, 64, 0]));
            assert!(
                stale
                    .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
                    .is_none()
            );
            for pos in [[-17, 64, -1], [17, 64, 1]] {
                assert!(overworld.has_water_ticket(game, pos));
            }
            for pos in [
                [-18, 64, 0],
                [18, 64, 0],
                [0, 63, 0],
                [0, 65, 0],
                [0, 64, -2],
                [0, 64, 2],
            ] {
                assert!(!overworld.has_water_ticket(game, pos), "{pos:?}");
            }
            game.enter_level(Dim::Nether).unwrap();
            let nether = game.level(game.dim.id()).unwrap();
            assert!(!nether.has_water_ticket(game, [0, 64, 0]));
            assert!(overworld.has_water_ticket(game, [0, 64, 0]));
            let b = nether
                .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
                .unwrap();
            assert!(
                overworld
                    .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
                    .is_some()
            );
            drop(guard);
            let guard = in_mod("other");
            assert!(!a.remove(game), "only its owner removes a ticket");
            let overlap = nether
                .add_water_ticket(game, [3, 64, 3], [4, 65, 4])
                .unwrap();
            drop(guard);
            assert!(mod_api::__private::set_mod_enabled("machines", false));
            assert!(!overworld.has_water_ticket(game, [0, 64, 0]));
            assert!(!nether.has_water_ticket(game, [0, 64, 0]));
            assert!(nether.has_water_ticket(game, [3, 64, 3]));
            assert!(mod_api::__private::set_mod_enabled("machines", true));
            assert!(
                !overworld.has_water_ticket(game, [0, 64, 0]),
                "re-enable never restores old tickets"
            );
            let guard = in_mod("machines");
            assert!(!b.remove(game));
            let fresh = overworld
                .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
                .unwrap();
            game.native_levels_closing();
            assert!(!overworld.has_water_ticket(game, [0, 64, 0]));
            assert!(!nether.has_water_ticket(game, [3, 64, 3]));
            assert!(!fresh.remove(game));
            drop(guard);
            let guard = in_mod("other");
            assert!(!overlap.remove(game));
            drop(guard);
            // The client cannot query or mutate the server's in-memory marks.
            game.options.execution_role = super::super::execution_role::ExecutionRole::Client;
            let guard = in_mod("machines");
            assert!(!nether.has_water_ticket(game, [0, 64, 0]));
            assert!(
                nether
                    .add_water_ticket(game, [0, 64, 0], [5, 65, 5])
                    .is_none()
            );
            assert!(!b.remove(game));
            drop(guard);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn water_tickets_are_not_restored_with_saved_farmland() {
        use horizon_client::{save::SaveDir, world::World};

        with_machines(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let registry = &game.pack.assets.registry.clone();
            let dry = registry.default_state("minecraft:farmland").unwrap();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            game.world.set(4, 64, 4, dry).unwrap();
            let guard = in_mod("machines");
            let old = level
                .add_water_ticket(game, [4, 64, 4], [9, 65, 9])
                .unwrap();
            assert!(level.block_random_tick(game, [4, 64, 4]));
            assert_eq!(
                level
                    .block_property(game, [4, 64, 4], "moisture")
                    .as_deref(),
                Some("7")
            );
            game.save
                .save(
                    &[game.world.chunks.get(&(0, 0)).unwrap().clone()],
                    registry,
                    game.res.biomes(),
                )
                .unwrap();
            let root = game.save.root.clone();
            let shape = game.world.shape;
            game.native_levels_closing();
            let save = SaveDir::new(root, shape);
            let chunk = save.load(0, 0, registry, game.res.biomes()).unwrap();
            game.world = World::new(registry.default_state("minecraft:air").unwrap(), 0);
            game.world.chunks.insert((0, 0), Arc::new(chunk));
            game.save = Arc::new(save);
            game.native_lifecycle
                .begin_open(mod_api::Authority::IntegratedServer);
            let reopened = game.level(game.dim.id()).unwrap();
            assert_ne!(level.epoch(), reopened.epoch());
            assert!(!reopened.has_water_ticket(game, [4, 64, 4]));
            assert!(!old.remove(game));
            assert_eq!(
                reopened
                    .block_property(game, [4, 64, 4], "moisture")
                    .as_deref(),
                Some("7")
            );
            assert!(reopened.block_random_tick(game, [4, 64, 4]));
            assert_eq!(
                reopened
                    .block_property(game, [4, 64, 4], "moisture")
                    .as_deref(),
                Some("6")
            );
            drop(guard);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mod_tickets_are_scoped_by_owner_and_share_the_forceload_store() {
        use mod_api::TicketOwner::{Block, Entity};
        with_machines(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let chunk = game.level_chunk_ref(level, [5, 6]).unwrap();
            let (a, b) = (Block([80, 64, 96]), Entity(7));
            // Outside a mod's hook there is no caller to own a ticket.
            assert!(!game.chunk_set_mod_forced(chunk, quarry(), a, true, false));
            let guard = in_mod("machines");
            assert!(game.chunk_set_mod_forced(chunk, quarry(), a, true, false));
            assert!(
                !game.chunk_set_mod_forced(chunk, quarry(), a, true, false),
                "held"
            );
            assert!(game.chunk_set_mod_forced(chunk, quarry(), b, true, false));
            assert!(game.streaming.forced.contains(&(5, 6)));
            assert_eq!(game.chunk_forced(chunk), Some(false), "not /forceload's");
            assert_eq!(game.level_forced_chunks(level), Some(vec![]));
            // Two owners in one chunk release separately.
            assert!(game.chunk_set_mod_forced(chunk, quarry(), a, false, false));
            assert!(game.streaming.forced.contains(&(5, 6)));
            assert_eq!(
                game.level_mod_forced_chunks(level, quarry()),
                Some(vec![(b, [5, 6], false)])
            );
            // Another mod cannot use our controller, however it asks; its own is empty.
            drop(guard);
            let guard = in_mod("other");
            assert_eq!(game.level_mod_forced_chunks(level, quarry()), None);
            assert!(!game.chunk_set_mod_forced(chunk, quarry(), b, false, false));
            assert!(!game.chunk_set_mod_forced(chunk, quarry(), b, true, false));
            let vault = controller("other:vault");
            assert_eq!(game.level_mod_forced_chunks(level, vault), Some(vec![]));
            assert!(game.chunk_set_mod_forced(chunk, vault, b, true, false));
            assert!(game.chunk_set_mod_forced(chunk, vault, b, false, false));
            drop(guard);
            // Our other controller is apart from the first: it neither lists nor releases its tickets.
            let guard = in_mod("machines");
            let drill = controller("machines:drill");
            assert_eq!(game.level_mod_forced_chunks(level, drill), Some(vec![]));
            assert!(!game.chunk_set_mod_forced(chunk, drill, b, false, false));
            assert!(game.chunk_set_mod_forced(chunk, drill, b, true, false));
            assert!(game.chunk_set_mod_forced(chunk, drill, b, false, false));
            assert_eq!(
                game.level_mod_forced_chunks(level, quarry()),
                Some(vec![(b, [5, 6], false)])
            );
            drop(guard);
            // /forceload and a ticket on one chunk: the chunk stays until both go.
            assert!(game.chunk_set_forced(chunk, true));
            assert!(game.chunk_set_forced(chunk, false));
            assert!(
                game.streaming.forced.contains(&(5, 6)),
                "the ticket holds it"
            );
            assert!(game.chunk_set_forced(chunk, true));
            let _guard = in_mod("machines");
            assert!(game.chunk_set_mod_forced(chunk, quarry(), b, false, false));
            assert!(
                game.streaming.forced.contains(&(5, 6)),
                "/forceload holds it"
            );
            game.streaming.clear_forced();
            assert!(game.streaming.forced.is_empty());
            // The world's bounds, as /forceload checks them.
            let outside = mod_api::ChunkRef::new(level, [1_875_000, 0]);
            assert!(!game.chunk_set_mod_forced(outside, quarry(), a, true, false));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mod_tickets_save_apart_from_vanillas_tickets_and_release_with_the_world() {
        use mod_api::TicketOwner::{Block, Entity};
        with_machines(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let chunk = game.level_chunk_ref(level, [-9, 4]).unwrap();
            let _guard = in_mod("machines");
            let drill = controller("machines:drill");
            let (block, entity) = (Block([-140, 70, 70]), Entity(u128::MAX - 3));
            assert!(game.chunk_set_mod_forced(chunk, quarry(), block, true, false));
            assert!(game.chunk_set_mod_forced(chunk, quarry(), entity, true, false));
            assert!(game.chunk_set_mod_forced(chunk, drill, block, true, false));
            game.save_chunk_tickets().unwrap();
            let vanilla = game.save.load_forced_chunks();
            assert!(vanilla.is_empty(), "vanilla's file has no mod ticket");
            // The world closes: its streaming goes, the next opening reads the file.
            let reopen = |game: &mut super::super::Game<'_>, slot_of: fn(&str) -> Option<u32>| {
                game.streaming.load_forced(
                    game.save.load_forced_chunks(),
                    game.save.load_mod_tickets(slot_of),
                );
                game.validate_mod_chunk_tickets(game.dim);
            };
            reopen(game, known_slot);
            // Each ticket comes back under the controller that held it.
            let listed =
                |game: &super::super::Game<'_>, c| game.level_mod_forced_chunks(level, c).unwrap();
            assert_eq!(listed(game, quarry()).len(), 2);
            assert_eq!(listed(game, drill), vec![(block, [-9, 4], false)]);
            assert!(game.streaming.forced.contains(&(-9, 4)));
            // No loaded mod registers the controller: its tickets are discarded, nothing
            // is forced, and the next save drops them from the file.
            reopen(game, |_| None);
            assert!(game.streaming.forced.is_empty());
            game.save_chunk_tickets().unwrap();
            reopen(game, known_slot);
            assert!(game.streaming.forced.is_empty());
            assert!(game.save.load_mod_tickets(known_slot).is_empty());
            // Released tickets leave the file.
            assert!(game.chunk_set_mod_forced(chunk, quarry(), Block([-140, 70, 70]), true, false));
            assert!(game.chunk_set_mod_forced(
                chunk,
                quarry(),
                Block([-140, 70, 70]),
                false,
                false
            ));
            game.save_chunk_tickets().unwrap();
            assert!(game.save.load_mod_tickets(known_slot).is_empty());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mod_ticket_keeps_a_parked_level_active() {
        with_machines(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let other = if game.dim == Dim::Nether {
                Dim::End
            } else {
                Dim::Nether
            };
            let back = game.dim;
            game.enter_level(other).unwrap();
            game.enter_level(back).unwrap();
            let parked = LevelRef::new(level.epoch(), other.key());
            let chunk = ChunkRef::new(parked, [2, 2]);
            let _guard = in_mod("machines");
            let owner = mod_api::TicketOwner::Block([32, 64, 32]);
            assert!(!game.levels_to_tick().contains(&other));
            assert!(game.chunk_set_mod_forced(chunk, quarry(), owner, true, false));
            assert!(game.levels_to_tick().contains(&other));
            assert!(game.chunk_set_mod_forced(chunk, quarry(), owner, false, false));
            assert!(!game.levels_to_tick().contains(&other));
        });
    }

    /// The result `/forceload query` gives: the chunks listed, or 0 when it reports none.
    fn query_result(game: &mut super::super::Game<'_>, command: &str) -> Option<i32> {
        let d = game.ui.dispatcher.0.clone();
        let parse = d.parse(command, &game.ui.registries);
        let (ctx, _) = parse.executable().ok()?;
        let (ctx, root) = (ctx.clone(), parse.context.clone());
        game.run_chain(&root, &ctx).ok()
    }

    #[test]
    #[ignore = "daily"]
    fn forceload_add_returns_with_each_new_column_loaded() {
        with_chunk_streaming(|game| {
            game.ui.registries.permission = 4;
            assert!(!game.world.chunks.contains_key(&(8, -4)));
            assert!(!game.world.chunks.contains_key(&(9, -4)));
            assert_eq!(query_result(game, "forceload add 128 -64 144 -64"), Some(2));
            for key in [(8, -4), (9, -4)] {
                assert!(
                    game.world.chunks.contains_key(&key),
                    "loaded {key:?} before command return"
                );
                assert!(game.streaming.commanded().contains(&key));
            }
            assert_eq!(query_result(game, "forceload add 128 -64 144 -64"), None);
            assert_eq!(
                query_result(game, "forceload remove 128 -64 144 -64"),
                Some(2)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn forceload_query_lists_only_command_tickets() {
        with_machines(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let chunk = game.level_chunk_ref(level, [3, 3]).unwrap();
            game.ui.registries.permission = 4;
            let _guard = in_mod("machines");
            let owner = mod_api::TicketOwner::Block([48, 64, 48]);
            assert!(game.chunk_set_mod_forced(chunk, quarry(), owner, true, false));
            assert!(game.streaming.forced.contains(&(3, 3)));
            assert_eq!(query_result(game, "forceload query"), Some(0), "list form");
            assert_eq!(
                query_result(game, "forceload query 48 48"),
                None,
                "position form"
            );
            assert!(game.chunk_set_forced(chunk, true));
            assert_eq!(query_result(game, "forceload query"), Some(1));
            assert_eq!(query_result(game, "forceload query 48 48"), Some(1));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn natural_spawning_tickets_and_plain_ones_save_and_load_apart() {
        use mod_api::TicketOwner::Block;
        with_machines(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let plain = game.level_chunk_ref(level, [11, 12]).unwrap();
            let spawning = game.level_chunk_ref(level, [13, 12]).unwrap();
            let _guard = in_mod("machines");
            let owner = Block([176, 64, 192]);
            assert!(game.chunk_set_mod_forced(plain, quarry(), owner, true, false));
            assert!(game.chunk_set_mod_forced(spawning, quarry(), owner, true, true));
            let tickets = game.streaming.mod_tickets();
            assert!(!tickets.forces_natural_spawning((11, 12)));
            assert!(tickets.forces_natural_spawning((13, 12)));
            // Both kinds load and tick: they are forced chunks.
            assert!(game.streaming.forced.contains(&(11, 12)));
            assert!(game.streaming.forced.contains(&(13, 12)));
            assert!(game.levels_to_tick().contains(&game.dim));
            assert_eq!(
                game.level_mod_forced_chunks(level, quarry()),
                Some(vec![(owner, [11, 12], false), (owner, [13, 12], true)])
            );
            // One owner holds both kinds on one chunk apart.
            assert!(game.chunk_set_mod_forced(plain, quarry(), owner, true, true));
            assert!(game.chunk_set_mod_forced(plain, quarry(), owner, false, true));
            assert!(game.streaming.forced.contains(&(11, 12)));
            assert!(
                !game
                    .streaming
                    .mod_tickets()
                    .forces_natural_spawning((11, 12))
            );
            game.save_chunk_tickets().unwrap();
            let saved = game.save.load_mod_tickets(known_slot);
            game.streaming.load_forced(Default::default(), saved);
            game.validate_mod_chunk_tickets(game.dim);
            let tickets = game.streaming.mod_tickets();
            assert!(!tickets.forces_natural_spawning((11, 12)));
            assert!(tickets.forces_natural_spawning((13, 12)));
            assert!(tickets.holds((11, 12)));
        });
    }

    /// The flag adds a chunk to the spawning chunks (inhabited time, a spawn
    /// attempt); the local mob cap still wants a non-spectator within 128
    /// blocks of its centre.
    #[test]
    #[ignore = "daily"]
    fn a_natural_spawning_ticket_far_from_every_player_runs_the_attempt_but_the_local_cap_refuses()
    {
        use horizon_client::mobs::spawn_selection::{Category, SpawnPlayer, SpawnState};
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;
        use mod_api::TicketOwner::Block;
        with_machines(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            for cx in 6..=10 {
                for cz in 6..=10 {
                    let mut chunk = Chunk::empty(cx, cz);
                    chunk.lit = true;
                    game.world.chunks.insert((cx, cz), Arc::new(chunk));
                }
            }
            let level = game.level(game.dim.id()).unwrap();
            // Both chunks lie in the player's 8-chunk area and past 128 blocks of it.
            let flagged = game.level_chunk_ref(level, [8, 8]).unwrap();
            let plain = game.level_chunk_ref(level, [8, 7]).unwrap();
            {
                let _guard = in_mod("machines");
                let owner = Block([128, 64, 128]);
                assert!(game.chunk_set_mod_forced(flagged, quarry(), owner, true, true));
                assert!(game.chunk_set_mod_forced(plain, quarry(), owner, true, false));
            }
            game.spawn_natural();
            assert_eq!(game.world.inhabited.get(&(8, 8)), Some(&1));
            assert!(
                !game.world.inhabited.contains_key(&(8, 7)),
                "without the flag it is no spawning chunk"
            );
            assert!(game.mobs.is_empty(), "the local cap refuses");
            // The cap itself: no player within 128 blocks of the chunk.
            let players: Vec<SpawnPlayer> = game
                .level_players()
                .iter()
                .map(|p| SpawnPlayer {
                    position: [p.position.x, p.position.y, p.position.z],
                    spectator: p.spectator,
                })
                .collect();
            let natural = game.natural_level();
            let mut state = SpawnState::new(&natural, 1, players, &[], |_, _| true);
            assert!(!state.can_spawn_local(Category::Monster, 8, 8));
            assert!(state.can_spawn_local(Category::Monster, 0, 0));
        });
    }

    fn saved(controller: &str, pos: [i32; 3], chunk: (i32, i32)) -> ModTicket {
        ModTicket {
            controller: controller_slot(controller),
            owner: TicketOwner::Block(pos),
            chunk,
            natural_spawning: false,
        }
    }
    fn controller_slot(id: &str) -> u32 {
        controller(id).slot()
    }

    #[test]
    #[ignore = "daily"]
    fn validation_drops_a_removed_ticket_and_leaves_the_rest() {
        with_machines(|game| {
            // `quarry` and `vault` validate; `plain` doesn't. All of them hold the pruned block.
            let tickets = vec![
                saved("machines:quarry", [1, 64, 1], (7, 7)),
                saved("machines:quarry", [9, 64, 9], (8, 8)),
                saved("machines:drill", [1, 64, 1], (9, 9)),
                saved("machines:plain", [1, 64, 1], (10, 10)),
                saved("other:vault", [1, 64, 1], (11, 11)),
            ];
            game.streaming.load_forced(Default::default(), tickets);
            assert!(
                game.streaming.forced.is_empty(),
                "loaded, not yet validated"
            );
            game.validate_mod_chunk_tickets(game.dim);
            let forced = &game.streaming.forced;
            assert!(!forced.contains(&(7, 7)), "quarry's prune");
            assert!(forced.contains(&(8, 8)));
            assert!(
                forced.contains(&(9, 9)),
                "drill's validation prunes nothing"
            );
            assert!(forced.contains(&(10, 10)), "no validator, no validation");
            assert!(!forced.contains(&(11, 11)), "other's own controller");
            // A validation is shown one controller's tickets, whichever mod hears it.
            let seen = SEEN.take();
            let quarry_seen = vec![[1, 64, 1], [9, 64, 9]];
            assert!(seen.contains(&("machines:quarry", quarry_seen.clone())));
            assert!(seen.contains(&("machines:drill", vec![[1, 64, 1]])));
            assert!(seen.contains(&("other:vault", vec![[1, 64, 1]])));
            assert!(
                seen.iter().all(|(id, _)| *id != "machines:plain"),
                "never asked"
            );
            // The mod that doesn't own the controller saw an empty view.
            assert!(
                seen.iter()
                    .any(|(id, tickets)| *id == "machines:quarry" && tickets.is_empty())
            );
            game.save_chunk_tickets().unwrap();
            let file = game.save.load_mod_tickets(known_slot);
            assert_eq!(file.len(), 3);
            assert!(
                !file
                    .iter()
                    .any(|t| t.chunk == (7, 7) || t.chunk == (11, 11))
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn validation_runs_when_a_parked_level_opens_and_not_without_a_listener() {
        mod_platform::testing::with_mods(mods(), || {
            with_game(|game| {
                let other = if game.dim == Dim::Nether {
                    Dim::End
                } else {
                    Dim::Nether
                };
                let world =
                    std::env::temp_dir().join(format!("horizon-validate-{}", std::process::id()));
                game.world_root = world.clone();
                let root = horizon_client::save::dimension_dir(&world, other.id());
                let save = horizon_client::save::SaveDir::new(root, other.shape());
                let mut tickets = horizon_client::mod_chunk_tickets::ModTickets::default();
                tickets.insert(saved("machines:quarry", [1, 64, 1], (7, 7)));
                tickets.insert(saved("machines:quarry", [9, 64, 9], (8, 8)));
                save.save_mod_tickets(&tickets, |slot| {
                    TicketController::from_slot(slot).map(TicketController::id)
                })
                .unwrap();
                let back = game.dim;
                game.enter_level(other).unwrap();
                game.enter_level(back).unwrap();
                let parked = game.levels.parked_streaming_of(other.id()).unwrap();
                assert!(!parked.forced.contains(&(7, 7)));
                assert!(parked.forced.contains(&(8, 8)));
                assert!(game.levels_to_tick().contains(&other));
                let _ = std::fs::remove_dir_all(&world);
            });
        });
        // No mod listens: the tickets stay as loaded.
        struct Idle;
        #[mod_api::__subscriptions]
        impl Hooks for Idle {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                r.register_ticket_controller("quarry", true);
            }
        }
        let mods: mod_api::Mods = vec![ModEntry::new("idle", Box::new(Idle))].into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let tickets = vec![saved("idle:quarry", [1, 64, 1], (7, 7))];
                game.streaming.load_forced(Default::default(), tickets);
                game.validate_mod_chunk_tickets(game.dim);
                assert!(game.streaming.forced.contains(&(7, 7)));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn saved_tickets_open_unopened_dimensions_on_startup() {
        mod_platform::testing::with_mods(mods(), || {
            with_game(|game| {
                let (mod_dim, forced_dim) = match game.dim {
                    Dim::Overworld => (Dim::Nether, Dim::End),
                    Dim::Nether => (Dim::End, Dim::Overworld),
                    _ => (Dim::Nether, Dim::Overworld),
                };
                let back = game.dim;
                let world_dir = tempfile::tempdir().unwrap();
                let world = world_dir.path().to_path_buf();
                game.world_root = world.clone();
                // An unregistered controller alone must not open its dimension.
                let mod_save = horizon_client::save::SaveDir::new(
                    horizon_client::save::dimension_dir(&world, mod_dim.id()),
                    mod_dim.shape(),
                );
                let mut dead = horizon_client::mod_chunk_tickets::ModTickets::default();
                dead.insert(ModTicket {
                    controller: 0,
                    owner: TicketOwner::Block([1, 64, 1]),
                    chunk: (5, 5),
                    natural_spawning: false,
                });
                mod_save
                    .save_mod_tickets(&dead, |_| Some("missing:controller"))
                    .unwrap();
                game.open_saved_portal_levels().unwrap();
                assert!(!game.levels.parked.contains_key(&mod_dim));
                assert!(!game.levels.parked.contains_key(&forced_dim));
                // Saved registered mod tickets and /forceload chunks both open
                // their dimensions, validate mod tickets, and schedule ticks.
                let mut tickets = horizon_client::mod_chunk_tickets::ModTickets::default();
                tickets.insert(saved("machines:quarry", [1, 64, 1], (7, 7)));
                tickets.insert(saved("machines:quarry", [9, 64, 9], (8, 8)));
                let absent = ModTicket {
                    controller: u32::MAX,
                    owner: TicketOwner::Entity(42),
                    chunk: (5, 5),
                    natural_spawning: true,
                };
                tickets.insert(absent.clone());
                mod_save
                    .save_mod_tickets(&tickets, |slot| {
                        if slot == u32::MAX {
                            Some("missing:controller")
                        } else {
                            TicketController::from_slot(slot).map(TicketController::id)
                        }
                    })
                    .unwrap();
                let forced_save = horizon_client::save::SaveDir::new(
                    horizon_client::save::dimension_dir(&world, forced_dim.id()),
                    forced_dim.shape(),
                );
                forced_save
                    .save_chunk_tickets(&std::collections::HashSet::from([(3, 4)]), &[])
                    .unwrap();
                SEEN.take();
                game.open_saved_portal_levels().unwrap();
                assert_eq!(game.dim, back);
                let mod_parked = game.levels.parked_streaming_of(mod_dim.id()).unwrap();
                assert!(!mod_parked.forced.contains(&(5, 5)));
                assert!(!mod_parked.forced.contains(&(7, 7)));
                assert!(mod_parked.forced.contains(&(8, 8)));
                let forced_parked = game.levels.parked_streaming_of(forced_dim.id()).unwrap();
                assert!(forced_parked.commanded().contains(&(3, 4)));
                assert!(forced_parked.forced.contains(&(3, 4)));
                let seen = SEEN.take();
                assert!(seen.contains(&("machines:quarry", vec![[1, 64, 1], [9, 64, 9]])));
                let ticking = game.levels_to_tick();
                assert!(ticking.contains(&mod_dim));
                assert!(ticking.contains(&forced_dim));
                // Saving the automatically opened level keeps an absent mod's
                // tickets exactly once, but doesn't revive a rejected ticket.
                game.enter_level(mod_dim).unwrap();
                game.save_chunk_tickets().unwrap();
                game.save_chunk_tickets().unwrap();
                assert_eq!(
                    mod_save.load_mod_tickets(known_slot),
                    [saved("machines:quarry", [9, 64, 9], (8, 8))]
                );
                assert_eq!(
                    mod_save
                        .load_mod_tickets(|id| (id == "missing:controller").then_some(u32::MAX)),
                    [absent]
                );
                game.enter_level(back).unwrap();
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_failed_ticketed_level_does_not_block_the_next_one() {
        with_game(|game| {
            let world = tempfile::tempdir().unwrap();
            game.world_root = world.path().to_path_buf();
            let back = game.dim;
            assert_eq!(back, Dim::Overworld);
            for dim in [Dim::Nether, Dim::End] {
                let save = horizon_client::save::SaveDir::new(
                    horizon_client::save::dimension_dir(world.path(), dim.id()),
                    dim.shape(),
                );
                save.save_chunk_tickets(&std::collections::HashSet::from([(1, 2)]), &[])
                    .unwrap();
                if dim == Dim::Nether {
                    let journal = horizon_world::world_storage::DIMENSION_CONVERT_JOURNALS[0];
                    std::fs::write(save.root.join(journal), []).unwrap();
                    assert!(game.open_level(dim).is_err());
                }
            }
            game.open_saved_portal_levels().unwrap();
            assert_eq!(game.dim, back);
            assert!(!game.levels.parked.contains_key(&Dim::Nether));
            assert!(game.levels_to_tick().contains(&Dim::End));

            // A built-in level with portal tickets has to open.
            let nether = horizon_client::save::SaveDir::new(
                horizon_client::save::dimension_dir(world.path(), Dim::Nether.id()),
                Dim::Nether.shape(),
            );
            let portal = horizon_client::ticket_levels::PortalTicket {
                chunk: (1, 2),
                level: 30,
                ticks_left: 300,
            };
            nether
                .save_chunk_tickets(&Default::default(), &[portal])
                .unwrap();
            assert!(game.open_saved_portal_levels().is_err());
            assert_eq!(game.dim, back);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn validation_sees_the_saved_tickets_not_ones_added_after_the_load() {
        with_machines(|game| {
            let level = game.level(game.dim.id()).unwrap();
            let tickets = vec![saved("machines:quarry", [1, 64, 1], (7, 7))];
            game.streaming.load_forced(Default::default(), tickets);
            // `level_load` runs after the load: its hold is the same owner's.
            let fresh = game.level_chunk_ref(level, [6, 6]).unwrap();
            {
                let _guard = in_mod("machines");
                let owner = mod_api::TicketOwner::Block([1, 64, 1]);
                assert!(game.chunk_set_mod_forced(fresh, quarry(), owner, true, false));
            }
            game.validate_mod_chunk_tickets(game.dim);
            assert!(!game.streaming.forced.contains(&(7, 7)), "saved one pruned");
            assert!(game.streaming.forced.contains(&(6, 6)), "fresh one kept");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn compact_ticket_footprints_control_exact_ticking_area() {
        struct Loaders;
        #[mod_api::__subscriptions]
        impl Hooks for Loaders {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                r.register_ticket_controller_with_footprint(
                    "single",
                    false,
                    mod_api::TicketFootprint::Compact1x1,
                );
                r.register_ticket_controller_with_footprint(
                    "grid3",
                    false,
                    mod_api::TicketFootprint::Compact3x3,
                );
            }
        }
        let mods: mod_api::Mods = vec![ModEntry::new("loaders", Box::new(Loaders))].into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let single = controller("loaders:single");
                let grid3 = controller("loaders:grid3");
                let level = game.level(game.dim.id()).unwrap();
                let c1 = game.level_chunk_ref(level, [50, 0]).unwrap();
                let c3 = game.level_chunk_ref(level, [80, 0]).unwrap();

                {
                    let _guard = in_mod("loaders");
                    assert!(c1.set_transient_forced(game, single, 1, true, false));
                    assert!(c3.set_mod_forced(
                        game,
                        grid3,
                        TicketOwner::Block([1280, 64, 0]),
                        true,
                        false
                    ));
                }
                game.update_chunk_tickets();

                // Compact1x1 at (50, 0): center entity-ticks, ±1 is FULL (not block-ticking), ±2 is unloaded.
                let levels = game.tickets.levels();
                assert!(levels.entity_ticking(50, 0));
                assert!(!levels.block_ticking(51, 0) && !levels.entity_ticking(51, 0));
                assert_eq!(
                    game.tickets.loading_level(51, 0),
                    horizon_client::ticket_levels::FULL
                );
                assert_eq!(
                    game.tickets.loading_level(52, 0),
                    horizon_client::ticket_levels::UNLOADED
                );

                // Compact3x3 at (80, 0): ±1 entity-ticks, ±2 is FULL (not block-ticking), ±3 is unloaded.
                assert!(levels.entity_ticking(80, 0));
                assert!(levels.entity_ticking(81, -1));
                assert!(!levels.block_ticking(82, 0) && !levels.entity_ticking(82, 0));
                assert_eq!(
                    game.tickets.loading_level(82, 0),
                    horizon_client::ticket_levels::FULL
                );
                assert_eq!(
                    game.tickets.loading_level(83, 0),
                    horizon_client::ticket_levels::UNLOADED
                );

                // Overlapping /forceload on (50, 0) adds vanilla BLOCK_TICKING at ±1 without losing compact state.
                game.streaming.set_forced(50, 0, true);
                game.update_chunk_tickets();
                assert!(game.tickets.levels().block_ticking(51, 0));
                game.streaming.set_forced(50, 0, false);
                game.update_chunk_tickets();
                assert!(game.tickets.levels().entity_ticking(50, 0));
                assert!(!game.tickets.levels().block_ticking(51, 0));

                // Reloading a saved compact ticket restores its compact footprint.
                let saved_c3 = vec![saved("loaders:grid3", [1280, 64, 0], (100, 0))];
                game.streaming.load_forced(Default::default(), saved_c3);
                game.validate_mod_chunk_tickets(game.dim);
                game.update_chunk_tickets();
                let reloaded = game.tickets.levels();
                assert!(reloaded.entity_ticking(101, 1));
                assert!(!reloaded.block_ticking(102, 0));
                assert_eq!(
                    game.tickets.loading_level(102, 0),
                    horizon_client::ticket_levels::FULL
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn light_and_loaded_reads_match_the_games_query_and_load_nothing() {
        use horizon_client::chunk::Light;
        use mod_api::LevelHost;

        with_game(|game| {
            let mut chunk = Chunk::empty(0, 0);
            // Block light 5 and sky light 12 in the lowest section.
            Arc::make_mut(&mut chunk.sections[0]).light = Light::Uniform(0xC5);
            game.world.chunks.insert((0, 0), Arc::new(chunk));
            let level = game.level(game.dim.id()).unwrap();
            let lit = [3, -60, 5];
            let sky = game.world.light(3, -60, 5) >> 4;
            let block = game.world.light(3, -60, 5) & 15;
            assert_eq!((sky, block), (12, 5));
            let chunks = game.world.chunks.len();
            let darken = game.sky_darken();

            game.with_level(|_, host, _| {
                assert_eq!(host.brightness(LightLayer::Block, lit), 5);
                assert_eq!(host.brightness(LightLayer::Sky, lit), 12);
                assert_eq!(host.raw_brightness(lit, 0), 12);
                assert_eq!(host.raw_brightness(lit, 9), 5);
                let pos = BlockPos::new(lit[0], lit[1], lit[2]);
                assert_eq!(
                    host.raw_brightness(lit, darken),
                    horizon_world::level::raw_brightness(&*host, pos, darken)
                );
                assert!(host.is_loaded([0, 319, 0]));
                assert!(!host.is_loaded([0, 320, 0]));
                assert!(!host.is_loaded([0, -65, 0]));
                assert!(!host.is_loaded([16, -60, 0]));
            });
            assert_eq!(
                game.level_brightness(level, LightLayer::Block, lit),
                Some(5)
            );
            assert_eq!(game.level_brightness(level, LightLayer::Sky, lit), Some(12));
            assert_eq!(
                game.level_brightness(level, LightLayer::Sky, [16, -60, 0]),
                None
            );
            assert_eq!(
                game.level_brightness(level, LightLayer::Sky, [0, 320, 0]),
                None
            );
            let stale = LevelRef::new(WorldEpoch::new(u64::MAX), game.dim.key());
            assert_eq!(game.level_brightness(stale, LightLayer::Sky, lit), None);
            assert_eq!(game.world.chunks.len(), chunks, "nothing was loaded");
        });
    }

    /// `check_light` queues the cell with the level's light edits, its state set to itself,
    /// where the next update asks a `dynamic_light` block again and relights it; a stale
    /// handle and a position that isn't loaded queue nothing.
    #[test]
    #[ignore = "daily"]
    fn check_light_queues_the_cell_with_the_light_edits() {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.world.light_edits.clear();
            let level = game.level(game.dim.id()).unwrap();
            let state = game.world.block(3, 64, 5).0;
            assert!(game.level_check_light(level, [3, 64, 5]));
            assert_eq!(game.world.light_edits, [((3, 64, 5), state, state)]);
            let stale = LevelRef::new(WorldEpoch::new(u64::MAX), game.dim.key());
            assert!(!game.level_check_light(stale, [3, 64, 5]));
            assert!(!game.level_check_light(level, [16, 64, 0]), "not loaded");
            assert!(
                !game.level_check_light(level, [3, 320, 5]),
                "above the world"
            );
            assert_eq!(game.world.light_edits.len(), 1);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn load_chunk_brings_a_lit_full_chunk_under_a_ticket_that_expires_after_a_tick() {
        use crate::game::Dim;
        use horizon_client::streaming::MAX_CHUNK_COORDINATE;
        use mod_api::{ChunkLoadEvent, ChunkStatus, FullChunkStatus};

        struct Observer(Arc<Mutex<Vec<(String, [i32; 2], bool)>>>);
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn chunk_load(&self, host: &mut dyn ServerHost, event: &mut ChunkLoadEvent<'_>) {
                let resident = host
                    .level(event.dimension)
                    .and_then(|lvl| lvl.chunk_ref(host, event.chunk))
                    .is_some_and(|c| c.loaded(host));
                self.0
                    .lock()
                    .unwrap()
                    .push((event.dimension.to_owned(), event.chunk, resident));
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![ModEntry::new(
            "load_chunk_probe",
            Box::new(Observer(seen.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_chunk_streaming(|game| {
                let level = game.level(game.dim.id()).unwrap();
                let target = [50, 50];
                let chunk_ref = level.chunk_ref(game, target).unwrap();
                assert!(!chunk_ref.loaded(game));

                // Synchronously loads to FULL (resident + lit) and fires chunk_load before returning.
                assert!(level.load_chunk(game, target));
                assert!(chunk_ref.loaded(game));
                assert_eq!(chunk_ref.status(game), Some(ChunkStatus::Full));
                assert_eq!(chunk_ref.full_status(game), Some(FullChunkStatus::Full));
                assert!(game.streaming.full_column_ready(&game.world, (50, 50)));
                assert!(!game.streaming.forced.contains(&(50, 50)));

                let target_loads: Vec<_> = seen
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(dim, pos, _)| dim == "minecraft:overworld" && *pos == target)
                    .cloned()
                    .collect();
                assert_eq!(
                    target_loads,
                    vec![("minecraft:overworld".to_owned(), target, true)],
                    "chunk_load fires once for the target while resident before returning"
                );

                // Calling again while FULL returns true immediately without firing chunk_load again.
                let before = seen.lock().unwrap().len();
                assert!(level.load_chunk(game, target));
                assert_eq!(seen.lock().unwrap().len(), before);

                // Tick T+1: UNKNOWN ticket survives one purge, holding (50, 50) while neighbours unload.
                // Ticket expiry is not physical unloading: the streaming sweep that unloads runs
                // only on a view-area change or every eighth tick, so tick until it has run.
                assert!(game.world.chunks.contains_key(&(51, 51)));
                game.streaming.purge_unknown_tickets();
                assert!(game.streaming.has_unknown_ticket((50, 50)));
                for _ in 0..16 {
                    game.update_world();
                    if !game.world.chunks.contains_key(&(51, 51)) {
                        break;
                    }
                }
                assert!(game.world.chunks.contains_key(&(50, 50)));
                assert!(!game.world.chunks.contains_key(&(51, 51)));

                // Tick T+2: UNKNOWN ticket expires, and (50, 50) unloads at the next sweep.
                game.streaming.purge_unknown_tickets();
                assert!(!game.streaming.has_unknown_ticket((50, 50)));
                for _ in 0..16 {
                    game.update_world();
                    if !game.world.chunks.contains_key(&(50, 50)) {
                        break;
                    }
                }
                assert!(!game.world.chunks.contains_key(&(50, 50)));

                // Refusals: stale handle, out of bounds, paused streaming.
                let stale =
                    LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
                assert!(!stale.load_chunk(game, [50, 50]));
                assert!(!level.load_chunk(game, [MAX_CHUNK_COORDINATE + 1, 0]));
                assert!(!level.load_chunk(game, [i32::MIN, 0]));
                game.streaming.paused = true;
                assert!(!level.load_chunk(game, [60, 60]));
                game.streaming.paused = false;

                // Parked level: works without switching game.dim and keeps idle level open.
                game.enter_level(Dim::Nether).unwrap();
                game.streaming.paused = false;
                game.streaming.mesh = false;
                game.streaming.radius = 0;
                game.enter_level(Dim::Overworld).unwrap();
                let nether = game.level("minecraft:the_nether").unwrap();
                assert!(nether.load_chunk(game, [40, 40]));
                assert_eq!(game.dim, Dim::Overworld);
                let nether_chunk = nether.chunk_ref(game, [40, 40]).unwrap();
                assert!(nether_chunk.loaded(game));
                assert_eq!(nether_chunk.status(game), Some(ChunkStatus::Full));
                assert!(
                    game.levels
                        .parked_of("minecraft:the_nether")
                        .unwrap()
                        .streaming
                        .has_unknown_ticket((40, 40))
                );
                let nether_loads: Vec<_> = seen
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(dim, pos, _)| dim == "minecraft:the_nether" && *pos == [40, 40])
                    .cloned()
                    .collect();
                assert_eq!(
                    nether_loads,
                    vec![("minecraft:the_nether".to_owned(), [40, 40], true)]
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn load_chunk_refuses_clients() {
        use super::super::native_entity_refs::tests::with_client_game;

        with_client_game(|game| {
            let level = LevelRef::new(WorldEpoch::new(0), game.dim.key());
            assert!(!level.load_chunk(game, [0, 0]));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn brush_block_advances_dusted_unpacks_loot_and_completes_on_tenth_stroke() {
        use horizon_client::containers::BlockEntity;
        use horizon_core::nbt::Tag;
        use horizon_items::items::ItemStack;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let loot = horizon_world::loot::LootData::load(
                &game.options.resources,
                &Default::default(),
                game.res.item_defaults(),
            )
            .unwrap();
            game.server_loot.set(Some(Arc::new(loot)));
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let pos = [3, 64, 5];
            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:suspicious_sand")
                .unwrap();
            assert_eq!(
                game.level_set_block(level, pos, sand, BlockUpdateFlags::NONE),
                Ok(true)
            );
            if let Some(BlockEntity::Brushable(b)) = game.world.block_entities.get_mut(&(3, 64, 5))
            {
                b.loot_table = Some(Tag::String("minecraft:archaeology/desert_pyramid".into()));
            } else {
                panic!("suspicious_sand should create a Brushable block entity");
            }
            // Holding a brush must not be required or worn by `LevelRef::brush_block`.
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:brush", 1));
            let initial_damage = game.inventory[game.selected].as_ref().unwrap().damage;

            let expected_dusted = ["1", "1", "2", "2", "2", "3", "3", "3", "3"];
            for (i, expected) in expected_dusted.iter().enumerate() {
                assert!(
                    !level.brush_block(game, pos, Direction::Up, None, None),
                    "stroke {} should not complete",
                    i + 1
                );
                // A second stroke inside the 10-tick cooldown must not count.
                game.world.game_time += 5;
                assert!(
                    !level.brush_block(game, pos, Direction::East, None, None),
                    "cooldown stroke after stroke {} should not count",
                    i + 1
                );
                let state = game
                    .pack
                    .assets
                    .registry
                    .state(game.world.block(pos[0], pos[1], pos[2]))
                    .unwrap();
                assert_eq!(state.name, "minecraft:suspicious_sand");
                assert_eq!(
                    state.properties.get("dusted").map(String::as_str),
                    Some(*expected),
                    "dusted after stroke {}",
                    i + 1
                );
                if i == 0 {
                    let Some(BlockEntity::Brushable(b)) =
                        game.world.block_entities.get(&(3, 64, 5))
                    else {
                        panic!("brushable block entity missing after first stroke");
                    };
                    assert!(
                        b.loot_table.is_none(),
                        "loot table should unpack on stroke 1"
                    );
                    assert!(b.item.is_some(), "unpacked loot item should be stored");
                    assert_eq!(b.hit_direction, Some(1), "first face (Up) should latch");
                }
                game.world.game_time += 5;
            }

            assert!(
                level.brush_block(game, pos, Direction::Up, None, None),
                "tenth stroke should complete brushing"
            );
            let final_state = game
                .pack
                .assets
                .registry
                .state(game.world.block(pos[0], pos[1], pos[2]))
                .unwrap();
            assert_eq!(final_state.name, "minecraft:sand");
            let drops = level.item_entities(game).unwrap();
            assert_eq!(drops.len(), 1, "completed brush should drop the loot item");
            assert_eq!(
                game.inventory[game.selected].as_ref().unwrap().damage,
                initial_damage,
                "held brush must not wear"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn brush_block_refuses_invalid_targets_and_open_transactions() {
        use mod_api::HostTransaction;

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let stone_pos = [2, 64, 5];
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            assert_eq!(
                game.level_set_block(level, stone_pos, stone, BlockUpdateFlags::NONE),
                Ok(true)
            );
            assert!(!level.brush_block(game, stone_pos, Direction::Up, None, None));
            assert_eq!(game.world.block(2, 64, 5), stone);

            let pos = [3, 64, 5];
            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:suspicious_sand")
                .unwrap();
            assert_eq!(
                game.level_set_block(level, pos, sand, BlockUpdateFlags::NONE),
                Ok(true)
            );

            // Stale level, unloaded position, out-of-height position, and unknown player.
            let stale = LevelRef::new(WorldEpoch::new(u64::MAX), game.dim.key());
            assert!(!stale.brush_block(game, pos, Direction::Up, None, None));
            assert!(!level.brush_block(game, [16, 64, 0], Direction::Up, None, None));
            assert!(!level.brush_block(game, [3, 320, 5], Direction::Up, None, None));
            let epoch = game.native_lifecycle.epoch().unwrap();
            let bogus_player =
                mod_api::__private::game::player_ref(mod_api::EntityRef::new(epoch, 999), 999);
            assert!(!level.brush_block(game, pos, Direction::Up, Some(bogus_player), None));

            // Inside an open transaction: refused without mutating.
            let _: Result<(), ()> = game.transaction(|host, _| {
                assert!(!level.brush_block(host, pos, Direction::Up, None, None));
                Err(())
            });
            assert!(game.brushing.is_empty());

            // Removing the brushable block entity makes the block non-brushable.
            assert!(level.remove_block_entity(game, pos));
            assert!(!level.brush_block(game, pos, Direction::Up, None, None));
            assert!(game.brushing.is_empty());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn brush_block_passes_explicit_player_and_detached_tool_to_loot_drops() {
        use horizon_client::containers::BlockEntity;
        use horizon_items::items::ItemStack;
        use mod_api::ItemKey;

        struct LootProbe(Arc<Mutex<Vec<(Option<u128>, Option<ItemKey>)>>>);

        #[mod_api::__subscriptions]
        impl mod_api::Hooks for LootProbe {
            fn loot_drops(
                &self,
                _host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::LootDropsEvent<'_>,
            ) {
                self.0
                    .lock()
                    .unwrap()
                    .push((event.context.player, event.context.tool.map(|s| s.item())));
            }
        }

        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            crate::game::native_entity_refs::tests::bind_local_player(game, 11, 123);
            let level = game.level(game.dim.id()).unwrap();
            let player = game.player(123).unwrap();
            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:suspicious_sand")
                .unwrap();
            let brush_key = mod_api::__private::item_key("minecraft:brush").unwrap();

            let seen = Arc::new(Mutex::new(Vec::new()));
            let mods = vec![mod_api::ModEntry::new(
                "brush_loot_probe",
                Box::new(LootProbe(Arc::clone(&seen))) as Box<dyn mod_api::Hooks>,
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                // 1. With explicit player and detached tool (distinct from held item).
                let pos_a = [3, 64, 5];
                assert_eq!(
                    game.level_set_block(level, pos_a, sand, BlockUpdateFlags::NONE),
                    Ok(true)
                );
                if let Some(BlockEntity::Brushable(b)) =
                    game.world.block_entities.get_mut(&(3, 64, 5))
                {
                    b.item = Some(ItemStack::new("minecraft:diamond", 1));
                }
                game.inventory[game.selected] = Some(ItemStack::new("minecraft:stick", 1));
                let detached = mod_api::ItemStack::new(brush_key, 1).unwrap();
                for stroke in 0..10 {
                    let done = level.brush_block(
                        game,
                        pos_a,
                        Direction::Up,
                        Some(player),
                        Some(&detached),
                    );
                    assert_eq!(done, stroke == 9);
                    game.world.game_time += 10;
                }

                // 2. Playerless and toolless.
                let pos_b = [4, 64, 5];
                assert_eq!(
                    game.level_set_block(level, pos_b, sand, BlockUpdateFlags::NONE),
                    Ok(true)
                );
                if let Some(BlockEntity::Brushable(b)) =
                    game.world.block_entities.get_mut(&(4, 64, 5))
                {
                    b.item = Some(ItemStack::new("minecraft:emerald", 1));
                }
                for stroke in 0..10 {
                    let done = level.brush_block(game, pos_b, Direction::Up, None, None);
                    assert_eq!(done, stroke == 9);
                    game.world.game_time += 10;
                }
            });

            let seen = seen.lock().unwrap();
            assert_eq!(*seen, vec![(Some(123), Some(brush_key)), (None, None)]);
        });
    }
}

#[cfg(test)]
mod environment_read_tests {
    use crate::game::execution_role::ExecutionRole;
    use crate::game::{Dim, native_entity_refs::tests::with_game};
    use horizon_client::chunk::Chunk;
    use horizon_client::vanillagen::{TerrainResources, VanillaTerrain};
    use horizon_protocol::connection::Pipe;
    use mod_api::StructureSearch;
    use mod_api::{BiomeSearch, LevelRef, WorldEpoch};
    use std::sync::Arc;

    fn paint_biome(game: &mut crate::game::Game<'_>, name: &str) {
        let biome = world_biomes!(game).id(name);
        let mut chunk = Chunk::empty(0, 0);
        for y in 0..chunk.sections.len() as i32 * 4 {
            for x in 0..4 {
                for z in 0..4 {
                    chunk.set_biome_cell(x, y, z, biome);
                }
            }
        }
        game.world.chunks.insert((0, 0), Arc::new(chunk));
    }

    #[test]
    #[ignore = "daily"]
    fn biome_reads_follow_live_cells_parked_levels_and_client_login_without_loading() {
        with_game(|game| {
            let overworld = game.level("minecraft:overworld").unwrap();
            paint_biome(game, "minecraft:plains");
            let before = (game.world.chunks.len(), game.streaming.pending());
            assert_eq!(
                overworld.biome_at(game, [8, 64, 8]).as_deref(),
                Some("minecraft:plains")
            );
            assert_eq!(overworld.biome_at(game, [31, 64, 31]), None);
            assert_eq!(before, (game.world.chunks.len(), game.streaming.pending()));
            paint_biome(game, "minecraft:desert");
            assert_eq!(
                overworld.biome_at(game, [8, 64, 8]).as_deref(),
                Some("minecraft:desert")
            );
            game.enter_level(Dim::Nether).unwrap();
            assert_eq!(
                overworld.biome_at(game, [8, 64, 8]).as_deref(),
                Some("minecraft:desert"),
                "parked level's cells"
            );
            game.enter_level(Dim::Overworld).unwrap();
            let stale = LevelRef::new(
                WorldEpoch::new(overworld.epoch().get() + 1),
                overworld.dimension(),
            );
            assert_eq!(stale.biome_at(game, [8, 64, 8]), None);

            game.options.execution_role = ExecutionRole::Client;
            game.options.dedicated = None;
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "BiomeReadTest").unwrap();
            assert_eq!(
                overworld.client_biome(game, [8, 64, 8]),
                None,
                "not logged in"
            );
            game.remote.as_mut().unwrap().logged_in = true;
            paint_biome(game, "minecraft:snowy_plains");
            let client_level = game.level("minecraft:overworld").unwrap();
            let before = (game.world.chunks.len(), game.streaming.pending());
            assert_eq!(
                client_level.client_biome(game, [8, 64, 8]).as_deref(),
                Some("minecraft:snowy_plains")
            );
            assert_eq!(client_level.client_biome(game, [31, 64, 31]), None);
            let foreign = LevelRef::new(client_level.epoch(), mod_api::DimensionKey::NETHER);
            assert_eq!(foreign.client_biome(game, [8, 64, 8]), None);
            assert_eq!(before, (game.world.chunks.len(), game.streaming.pending()));
            game.remote.as_mut().unwrap().logged_in = false;
            assert_eq!(
                client_level.client_biome(game, [8, 64, 8]),
                None,
                "logged out"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn floor_reads_real_collision_shapes_and_refuses_unloaded_positions() {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level("minecraft:overworld").unwrap();
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let slab = registry.default_state("minecraft:oak_slab").unwrap();
            let fence = registry.default_state("minecraft:oak_fence").unwrap();
            for (x, block, height, above) in [
                (2, stone, 1.0, 0.0),
                (5, slab, 0.5, f64::NEG_INFINITY),
                (8, fence, 1.5, 0.5),
            ] {
                game.world.set(x, 100, 8, block).unwrap();
                assert_eq!(level.block_floor_height(game, [x, 100, 8]), Some(height));
                assert_eq!(level.block_floor_height(game, [x, 101, 8]), Some(above));
            }
            assert_eq!(
                level.block_floor_height(game, [12, 100, 8]),
                Some(f64::NEG_INFINITY)
            );
            let before = (game.world.chunks.len(), game.streaming.pending());
            assert_eq!(level.block_floor_height(game, [32, 100, 8]), None);
            assert_eq!(
                level.block_floor_height(game, [8, game.world.top_y(), 8]),
                None
            );
            assert_eq!(before, (game.world.chunks.len(), game.streaming.pending()));
            game.enter_level(Dim::Nether).unwrap();
            assert_eq!(
                level.block_floor_height(game, [5, 100, 8]),
                Some(0.5),
                "parked collision shapes"
            );
            let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
            assert_eq!(stale.block_floor_height(game, [5, 100, 8]), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn environment_floats_read_time_weather_and_the_biome_at_a_position() {
        with_game(|game| {
            let overworld = game.level("minecraft:overworld").unwrap();
            paint_biome(game, "minecraft:plains");
            game.world.weather.rain_level = (0.0, 0.0);
            game.world.weather.thunder_level = (0.0, 0.0);
            let sun = |game: &crate::game::Game<'_>| {
                overworld.environment_float(
                    game,
                    "minecraft:visual/sky_light_factor",
                    [8.5, 64.0, 8.5],
                )
            };
            // data/minecraft/timeline/day.json: 1.0 from 730 to 11270, 0.24 from 13140 to 22860.
            game.world.day_time = 6000;
            assert_eq!(sun(game), Some(1.0));
            assert_eq!(
                overworld.environment_float(game, "visual/sky_light_factor", [8.5, 64.0, 8.5]),
                Some(1.0),
                "the namespace may be left out"
            );
            game.world.day_time = 18000;
            assert_eq!(sun(game), Some(0.24));
            game.world.day_time = 6000;
            game.world.weather.rain_level = (1.0, 1.0);
            let rainy = sun(game).unwrap();
            assert!(rainy < 1.0, "rain dims the sky: {rainy}");
            game.world.weather.rain_level = (0.0, 0.0);
            // The biome layer: pale_garden.json sets audio/music_volume to 0.
            let music = |game: &crate::game::Game<'_>| {
                overworld.environment_float(game, "audio/music_volume", [8.5, 64.0, 8.5])
            };
            assert_eq!(music(game), Some(1.0));
            paint_biome(game, "minecraft:pale_garden");
            assert_eq!(music(game), Some(0.0));
            assert_eq!(
                overworld.environment_float(game, "visual/sky_color", [8.5, 64.0, 8.5]),
                None,
                "not a float"
            );
            assert_eq!(
                overworld.environment_float(game, "visual/nothing", [0.0; 3]),
                None
            );
            let stale = LevelRef::new(
                WorldEpoch::new(overworld.epoch().get() + 1),
                overworld.dimension(),
            );
            assert_eq!(
                stale.environment_float(game, "visual/sky_light_factor", [0.0; 3]),
                None
            );

            game.options.execution_role = ExecutionRole::Client;
            game.options.dedicated = None;
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "EnvironmentReadTest").unwrap();
            game.remote.as_mut().unwrap().logged_in = true;
            let level = game.level("minecraft:overworld").unwrap();
            paint_biome(game, "minecraft:pale_garden");
            let pos = [8.5, 64.0, 8.5];
            assert_eq!(
                level.environment_float(game, "audio/music_volume", pos),
                Some(0.0),
                "the client's copy of the biome"
            );
            paint_biome(game, "minecraft:plains");
            assert_eq!(
                level.environment_float(game, "audio/music_volume", pos),
                Some(1.0)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn environment_values_are_typed_and_answer_for_a_clients_level() {
        use mod_api::{EnvironmentValue as V, MoonPhase};

        with_game(|game| {
            let pos = [8.5, 64.0, 8.5];
            let overworld = game.level("minecraft:overworld").unwrap();
            paint_biome(game, "minecraft:plains");
            game.world.weather.rain_level = (0.0, 0.0);
            game.world.weather.thunder_level = (0.0, 0.0);
            let read =
                |game: &crate::game::Game<'_>, id: &str| overworld.environment_value(game, id, pos);
            // Noon of the first day, then a day later: data/minecraft/timeline/moon.json.
            game.world.day_time = 6000;
            assert_eq!(
                read(game, "visual/moon_phase"),
                Some(V::MoonPhase(MoonPhase::FullMoon))
            );
            game.world.day_time = 4 * 24000 + 6000;
            assert_eq!(
                read(game, "minecraft:visual/moon_phase"),
                Some(V::MoonPhase(MoonPhase::NewMoon))
            );
            game.world.day_time = 6000;
            assert_eq!(
                read(game, "visual/sky_light_factor"),
                Some(V::Float(1.0)),
                "a float as environment_float reads it"
            );
            // plains.json: #78a7ff, untouched at noon.
            let plains = [0x78, 0xa7, 0xff].map(|c: u8| f32::from(c) / 255.0);
            assert_eq!(read(game, "visual/sky_color"), Some(V::Rgb(plains)));
            assert!(matches!(read(game, "visual/cloud_color"), Some(V::Rgba(_))));
            assert_eq!(
                read(game, "gameplay/water_evaporates"),
                Some(V::Bool(false))
            );
            assert!(matches!(
                read(game, "gameplay/eyeblossom_open"),
                Some(V::TriState(_))
            ));
            assert_eq!(read(game, "gameplay/monsters_burn"), Some(V::Bool(true)));
            for id in [
                "audio/ambient_sounds",
                "audio/background_music",
                "gameplay/villager_activity",
                "visual/nothing",
                "other:visual/sky_color",
            ] {
                assert_eq!(read(game, id), None, "{id}");
            }
            game.enter_level(Dim::Nether).unwrap();
            let nether = game.level("minecraft:the_nether").unwrap();
            assert_eq!(
                nether.environment_value(game, "gameplay/water_evaporates", pos),
                Some(V::Bool(true))
            );
            assert_eq!(
                read(game, "visual/sky_color"),
                Some(V::Rgb(plains)),
                "a parked level"
            );
            game.enter_level(Dim::Overworld).unwrap();

            game.options.execution_role = ExecutionRole::Client;
            game.options.dedicated = None;
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "EnvironmentValueTest").unwrap();
            assert_eq!(read(game, "visual/sky_color"), None, "not logged in yet");
            game.remote.as_mut().unwrap().logged_in = true;
            paint_biome(game, "minecraft:desert");
            let level = game.level("minecraft:overworld").unwrap();
            let read =
                |game: &crate::game::Game<'_>, id: &str| level.environment_value(game, id, pos);
            assert!(
                matches!(read(game, "visual/fog_color"), Some(V::Rgb(_))),
                "the client's own level"
            );
            assert_eq!(
                read(game, "gameplay/water_evaporates"),
                Some(V::Bool(false))
            );
            assert_eq!(
                read(game, "gameplay/monsters_burn"),
                None,
                "an attribute a server does not send"
            );
            assert!(
                nether
                    .environment_value(game, "visual/fog_color", pos)
                    .is_none(),
                "only the level the client is in"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn sky_and_logical_height_read_the_named_dimension_and_client_state() {
        use horizon_client::chunk::LevelShape;

        with_game(|game| {
            let overworld = game.level("minecraft:overworld").unwrap();
            assert_eq!(overworld.logical_height(game), Some(384));
            for time in [0, 6000, 12000, 18000, 24000] {
                game.world.day_time = time;
                assert_eq!(overworld.get_sky_darken(game), Some(game.sky_darken()));
            }
            game.world.day_time = 6000;
            game.world.weather.rain_level = (0.0, 0.0);
            game.world.weather.thunder_level = (0.0, 0.0);
            game.enter_level(Dim::Nether).unwrap();
            let nether = game.level("minecraft:the_nether").unwrap();
            assert_eq!(nether.logical_height(game), Some(128));
            assert_eq!(
                nether.height(game),
                Some((0, 256)),
                "logical and build heights differ"
            );
            assert_eq!(nether.get_sky_darken(game), Some(11));
            // The vanilla fixture records clear midnight as 11 and half-rain noon as 1.
            // Change the shared state while the Overworld snapshot stays parked at noon.
            game.world.day_time = 18000;
            assert_eq!(overworld.day_time(game), Some(18000));
            assert_eq!(overworld.get_sky_darken(game), Some(11));
            game.world.day_time = 6000;
            game.world.weather.rain_level = (0.5, 0.5);
            assert_eq!(overworld.get_sky_darken(game), Some(1));
            assert_eq!(nether.get_sky_darken(game), Some(11));
            assert_eq!(game.dim, Dim::Nether, "a read does not swap levels");
            let parked = game.levels.parked_world_of("minecraft:overworld").unwrap();
            assert_eq!(
                parked.day_time, 6000,
                "the parked snapshot is not rewritten"
            );
            assert_eq!(parked.weather.levels(1.0), (0.0, 0.0));
            game.enter_level(Dim::Overworld).unwrap();
            game.world.day_time = 6000;
            assert_eq!(nether.logical_height(game), Some(128));
            assert_eq!(
                nether.get_sky_darken(game),
                Some(11),
                "parked level keeps its dimension's sky"
            );
            // The End's own branch of Game::sky_darken: the vanilla vectors record 0 at every time.
            game.enter_level(Dim::End).unwrap();
            for time in [0, 1234, 6000, 12500, 18000] {
                game.world.day_time = time;
                assert_eq!(game.sky_darken(), 0, "the End at {time}");
            }
            game.enter_level(Dim::Overworld).unwrap();
            game.world.day_time = 6000;
            let stale = LevelRef::new(
                WorldEpoch::new(overworld.epoch().get() + 1),
                overworld.dimension(),
            );
            assert_eq!(stale.logical_height(game), None);
            assert_eq!(stale.get_sky_darken(game), None);

            game.options.execution_role = ExecutionRole::Client;
            game.options.dedicated = None;
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "SkyReadTest").unwrap();
            assert_eq!(overworld.logical_height(game), None, "not logged in");
            game.remote.as_mut().unwrap().logged_in = true;
            game.world.shape = LevelShape::new(-128, 512, 256, true, false).unwrap();
            let level = game.level("minecraft:overworld").unwrap();
            assert_eq!(
                level.logical_height(game),
                Some(256),
                "client's own dimension shape"
            );
            assert_eq!(level.get_sky_darken(game), Some(game.sky_darken()));
            assert_eq!(
                nether.logical_height(game),
                None,
                "another dimension isn't visible to a client"
            );
        });
    }

    fn terrain_locator(
        game: &crate::game::Game<'_>,
        seed: i64,
        dimension: &str,
    ) -> Arc<VanillaTerrain> {
        let directory = game.options.resources.join("worldgen");
        let terrain = VanillaTerrain::for_dimension(
            TerrainResources {
                data: Some(&game.pack.data_changes),
                dir: &directory,
                registry: &game.pack.assets.registry,
                biomes: world_biomes!(game),
                item_data: &game.res.core.item_data,
            },
            seed,
            dimension,
        )
        .unwrap();
        Arc::new(terrain)
    }

    #[test]
    #[ignore = "daily"]
    fn closest_biome_uses_the_named_generator_without_loading_resident_chunks() {
        with_game(|game| {
            game.enter_level(Dim::Nether).unwrap();
            let terrain = terrain_locator(game, 12345, "minecraft:the_nether");
            game.end.set_locator(Some(terrain));
            let nether = game.level("minecraft:the_nether").unwrap();
            let parameters = BiomeSearch::new([8, 64, 8], 0, 32, 64);
            let before = (game.world.chunks.len(), game.streaming.pending());
            let found = nether
                .find_closest_biome(game, "#minecraft:is_nether", parameters)
                .expect("all Nether source biomes match");
            assert_eq!(
                found.position,
                [8, 64, 8],
                "vanilla samples the origin first"
            );
            assert!(
                [
                    "minecraft:nether_wastes",
                    "minecraft:soul_sand_valley",
                    "minecraft:crimson_forest",
                    "minecraft:warped_forest",
                    "minecraft:basalt_deltas"
                ]
                .contains(&found.biome.as_str())
            );
            assert_eq!(
                nether.find_closest_biome(game, "minecraft:plains", parameters),
                None
            );
            assert_eq!(
                nether.find_closest_biome(game, "minecraft:no_such_biome", parameters),
                None
            );
            assert_eq!(
                nether.find_closest_biome(
                    game,
                    "#minecraft:is_nether",
                    BiomeSearch::new([0, 64, 0], -1, 32, 64)
                ),
                None
            );
            assert_eq!(
                nether.find_closest_biome(
                    game,
                    "#minecraft:is_nether",
                    BiomeSearch::new([0, 64, 0], 32, 0, 64)
                ),
                None
            );
            // The old public boundary accepted these calls and could panic or hang.
            let huge_step = nether
                .find_closest_biome(
                    game,
                    "#minecraft:is_nether",
                    BiomeSearch::new([0, 64, 0], 0, 32, i32::MAX),
                )
                .expect("a step larger than the build height samples only the origin");
            assert_eq!(huge_step.position, [0, 64, 0]);
            for parameters in [
                BiomeSearch::new([0, 64, 0], i32::MAX, 1, 1),
                BiomeSearch::new([0, 64, 0], 128, 1, i32::MAX),
                BiomeSearch::new([0, 64, 0], 16, 1, 1),
                BiomeSearch::new([0, 64, 0], 0, 32, 0),
                BiomeSearch::new([0, 64, 0], 0, 32, -1),
            ] {
                assert_eq!(
                    nether.find_closest_biome(game, "#minecraft:is_nether", parameters),
                    None,
                    "invalid or over-budget input must be refused even if the origin matches"
                );
            }
            assert_eq!(before, (game.world.chunks.len(), game.streaming.pending()));
            game.enter_level(Dim::Overworld).unwrap();
            let parked = nether
                .find_closest_biome(game, "#minecraft:is_nether", parameters)
                .unwrap();
            assert_eq!(parked, found, "parked level retains its generator and seed");
            let stale = LevelRef::new(
                WorldEpoch::new(nether.epoch().get() + 1),
                nether.dimension(),
            );
            assert_eq!(
                stale.find_closest_biome(game, "#minecraft:is_nether", parameters),
                None
            );
        });
    }

    /// The nearest stronghold lies on vanilla's first ring: 3 strongholds at
    /// `4 * 32 + (nextDouble - 0.5) * 32 * 2.5` chunks from the origin, 88 to 168
    /// (`ConcentricRingsStructurePlacement` with distance 32), each then moved
    /// to a biome it may start in within 112 blocks.
    #[test]
    #[ignore = "daily"]
    fn nearest_structure_uses_the_named_generator_without_loading_resident_chunks() {
        with_game(|game| {
            let terrain = terrain_locator(game, 12345, "minecraft:overworld");
            game.end.set_locator(Some(terrain));
            let overworld = game.level("minecraft:overworld").unwrap();
            let before = (game.world.chunks.len(), game.streaming.pending());
            let search = StructureSearch::new([0, 64, 0], 100);
            let found = overworld
                .find_nearest_structure(game, "minecraft:stronghold", search)
                .expect("every Overworld has strongholds");
            assert_eq!(found.structure, "minecraft:stronghold");
            let [x, y, z] = found.position;
            assert_eq!(y, 0, "the start chunk's corner at y 0");
            assert_eq!((x.rem_euclid(16), z.rem_euclid(16)), (0, 0));
            // `findBiomeHorizontal` then moves each ring position up to 112 blocks.
            let chunks = f64::from(x.div_euclid(16)).hypot(f64::from(z.div_euclid(16)));
            assert!((81.0..=175.0).contains(&chunks), "{chunks} chunks out");
            assert_eq!(
                overworld.find_nearest_structure(game, "stronghold", search),
                Some(found.clone()),
                "an id without a namespace is minecraft's"
            );
            assert_eq!(
                overworld.find_nearest_structure(game, "#minecraft:eye_of_ender_located", search),
                Some(found.clone()),
                "a tag searches its members"
            );
            assert_eq!(
                overworld.find_nearest_structure(
                    game,
                    "minecraft:stronghold",
                    StructureSearch::new([x, 64, z], 0)
                ),
                Some(found.clone()),
                "from the start itself"
            );
            for structure in ["minecraft:fortress", "minecraft:no_such_structure"] {
                assert_eq!(
                    overworld.find_nearest_structure(game, structure, search),
                    None,
                    "{structure} does not generate here"
                );
            }
            for parameters in [
                StructureSearch::new([0, 64, 0], -1),
                StructureSearch::new([0, 64, 0], StructureSearch::MAX_RADIUS + 1),
                StructureSearch::new([0, 64, 0], i32::MAX),
                StructureSearch::new([i32::MAX, 64, 0], 100),
                StructureSearch::new([0, 64, i32::MIN], 100),
                StructureSearch::new([30_000_000, 64, 0], 0),
            ] {
                assert_eq!(
                    overworld.find_nearest_structure(game, "minecraft:stronghold", parameters),
                    None,
                    "{parameters:?} is refused"
                );
            }
            assert!(
                overworld
                    .find_nearest_structure(
                        game,
                        "minecraft:stronghold",
                        StructureSearch::new([29_999_999, i32::MIN, -30_000_000], 0)
                    )
                    .is_some(),
                "the world's edge and any height are searched"
            );
            assert_eq!(before, (game.world.chunks.len(), game.streaming.pending()));
            let stale = LevelRef::new(
                WorldEpoch::new(overworld.epoch().get() + 1),
                overworld.dimension(),
            );
            assert_eq!(
                stale.find_nearest_structure(game, "minecraft:stronghold", search),
                None
            );
        });
    }

    /// A village start's box is its pieces' union grown by 12 for its terrain adaptation, so
    /// its corner is in the box and in no piece, and a piece's corner is in both.
    #[test]
    #[ignore = "daily"]
    fn structures_at_names_the_starts_whose_box_holds_a_position() {
        use mod_api::StructureAt;

        with_game(|game| {
            let terrain = terrain_locator(game, 12345, "minecraft:overworld");
            game.end.set_locator(Some(terrain.clone()));
            let overworld = game.level("minecraft:overworld").unwrap();
            let village = "minecraft:village_plains";
            let found = overworld
                .find_nearest_structure(game, village, StructureSearch::new([0, 64, 0], 100))
                .expect("seed 12345 has a plains village");
            let home = (found.position[0] >> 4, found.position[2] >> 4);
            let start = terrain
                .starts_at(home.0, home.1)
                .into_iter()
                .find(|start| start.name == village)
                .expect("the located chunk owns the start");
            let in_piece = start.pieces[0].bounding_box().min;
            let in_box = start.bounding_box.min;
            assert!(
                !start
                    .pieces
                    .iter()
                    .any(|p| p.bounding_box().is_inside(in_box)),
                "the box's corner is outside every piece"
            );
            let refer = |game: &mut crate::game::Game<'_>, pos: [i32; 3]| {
                let mut chunk = Chunk::empty(pos[0] >> 4, pos[2] >> 4);
                chunk.structure_refs = vec![(Arc::from(village), home)];
                game.world
                    .chunks
                    .insert((pos[0] >> 4, pos[2] >> 4), Arc::new(chunk));
            };
            let unloaded = [in_box[0], in_box[1], in_box[2]];
            assert_eq!(overworld.structures_at(game, unloaded), None);

            refer(game, in_piece);
            refer(game, in_box);
            assert_eq!(
                overworld.structures_at(game, in_piece),
                Some(vec![StructureAt::new(village.to_owned(), true, true)])
            );
            assert_eq!(
                overworld.structures_at(game, in_box),
                Some(vec![StructureAt::new(village.to_owned(), true, false)])
            );
            let above = [in_box[0], start.bounding_box.max[1] + 1, in_box[2]];
            assert_eq!(overworld.structures_at(game, above), Some(Vec::new()));
            let stale = LevelRef::new(
                WorldEpoch::new(overworld.epoch().get() + 1),
                overworld.dimension(),
            );
            assert_eq!(stale.structures_at(game, in_piece), None);

            // A reference to starts the generator doesn't hold: unknown, and nothing is built.
            let far = (home.0 + 4000, home.1);
            let mut chunk = Chunk::empty(in_box[0] >> 4, in_box[2] >> 4);
            chunk.structure_refs = vec![(Arc::from(village), far)];
            game.world
                .chunks
                .insert((in_box[0] >> 4, in_box[2] >> 4), Arc::new(chunk));
            assert!(terrain.cached_starts_at(far.0, far.1).is_none());
            assert_eq!(overworld.structures_at(game, in_box), None);
            assert!(
                terrain.cached_starts_at(far.0, far.1).is_none(),
                "the read built no start"
            );

            game.end.set_locator(None);
            assert_eq!(
                overworld.structures_at(game, in_piece),
                None,
                "references nothing locates are unknown"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn structure_starts_gives_the_starts_a_chunk_refers_to_with_their_pieces() {
        with_game(|game| {
            let terrain = terrain_locator(game, 12345, "minecraft:overworld");
            game.end.set_locator(Some(terrain.clone()));
            let overworld = game.level("minecraft:overworld").unwrap();
            let village = "minecraft:village_plains";
            let found = overworld
                .find_nearest_structure(game, village, StructureSearch::new([0, 64, 0], 100))
                .expect("seed 12345 has a plains village");
            let home = (found.position[0] >> 4, found.position[2] >> 4);
            let start = terrain
                .starts_at(home.0, home.1)
                .into_iter()
                .find(|start| start.name == village)
                .expect("the located chunk owns the start");
            let put = |game: &mut crate::game::Game<'_>, refs: Vec<(Arc<str>, (i32, i32))>| {
                let mut chunk = Chunk::empty(home.0 + 1, home.1);
                chunk.structure_refs = refs;
                game.world
                    .chunks
                    .insert((home.0 + 1, home.1), Arc::new(chunk));
            };
            let beside = [home.0 + 1, home.1];
            assert_eq!(overworld.structure_starts(game, beside), None, "not loaded");
            put(game, Vec::new());
            assert_eq!(overworld.structure_starts(game, beside), Some(Vec::new()));

            // A chunk beside the start's own gives the start, once, and the chunk that owns it.
            put(
                game,
                vec![(Arc::from(village), home), (Arc::from(village), home)],
            );
            let starts = overworld.structure_starts(game, beside).unwrap();
            assert_eq!(starts.len(), 1);
            assert_eq!(starts[0].structure, village);
            assert_eq!(starts[0].chunk, [home.0, home.1]);
            let saved: Vec<_> = start.pieces.iter().filter_map(|p| p.save()).collect();
            assert!(!saved.is_empty(), "a village's pieces are saved");
            assert_eq!(starts[0].pieces, saved);

            // A reference to another structure of that chunk is not this start.
            put(game, vec![(Arc::from("minecraft:mineshaft"), home)]);
            assert_eq!(overworld.structure_starts(game, beside), Some(Vec::new()));

            // Starts the generator doesn't hold are unknown, and nothing is built.
            let far = (home.0 + 4000, home.1);
            put(game, vec![(Arc::from(village), far)]);
            assert_eq!(overworld.structure_starts(game, beside), None);
            assert!(
                terrain.cached_starts_at(far.0, far.1).is_none(),
                "the read built no start"
            );
            let stale = LevelRef::new(
                WorldEpoch::new(overworld.epoch().get() + 1),
                overworld.dimension(),
            );
            assert_eq!(stale.structure_starts(game, beside), None);
        });
    }

    /// API results over original fixture worlds, compared with independently recorded vanilla calls.
    #[test]
    #[ignore = "daily"]
    fn level_environment_reads_match_vanilla_vectors() {
        use serde_json::{Value, json};
        use std::collections::HashMap;

        let fixture = |name: &str, variable: &str| {
            let path = std::env::var_os(variable)
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../tests/fixtures")
                        .join(name)
                });
            std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let inputs = fixture("level_environment_reads.jsonl", "HORIZON_LEVEL_READ_CASES");
        let expected = fixture(
            "level_environment_reads_expected.jsonl",
            "HORIZON_LEVEL_READ_EXPECTED",
        );
        assert!(inputs.len() >= 476);
        assert_eq!(inputs.len(), expected.len());
        let position =
            |value: &Value| std::array::from_fn::<_, 3, _>(|i| value[i].as_i64().unwrap() as i32);
        with_game(|game| {
            let mut generators = HashMap::new();
            for (input, expected) in inputs.iter().zip(&expected) {
                assert_eq!(input["name"], expected["name"]);
                let dimension = input["dimension"].as_str().unwrap_or("minecraft:overworld");
                let dim = Dim::from_id(dimension);
                if game.dim != dim {
                    game.enter_level(dim).unwrap();
                }
                let kind = input["kind"].as_str().unwrap();
                match kind {
                    "biome" => {
                        game.world.chunks.clear();
                        let ids = ["minecraft:plains", "minecraft:desert", "minecraft:forest"]
                            .map(|name| world_biomes!(game).id(name));
                        for column in input["loaded"].as_array().unwrap() {
                            let (cx, cz) = (
                                column[0].as_i64().unwrap() as i32,
                                column[1].as_i64().unwrap() as i32,
                            );
                            let mut chunk = Chunk::empty(cx, cz);
                            for y in 0..chunk.sections.len() as i32 * 4 {
                                for x in 0..4 {
                                    for z in 0..4 {
                                        let qy = (chunk.min_y() >> 2) + y;
                                        let index =
                                            ((cx * 4 + x) * 31 + qy * 7 + (cz * 4 + z) * 17)
                                                .rem_euclid(3);
                                        chunk.set_biome_cell(x, y, z, ids[index as usize]);
                                    }
                                }
                            }
                            game.world.chunks.insert((cx, cz), Arc::new(chunk));
                        }
                        game.streaming.biome_zoom = horizon_core::biome::BiomeZoom::new(
                            input["zoom_seed"].as_i64().unwrap(),
                        );
                    }
                    "floor" => {
                        game.world.chunks.clear();
                        game.world
                            .chunks
                            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                        for (field, y) in [("here", 100), ("below", 99)] {
                            let state = game
                                .pack
                                .assets
                                .registry
                                .default_state(input[field].as_str().unwrap())
                                .unwrap();
                            game.world.set(8, y, 8, state).unwrap();
                        }
                    }
                    "sky" => {
                        game.world.day_time = input["time"].as_i64().unwrap();
                        let rain = input["rain"].as_f64().unwrap() as f32;
                        let thunder = input["thunder"].as_f64().unwrap() as f32;
                        game.world.weather.rain_level = (rain, rain);
                        game.world.weather.thunder_level = (thunder, thunder);
                    }
                    "search" => {
                        let seed = input["seed"].as_i64().unwrap();
                        let key = (dimension.to_owned(), seed);
                        let generator = generators
                            .entry(key)
                            .or_insert_with(|| terrain_locator(game, seed, dimension));
                        game.end.set_locator(Some(generator.clone()));
                    }
                    "logical_height" => {}
                    other => panic!("unknown fixture {other}"),
                }
                let level = game.level(dimension).unwrap();
                let before = (game.world.chunks.len(), game.streaming.pending());
                let value = match kind {
                    "biome" => json!(level.biome_at(game, position(&input["position"]))),
                    "floor" => json!(level.block_floor_height(game, [8, 100, 8]).map(|height| {
                        if height == f64::NEG_INFINITY {
                            json!("-Infinity")
                        } else {
                            json!(height)
                        }
                    })),
                    "sky" => json!(level.get_sky_darken(game)),
                    "logical_height" => json!(level.logical_height(game)),
                    "search" => {
                        let parameters = BiomeSearch::new(
                            position(&input["position"]),
                            input["radius"].as_i64().unwrap() as i32,
                            input["horizontal"].as_i64().unwrap() as i32,
                            input["vertical"].as_i64().unwrap() as i32,
                        );
                        json!(
                            level
                                .find_closest_biome(
                                    game,
                                    input["selector"].as_str().unwrap(),
                                    parameters
                                )
                                .map(
                                    |found| json!({"biome":found.biome,"position":found.position})
                                )
                        )
                    }
                    _ => unreachable!(),
                };
                assert_eq!(
                    json!({"name":input["name"],"value":value}),
                    *expected,
                    "{}",
                    input["name"]
                );
                assert_eq!(
                    before,
                    (game.world.chunks.len(), game.streaming.pending()),
                    "read queued or loaded a chunk: {}",
                    input["name"]
                );
            }
        });
    }

    #[test]
    fn chunk_sections_with_block_skips_empty_sections_and_returns_none_when_unloaded() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let ore = game
            .pack
            .assets
            .registry
            .default_state("minecraft:diamond_ore")
            .unwrap();
        game.world.set(1, -48, 1, ore).unwrap();
        game.world.set(2, 20, 2, ore).unwrap();

        let level = <dyn mod_api::Host>::level(&game, "minecraft:overworld").unwrap();
        let loaded = level.chunk_ref(&game, [0, 0]).unwrap();
        let unloaded = level.chunk_ref(&game, [5, 5]).unwrap();
        let ore_key = mod_api::__private::block_key("minecraft:diamond_ore").unwrap();
        let gold_key = mod_api::__private::block_key("minecraft:gold_ore").unwrap();

        assert_eq!(
            loaded.sections_with_block(&game, ore_key),
            Some(vec![-3, 1])
        );
        assert_eq!(
            loaded.sections_with_block(&game, gold_key),
            Some(Vec::new())
        );
        assert_eq!(unloaded.sections_with_block(&game, ore_key), None);
    }

    #[test]
    fn level_is_village_reads_occupied_poi_sections_without_loading_chunks() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        for x in 0..=2 {
            for z in 0..=2 {
                game.world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        let registry = &game.pack.assets.registry;
        let air = registry.default_state("minecraft:air").unwrap();
        let foot = registry.default_state("minecraft:white_bed").unwrap();
        let mut head_state = registry.state(foot).unwrap().clone();
        head_state.properties.insert("part".into(), "head".into());
        let head = registry.id(&head_state).unwrap();
        game.world.set(2, 64, 2, foot).unwrap();
        game.world.set(2, 64, 1, head).unwrap();

        let level = <dyn mod_api::Host>::level(&game, "minecraft:overworld").unwrap();
        let chunks_before = (game.world.chunks.len(), game.streaming.pending());

        // An unclaimed bed is not an occupied village POI.
        assert_eq!(level.is_village(&game, [2, 64, 1]), Ok(false));

        // Claim the bed with a living villager.
        let kind = game
            .res
            .mob_types()
            .get("minecraft:villager")
            .unwrap()
            .clone();
        let mut villager = horizon_client::mobs::Mob::new(
            1,
            kind,
            horizon_core::geometry::Vec3::new(3.5, 64.0, 2.5),
            0.0,
        );
        villager.extra.bed = Some([2, 64, 1]);
        game.mobs.push(villager);

        // Same section and neighboring sections (Chebyshev distance <= 1) answer true.
        assert_eq!(level.is_village(&game, [2, 64, 1]), Ok(true));
        assert_eq!(level.is_village(&game, [16, 64, 1]), Ok(true));
        assert_eq!(level.is_village(&game, [16, 80, 16]), Ok(true));
        // Two sections away answers false.
        assert_eq!(level.is_village(&game, [32, 64, 1]), Ok(false));

        // Querying an unloaded chunk or out-of-bounds y returns Unavailable without loading chunks.
        assert_eq!(
            level.is_village(&game, [80, 64, 80]),
            Err(mod_api::LevelReadError::Unavailable)
        );
        assert_eq!(
            level.is_village(&game, [2, 400, 1]),
            Err(mod_api::LevelReadError::Unavailable)
        );
        assert_eq!(
            (game.world.chunks.len(), game.streaming.pending()),
            chunks_before,
            "is_village must not load or queue chunks"
        );

        // Removing the claimed bed head ends the village claim immediately.
        game.world.set(2, 64, 1, air).unwrap();
        assert_eq!(level.is_village(&game, [2, 64, 1]), Ok(false));

        // Stale epoch, unopened dimension, and client execution role return typed errors.
        let stale = LevelRef::new(
            mod_api::WorldEpoch::new(level.epoch().get() + 1),
            mod_api::DimensionKey::OVERWORLD,
        );
        assert_eq!(
            stale.is_village(&game, [2, 64, 1]),
            Err(mod_api::LevelReadError::Stale)
        );
        let unopened = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
        assert_eq!(
            unopened.is_village(&game, [2, 64, 1]),
            Err(mod_api::LevelReadError::Stale)
        );
        game.options.execution_role = crate::game::execution_role::ExecutionRole::Client;
        assert_eq!(
            level.is_village(&game, [2, 64, 1]),
            Err(mod_api::LevelReadError::Unavailable)
        );
    }
}
