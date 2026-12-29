//! The live level as a feature-placement world (`ServerLevel` passed to
//! `Feature.place`): reads and writes go through the behaviour library, so
//! features placed by saplings, fungi and bone meal get vanilla's
//! `Level.setBlock` update semantics for the flags they request.
use super::{LevelAccess, Sim, data::state_flags, flags, update::rel};
use crate::{
    fluid::{FluidKind, FluidState},
    heightmap::HeightmapType,
    registry::BlockStateId,
    worldgen::{
        anchor::WorldGenerationContext,
        biome::BiomeId,
        biome_temperature::BiomeTemperature,
        feature::FeatureWorld,
        live::LiveFeatures,
        mod_features::{FaceSupport, journal},
        placement::{LayerBlock, PlacementContext, PlacementQueryError},
    },
};
use horizon_core::{geometry::Direction, position::BlockPos, random::RandomSource};

pub(crate) struct LevelFeatureWorld<'s, 'a, L: LevelAccess + ?Sized> {
    pub sim: &'s mut Sim<'a, L>,
    pub features: &'s LiveFeatures,
    /// The entities a structure template placed (`add_entity`), for the caller
    /// to spawn.
    pub entities: Vec<horizon_core::nbt::Compound>,
    /// The positions this feature changed, in order, for `structure_grow`.
    pub placed: Vec<[i32; 3]>,
}

fn pos([x, y, z]: [i32; 3]) -> BlockPos {
    BlockPos::new(x, y, z)
}

impl<L: LevelAccess + ?Sized> LevelFeatureWorld<'_, '_, L> {
    fn sea(&self) -> i32 {
        self.sim.level.sea_level()
    }
    fn in_tag(&self, state: BlockStateId, tag: &str) -> bool {
        let name = tag.trim_start_matches('#');
        self.sim
            .b
            .tag(name)
            .is_some_and(|set| set.contains(self.sim.b.block(state)))
    }
}

impl<L: LevelAccess + ?Sized> journal::Sink for LevelFeatureWorld<'_, '_, L> {
    type Error = PlacementQueryError;

    fn stored_column(&self, x: i32, z: i32) -> (i32, i32) {
        let stored = self.sim.ticks.stored(BlockPos::new(x, 0, z));
        (stored.x, stored.z)
    }

    fn target(&mut self, at: [i32; 3]) -> Result<journal::Target, Self::Error> {
        let p = pos(at);
        Ok(
            if self.sim.is_in_valid_bounds(p) && self.sim.level.can_write_mod_feature(p) {
                journal::Target::Live
            } else {
                journal::Target::Refused
            },
        )
    }

    fn commit(&mut self, edits: Vec<journal::Edit>) -> Result<(), Self::Error> {
        // The journal preflighted every write under this level's exclusive borrow.
        // Install all states before calling into any block. Remember the state at each
        // edit, since a later write can replace the owner of an earlier entity payload.
        let mut previous = Vec::with_capacity(edits.len());
        for edit in &edits {
            let old = match *edit {
                journal::Edit::Block(at, state, _) => {
                    let Some(old) = self.sim.level.set_raw(pos(at), state) else {
                        // A level that refused a preflighted position still has no entities
                        // or hooks to undo. Restore even repeated writes in reverse order.
                        for (edit, old) in edits.iter().zip(previous).rev() {
                            if let journal::Edit::Block(at, ..) = *edit {
                                self.sim.level.set_raw(pos(at), old);
                            }
                        }
                        return Err(PlacementQueryError::Failed(format!(
                            "level refused feature write at {at:?}"
                        )));
                    };
                    old
                }
                journal::Edit::BlockEntity(at, _) => self.sim.state(pos(at)),
            };
            previous.push(old);
        }

        // Preserve the lifetime of each entity, including contents removed by a later edit.
        let mut effects = Vec::with_capacity(edits.len());
        for (edit, old) in edits.into_iter().zip(previous) {
            match edit {
                journal::Edit::Block(at, state, flags) => {
                    let p = pos(at);
                    let updates = self.sim.remove_replaced_entity(p, old, state, flags);
                    self.sim.ensure_placed_entity(p, state);
                    self.placed.push(at);
                    effects.push((p, old, state, flags, updates));
                }
                journal::Edit::BlockEntity(at, nbt) => {
                    self.sim.level.load_feature_block_entity(pos(at), old, nbt);
                }
            }
        }

        // A hook can read (or change) any of the other blocks and their entities. Run it
        // once, with the original flags, without replaying writes over those changes.
        for (p, old, state, update_flags, updates) in effects {
            self.sim.level.observe_block_changed(p, old, state);
            if self
                .sim
                .run_placement_hooks(p, old, state, update_flags, updates)
            {
                self.sim
                    .finish_block_change(p, old, state, update_flags, flags::UPDATE_LIMIT);
            }
        }
        Ok(())
    }

    fn opaque(&self, kind: HeightmapType, state: BlockStateId) -> bool {
        let fluid = || self.sim.b.fluid(state).kind() != FluidKind::Empty;
        match kind {
            HeightmapType::WorldSurface | HeightmapType::WorldSurfaceWg => {
                !self.sim.b.is_air(state)
            }
            HeightmapType::OceanFloor | HeightmapType::OceanFloorWg => {
                self.in_tag(state, "minecraft:blocks_motion_in_heightmap")
            }
            HeightmapType::MotionBlocking => {
                fluid() || self.in_tag(state, "minecraft:blocks_motion_in_heightmap")
            }
            HeightmapType::MotionBlockingNoLeaves => {
                fluid() || self.in_tag(state, "minecraft:blocks_motion_in_heightmap_no_leaves")
            }
        }
    }

    fn in_tag(&self, state: BlockStateId, tag: &str) -> Option<bool> {
        Some(self.in_tag(state, tag))
    }

    fn sturdy(
        &mut self,
        _: [i32; 3],
        state: BlockStateId,
        direction: Direction,
        support: FaceSupport,
    ) -> Result<bool, PlacementQueryError> {
        Ok(match support {
            FaceSupport::Full => self.sim.b.is_face_sturdy(state, direction),
            FaceSupport::Center => self.sim.b.is_face_sturdy_center(state, direction),
        })
    }

    fn attaches(
        &mut self,
        _: [i32; 3],
        state: BlockStateId,
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.b.multiface_can_attach(state, direction))
    }
}

impl<L: LevelAccess + ?Sized> FeatureWorld for LevelFeatureWorld<'_, '_, L> {
    type Error = PlacementQueryError;
    fn mod_feature_sink(&mut self) -> Option<&mut dyn journal::Sink<Error = Self::Error>> {
        Some(self)
    }
    fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, Self::Error> {
        Ok(self.sim.state(pos(position)))
    }
    fn set_block(
        &mut self,
        position: [i32; 3],
        state: BlockStateId,
        flags: i32,
    ) -> Result<bool, Self::Error> {
        let changed = self.sim.set_block(pos(position), state, flags);
        if changed {
            self.placed.push(position);
        }
        Ok(changed)
    }
}

impl<L: LevelAccess + ?Sized> PlacementContext for LevelFeatureWorld<'_, '_, L> {
    fn block_registry(&self) -> Option<&crate::registry::BlockRegistry> {
        Some(self.features.block_registry())
    }
    /// `BlockEntity.loadWithComponents` on the block a template just placed.
    fn set_block_entity(
        &mut self,
        position: [i32; 3],
        nbt: horizon_core::nbt::Compound,
    ) -> Result<(), PlacementQueryError> {
        self.sim.level.load_block_entity(pos(position), nbt);
        Ok(())
    }
    fn add_entity(&mut self, nbt: horizon_core::nbt::Compound) -> Result<(), PlacementQueryError> {
        self.entities.push(nbt);
        Ok(())
    }
    /// `StructureTemplate.updateShapeAtEdge` for one face.
    fn update_shape_at_face(
        &mut self,
        position: [i32; 3],
        direction: Direction,
        flags: i32,
    ) -> Result<(), PlacementQueryError> {
        let place = pos(position);
        let neighbour_pos = rel(place, direction);
        let state = self.sim.state(place);
        let neighbour = self.sim.state(neighbour_pos);
        let new_state = self
            .sim
            .update_shape(state, place, direction, neighbour_pos, neighbour);
        if new_state != state {
            self.sim.set_block(place, new_state, flags & !1);
        }
        let new_neighbour = self.sim.update_shape(
            neighbour,
            neighbour_pos,
            direction.opposite(),
            place,
            new_state,
        );
        if new_neighbour != neighbour {
            self.sim.set_block(neighbour_pos, new_neighbour, flags & !1);
        }
        Ok(())
    }
    /// `StructureTemplate.placeInWorld`'s pass over a placed block:
    /// `Block.updateFromNeighbourShapes`, written with `flags` when it
    /// changes, then `ServerLevel.updateNeighborsAt` for the new block.
    fn update_from_neighbour_shapes(
        &mut self,
        position: [i32; 3],
        flags: i32,
    ) -> Result<(), PlacementQueryError> {
        let place = pos(position);
        let state = self.sim.state(place);
        let new_state = self.sim.update_from_neighbour_shapes(state, place);
        if new_state != state {
            self.sim.set_block(place, new_state, flags);
        }
        let block = self.sim.b.block(new_state);
        self.sim.update_neighbors_at(place, block);
        Ok(())
    }
    fn set_section_block(
        &mut self,
        position: [i32; 3],
        state: BlockStateId,
    ) -> Result<(), PlacementQueryError> {
        let at = pos(position);
        let changed = self.sim.state(at) != state;
        self.sim.level.set_raw(at, state);
        if changed {
            self.placed.push(position);
        }
        Ok(())
    }
    /// LevelChunk.setBlockState without neighbour or shape updates.
    fn set_chunk_block(
        &mut self,
        position: [i32; 3],
        state: BlockStateId,
    ) -> Result<(), PlacementQueryError> {
        if self.sim.set_block(pos(position), state, 2 | 16) {
            self.placed.push(position);
        }
        Ok(())
    }
    fn collision_full_block(
        &mut self,
        state: BlockStateId,
        _position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.b.full_collision(state))
    }
    fn world_seed(&mut self) -> Result<i64, PlacementQueryError> {
        Ok(self.sim.level.world_seed())
    }
    fn dimension(&mut self) -> Result<&str, PlacementQueryError> {
        Ok(self.sim.level.level_key().id())
    }
    fn state_collision_empty(
        &mut self,
        state: BlockStateId,
        _position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.b.has_flag(state, state_flags::COLLISION_EMPTY))
    }
    fn can_occlude(&mut self, state: BlockStateId) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.b.has_flag(state, state_flags::CAN_OCCLUDE))
    }
    /// `MonsterRoomFeature.place`: create only the missing live entity;
    /// the feature already chose its type and wrote its spawner block.
    fn configure_spawner(
        &mut self,
        position: [i32; 3],
        entity: &str,
    ) -> Result<(), PlacementQueryError> {
        let at = pos(position);
        if self
            .sim
            .b
            .instance_of(self.sim.state(at), super::classes::Class::Spawner)
        {
            self.sim
                .level
                .create_feature_spawner(at, crate::worldgen::cave::dungeon_spawner_nbt(entity));
        }
        Ok(())
    }
    /// BeehiveDecorator's bees go into the nest's block entity (the tree
    /// checked the nest is there).
    fn store_beehive_occupants(
        &mut self,
        position: [i32; 3],
        ticks_in_hive: &[i32],
    ) -> Result<(), PlacementQueryError> {
        let nbt = crate::worldgen::tree::beehive_occupants(ticks_in_hive);
        self.sim.level.load_block_entity(pos(position), nbt);
        Ok(())
    }
    /// `RandomizableContainer.setBlockEntityLootTable`: a randomizable
    /// container at `position` takes the table and a seed from `random`
    /// (`setLootTable(table, random.nextLong())`); any other block draws nothing.
    fn set_block_entity_loot_table(
        &mut self,
        position: [i32; 3],
        table: &str,
        random: &mut impl RandomSource,
    ) -> Result<(), PlacementQueryError> {
        let at = pos(position);
        let name = self.sim.b.table.name(self.sim.state(at));
        if let Some(nbt) =
            crate::worldgen::generator_decoration::loot_table_nbt_for(name, table, random)
        {
            self.sim.level.load_block_entity(at, nbt);
        }
        Ok(())
    }
    /// `SpikeFeature.placeSpike`: `level.addFreshEntity(endCrystal)`. The
    /// crystal goes to the caller with the template entities, to spawn.
    fn spawn_end_crystal(
        &mut self,
        position: [f64; 3],
        yaw: f32,
        beam_target: Option<[i32; 3]>,
        invulnerable: bool,
    ) -> Result<(), PlacementQueryError> {
        self.entities
            .push(crate::worldgen::generator_decoration::end_crystal_nbt(
                position,
                yaw,
                beam_target,
                invulnerable,
            ));
        Ok(())
    }
    /// `EndGatewayFeature.place`: `getBlockEntity(pos) instanceof
    /// TheEndGatewayBlockEntity` → `setExitPosition(exit, exact)`.
    fn configure_end_gateway(
        &mut self,
        position: [i32; 3],
        exit: [i32; 3],
        exact: bool,
    ) -> Result<(), PlacementQueryError> {
        let at = pos(position);
        if self.sim.b.table.name(self.sim.state(at)) == "minecraft:end_gateway" {
            let nbt = crate::worldgen::generator_decoration::end_gateway_exit_nbt(exit, exact);
            self.sim.level.load_block_entity(at, nbt);
        }
        Ok(())
    }
    /// `Biome.shouldFreeze(level, pos, requireEdge)` on the live level.
    fn biome_should_freeze(
        &mut self,
        biome: BiomeId,
        position: [i32; 3],
        require_edge: bool,
    ) -> Result<bool, PlacementQueryError> {
        let features = self.features;
        let weather = features
            .biome_weather()
            .ok_or(PlacementQueryError::Unavailable)?;
        let settings = features
            .biome_temperature(biome)
            .ok_or(PlacementQueryError::Unavailable)?;
        let snow_start_offset = self.sim.level.tectonic_snow_start_offset();
        if crate::worldgen::generator_decoration::cannot_freeze_fast_with_snow_start_offset(
            settings,
            position[1],
            self.sea(),
            snow_start_offset,
        ) {
            return Ok(false);
        }
        let mut temperature = BiomeTemperature::with_snow_start_offset(settings, snow_start_offset);
        weather.should_freeze(self, &mut temperature, position, require_edge)
    }
    /// `Biome.shouldSnow(level, pos)` on the live level.
    fn biome_should_snow(
        &mut self,
        biome: BiomeId,
        position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        let features = self.features;
        let weather = features
            .biome_weather()
            .ok_or(PlacementQueryError::Unavailable)?;
        let settings = features
            .biome_temperature(biome)
            .ok_or(PlacementQueryError::Unavailable)?;
        let snow_start_offset = self.sim.level.tectonic_snow_start_offset();
        if crate::worldgen::generator_decoration::cannot_snow_fast_with_snow_start_offset(
            settings,
            position[1],
            self.sea(),
            snow_start_offset,
        ) {
            return Ok(false);
        }
        let mut temperature = BiomeTemperature::with_snow_start_offset(settings, snow_start_offset);
        weather.should_snow(self, &mut temperature, position)
    }
    fn block_brightness(&mut self, position: [i32; 3]) -> Result<i32, PlacementQueryError> {
        Ok(self.sim.level.block_light(pos(position)))
    }
    fn fluid_state(&mut self, position: [i32; 3]) -> Result<FluidState, PlacementQueryError> {
        Ok(self.sim.fluid_at(pos(position)))
    }
    fn destroy_block_without_entity(
        &mut self,
        position: [i32; 3],
        drop_resources: bool,
    ) -> Result<bool, PlacementQueryError> {
        Ok(self
            .sim
            .destroy_block(pos(position), drop_resources, super::flags::UPDATE_LIMIT))
    }
    fn sea_level(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.sea())
    }
    fn schedule_fluid_tick(
        &mut self,
        position: [i32; 3],
        fluid: FluidKind,
        delay: i32,
    ) -> Result<(), PlacementQueryError> {
        self.sim.schedule_fluid_tick(pos(position), fluid, delay);
        Ok(())
    }
    /// Live chunks are already post-processed.
    fn mark_postprocessing(&mut self, _position: [i32; 3]) -> Result<(), PlacementQueryError> {
        Ok(())
    }
    fn water_at(&mut self, position: [i32; 3]) -> Result<bool, PlacementQueryError> {
        let kind = self.sim.fluid_at(pos(position)).kind();
        Ok(self.sim.b.is_water_fluid(kind))
    }
    fn attachment_at(
        &mut self,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        let neighbour = self.sim.state(rel(pos(position), direction));
        Ok(self.sim.b.multiface_can_attach(neighbour, direction))
    }
    fn next_world_boolean(&mut self) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.random().next_boolean())
    }
    fn next_world_float(&mut self) -> Result<f32, PlacementQueryError> {
        Ok(self.sim.random().next_float())
    }
    fn next_world_int(&mut self, bound: i32) -> Result<i32, PlacementQueryError> {
        self.sim
            .random()
            .next_int_bound(bound)
            .map_err(|e| PlacementQueryError::Failed(e.to_string()))
    }
    fn schedule_block_tick(
        &mut self,
        position: [i32; 3],
        block: BlockStateId,
        delay: i32,
    ) -> Result<(), PlacementQueryError> {
        let block = self.sim.b.block(block);
        self.sim.schedule_tick(pos(position), block, delay);
        Ok(())
    }
    fn block_survives(
        &mut self,
        state: BlockStateId,
        position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.can_survive(state, pos(position)))
    }
    fn state_face_sturdy(
        &mut self,
        state: BlockStateId,
        _position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        Ok(self.sim.b.is_face_sturdy(state, direction))
    }
    fn face_sturdy(
        &mut self,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.sim.state(pos(position));
        Ok(self.sim.b.is_face_sturdy(state, direction))
    }
    fn center_sturdy(
        &mut self,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.sim.state(pos(position));
        Ok(self.sim.b.is_face_sturdy_center(state, direction))
    }
    fn unobstructed_block(&mut self, position: [i32; 3]) -> Result<bool, PlacementQueryError> {
        let stone = self.sim.b.default_of(self.sim.b.named.stone);
        Ok(self.sim.level.is_unobstructed(pos(position), stone))
    }
    fn biome_identity(&mut self, position: [i32; 3]) -> Result<BiomeId, PlacementQueryError> {
        self.sim
            .level
            .biome_name(pos(position))
            .and_then(|name| self.features.biome_id(name))
            .ok_or(PlacementQueryError::Unavailable)
    }
    fn biome_name(&self, biome: BiomeId) -> Option<&str> {
        self.features.biome_name(biome)
    }
    fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, PlacementQueryError> {
        Ok(self.sim.state(pos(position)))
    }
    fn block_matches_tag(
        &mut self,
        position: [i32; 3],
        tag: &str,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.sim.state(pos(position));
        Ok(self.in_tag(state, tag))
    }
    fn max_y(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.sim.level.max_y() - 1)
    }
    fn layer_block(&mut self, position: [i32; 3]) -> Result<LayerBlock, PlacementQueryError> {
        let state = self.sim.state(pos(position));
        let b = self.sim.b;
        let block = b.block(state);
        Ok(
            if b.is_air(state) || block == b.named.water || block == b.named.lava {
                LayerBlock::Empty
            } else if b.table.name(state) == "minecraft:bedrock" {
                LayerBlock::Bedrock
            } else {
                LayerBlock::Ground
            },
        )
    }
    fn generation(&self) -> WorldGenerationContext {
        let min_y = self.sim.level.min_y();
        WorldGenerationContext::new(min_y, self.sim.level.max_y() - min_y, self.sea())
    }
    fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.sim.level.min_y())
    }
    /// `Level.getHeight(type, x, z)`: one above the highest matching block;
    /// outside ±30000000 it is the sea level + 1 instead of a scan.
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Result<i32, PlacementQueryError> {
        if !(x >= -30000000 && z >= -30000000 && x < 30000000 && z < 30000000) {
            return Ok(self.sea() + 1);
        }
        let (min, max) = (self.sim.level.min_y(), self.sim.level.max_y());
        for y in (min..max).rev() {
            let state = self.sim.state(BlockPos::new(x, y, z));
            if journal::Sink::opaque(self, kind, state) {
                return Ok(y + 1);
            }
        }
        Ok(min)
    }
}

#[cfg(test)]
mod dungeon_spawner_default_tests {
    use super::*;
    use horizon_core::random::LegacyRandom;
    struct Unbound {
        random: LegacyRandom,
        loads: usize,
    }
    impl crate::level::BlockEntityNeighbors for Unbound {}
    impl LevelAccess for Unbound {
        fn block_state(&self, _: BlockPos) -> BlockStateId {
            BlockStateId(0)
        }
        fn set_raw(&mut self, _: BlockPos, _: BlockStateId) -> Option<BlockStateId> {
            panic!("default callback must not write")
        }
        fn is_loaded(&self, _: BlockPos) -> bool {
            true
        }
        fn random(&mut self) -> &mut LegacyRandom {
            &mut self.random
        }
        fn game_time(&self) -> i64 {
            0
        }
        fn load_block_entity(&mut self, _: BlockPos, _: horizon_core::nbt::Compound) {
            self.loads += 1;
        }
    }
    #[test]
    fn unbound_level_keeps_the_optional_creation_callback_noop() {
        let mut level = Unbound {
            random: LegacyRandom::new(173),
            loads: 0,
        };
        let before = level.random.clone().next_long();
        level.create_feature_spawner(
            BlockPos::new(1, 2, 3),
            crate::worldgen::cave::dungeon_spawner_nbt("minecraft:zombie"),
        );
        assert_eq!(level.loads, 0);
        assert_eq!(level.random.next_long(), before);
    }
}

#[cfg(test)]
mod level_feature_world_tests {
    use super::*;
    use crate::{
        level::{
            Ticks,
            tests::{TestLevel, fixture},
        },
        worldgen::{generator::GeneratorData, live::LiveFeatures},
    };
    use horizon_core::random::LegacyRandom;

    /// A test level with explicit weather settings, independent of process-wide
    /// level registrations other tests may change.
    const SEA_LEVEL: i32 = 17;

    struct FixedSeaLevel<'a> {
        inner: &'a mut TestLevel,
        sea_level: i32,
        snow_start_offset: Option<i32>,
    }
    impl crate::level::BlockEntityNeighbors for FixedSeaLevel<'_> {}
    impl LevelAccess for FixedSeaLevel<'_> {
        fn sea_level(&self) -> i32 {
            self.sea_level
        }
        fn tectonic_snow_start_offset(&self) -> Option<i32> {
            self.snow_start_offset
        }
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.inner.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.inner.set_raw(pos, state)
        }
        fn is_loaded(&self, pos: BlockPos) -> bool {
            self.inner.is_loaded(pos)
        }
        fn random(&mut self) -> &mut LegacyRandom {
            self.inner.random()
        }
        fn game_time(&self) -> i64 {
            self.inner.game_time()
        }
    }

    /// `Level.getHeight`: inside -30000000 <= x,z < 30000000 the column is
    /// scanned (height of an all-air column is the minimum Y, -64); outside
    /// it the answer is the sea level + 1, for every heightmap type.
    /// Needs the prepared resources, like the other level tests.
    #[test]
    #[ignore = "daily"]
    fn height_outside_the_world_edge_is_sea_level_plus_one() {
        let f = fixture();
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let data = GeneratorData::load(&root.join("worldgen"), &f.registry).expect("worldgen data");
        let features = LiveFeatures::new(&data)
            .expect("features")
            .expect("feature bundle");
        let mut level = TestLevel::new(&f.behaviours);
        let mut ticks = Ticks::new(0);
        let mut wrapper = FixedSeaLevel {
            inner: &mut level,
            sea_level: SEA_LEVEL,
            snow_start_offset: None,
        };
        let mut sim = f.behaviours.sim(&mut wrapper, &mut ticks);
        let mut world = LevelFeatureWorld {
            sim: &mut sim,
            features: &features,
            entities: Vec::new(),
            placed: Vec::new(),
        };
        for kind in [
            HeightmapType::WorldSurface,
            HeightmapType::OceanFloor,
            HeightmapType::MotionBlocking,
            HeightmapType::MotionBlockingNoLeaves,
        ] {
            for (x, z) in [
                (30_000_000, 0),
                (0, 30_000_000),
                (30_000_000, 30_000_000),
                (-30_000_001, 0),
                (0, -30_000_001),
            ] {
                assert_eq!(
                    world.height(kind, x, z).expect("height"),
                    SEA_LEVEL + 1,
                    "{kind:?} at ({x}, {z})"
                );
            }
        }
        for (x, z) in [(-30_000_000, -30_000_000), (29_999_999, 29_999_999), (0, 0)] {
            assert_eq!(
                world
                    .height(HeightmapType::WorldSurface, x, z)
                    .expect("height"),
                -64,
                "all-air column at ({x}, {z}) scans to the minimum Y"
            );
        }
    }

    fn live_feature_should_snow(
        f: &crate::level::tests::Fixture,
        features: &LiveFeatures,
        biome: BiomeId,
        snow_start_offset: Option<i32>,
    ) -> bool {
        let mut level = TestLevel::new(&f.behaviours);
        let stone = f
            .registry
            .default_state("minecraft:stone")
            .expect("stone state");
        level.set_raw(BlockPos::new(0, 129, 0), stone);
        let mut ticks = Ticks::new(0);
        let mut wrapper = FixedSeaLevel {
            inner: &mut level,
            sea_level: 63,
            snow_start_offset,
        };
        let mut sim = f.behaviours.sim(&mut wrapper, &mut ticks);
        let mut world = LevelFeatureWorld {
            sim: &mut sim,
            features,
            entities: Vec::new(),
            placed: Vec::new(),
        };
        world
            .biome_should_snow(biome, [0, 130, 0])
            .expect("live snow query")
    }

    fn live_feature_should_freeze(
        f: &crate::level::tests::Fixture,
        features: &LiveFeatures,
        biome: BiomeId,
        snow_start_offset: Option<i32>,
    ) -> bool {
        let mut level = TestLevel::new(&f.behaviours);
        let water = f
            .registry
            .default_state("minecraft:water")
            .expect("water state");
        level.set_raw(BlockPos::new(0, 130, 0), water);
        let mut ticks = Ticks::new(0);
        let mut wrapper = FixedSeaLevel {
            inner: &mut level,
            sea_level: 63,
            snow_start_offset,
        };
        let mut sim = f.behaviours.sim(&mut wrapper, &mut ticks);
        let mut world = LevelFeatureWorld {
            sim: &mut sim,
            features,
            entities: Vec::new(),
            placed: Vec::new(),
        };
        world
            .biome_should_freeze(biome, [0, 130, 0], false)
            .expect("live freeze query")
    }

    /// Exercises the live placement queries with a Tectonic offset. The
    /// windswept hills biome is cold enough for snow and ice at Y=130 under
    /// vanilla's sea-level cooling, while Tectonic's offset keeps it rainy.
    #[test]
    #[ignore = "daily"]
    fn live_feature_snow_and_freeze_use_the_level_snow_start_offset() {
        let f = fixture();
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let data = GeneratorData::load(&root.join("worldgen"), &f.registry).expect("worldgen data");
        let features = LiveFeatures::new(&data)
            .expect("features")
            .expect("feature bundle");
        let biome_index = data
            .biome_names()
            .iter()
            .position(|name| name.as_ref() == "minecraft:windswept_hills")
            .expect("windswept hills biome");
        let biome = BiomeId(biome_index as u32);
        let settings = features
            .biome_temperature(biome)
            .expect("windswept hills temperature");
        assert_eq!(settings.base_temperature, 0.2);
        assert_eq!(
            settings.modifier,
            crate::worldgen::biome_temperature::TemperatureModifier::None
        );
        assert!(settings.has_precipitation);

        assert!(live_feature_should_snow(f, &features, biome, None));
        assert!(!live_feature_should_snow(f, &features, biome, Some(128)));
        assert!(live_feature_should_freeze(f, &features, biome, None));
        assert!(!live_feature_should_freeze(f, &features, biome, Some(128)));
    }
}
