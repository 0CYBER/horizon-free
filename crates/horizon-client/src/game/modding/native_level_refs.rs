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
}

impl Game<'_> {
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
}

include!("native_level_refs/block_and_world_ops.rs");

/// `Level.isInWorldBoundsHorizontal`: x and z inside the 30,000,000-block limit.
fn horizontal_in_bounds(pos: [i32; 3]) -> bool {
    (-30_000_000..30_000_000).contains(&pos[0]) && (-30_000_000..30_000_000).contains(&pos[2])
}

#[cfg(test)]
#[path = "native_level_refs/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "native_level_refs/environment_read_tests.rs"]
mod environment_read_tests;
