impl Game<'_> {
    /// What the block at `pos` would drop (`Block.getDrops`) with `tool` and `entity` as the
    /// breaker, without breaking it: the level's `block_drops_of`, which draws from the random
    /// as vanilla's roll does. None for a refused write, a stale or parked handle, a client, an
    /// unloaded or out-of-height position, and an `entity` that names nothing.
    pub(super) fn level_block_drops(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        tool: Option<&ItemStack>,
        entity: Option<EntityRef>,
    ) -> Option<Vec<ItemStack>> {
        if self.entity_ids_exhausted() {
            return None;
        }
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return None;
        }
        if let Some(entity) = entity {
            self.native_entity_target(entity)?;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let mut drops =
            self.with_level(|_, level, _| level.block_drops_of(at, state, tool, entity));
        self.search_drop_maps(&mut drops, Some(pos.map(|v| f64::from(v) + 0.5)), false);
        Some(drops)
    }
    /// One roll of the world's loot table `table` (`LootTable.getRandomItems`) with `origin` as
    /// ORIGIN, `tool` as TOOL and `entity` as THIS_ENTITY when given: the context
    /// `/loot … fish <table> <pos> <tool>` gives. It draws from the table's random sequence,
    /// else the level random, and the stacks come split to their stack sizes. None for a
    /// missing table, a stale handle or one of a parked level, a client, and an `entity` that
    /// names nothing.
    pub(super) fn level_roll_loot(
        &mut self,
        level: LevelRef,
        table: &str,
        origin: [f64; 3],
        tool: Option<&ItemStack>,
        entity: Option<EntityRef>,
    ) -> Option<Vec<ItemStack>> {
        if !self.is_logical_server()
            || !self.level_handle_current(level)
            || self.dim.key() != level.dimension()
            || !world_items!(self).has_loot_table(table)
        {
            return None;
        }
        if let Some(entity) = entity {
            self.native_entity_target(entity)?;
        }
        let place = self.loot_place_at(origin, None);
        let mut drops = horizon_world::loot::with_native_loot_place(place, || {
            let this_entity = entity.is_some();
            match world_items!(self).loot_sequence(table) {
                Some(sequence) => {
                    let random = self.rand_sequences.get(&sequence, self.level.seed);
                    world_items!(self).roll_loot_table(table, tool, this_entity, random)
                }
                None => world_items!(self).roll_loot_table(
                    table,
                    tool,
                    this_entity,
                    &mut self.world.random,
                ),
            }
        })?;
        self.search_drop_maps(&mut drops, Some(origin), false);
        Some(drops)
    }
    /// Set a block through Level.setBlock. Typed errors distinguish stale/unavailable
    /// levels; Ok(false) preserves vanilla's position/no-change refusal.
    pub(super) fn level_set_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
        flags: BlockUpdateFlags,
    ) -> Result<bool, mod_api::LevelWriteError> {
        if !self.native_level_write_position(level, pos)? {
            return Ok(false);
        }
        use horizon_client::block_entity_types::{WATER_CAULDRON, type_for};
        if self.transaction_open_here() && type_for(WATER_CAULDRON).is_some() {
            let old = self.world.block(pos[0], pos[1], pos[2]);
            let facts = self.res.facts();
            let was = facts.get(old).name.as_ref();
            let now = facts.get(state).name.as_ref();
            if was == WATER_CAULDRON || (was == "minecraft:cauldron" && now == WATER_CAULDRON) {
                if self.world_debug {
                    return Ok(false);
                }
                return Ok(
                    old != state && self.journal_set_block_with_flags(pos, state, flags.bits())
                );
            }
        }
        Ok(self.native_set_block(level.dimension_id(), pos, state, flags.bits()))
    }
    /// Run `Block.setPlacedBy` for the block already standing at `pos`, with no placer and an
    /// optional read-only `stack`: vanilla's `setPlacedBy` work, then `BlockPart::set_placed_by`.
    /// Does not notify `ItemPart::on_block_placed_by`.
    pub(super) fn level_set_placed_by(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        stack: Option<&ItemStack>,
    ) -> bool {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return false;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| b.set_placed_by_state(level, ticks, at, state));
        // `set_placed_by_state` skips the dried ghast (its place sound is the
        // caller's in a real placement); nothing has played it here.
        if self.res.facts().get(state).has_class("DriedGhastBlock") {
            let sound = if self.block_state_property(state, "waterlogged") == Some("true") {
                "minecraft:block.dried_ghast.place_in_water"
            } else {
                "minecraft:block.dried_ghast.place"
            };
            self.level_events
                .push(horizon_world::level::LevelEvent::Sound {
                    pos: at,
                    sound: sound.into(),
                    volume: 1.0,
                    pitch: 1.0,
                });
        }
        if matches!(
            self.world.block_entities.get(&(pos[0], pos[1], pos[2])),
            Some(horizon_client::containers::BlockEntity::CommandBlock(_))
        ) {
            let data = stack.is_some_and(|s| {
                s.data().is_some_and(|d| {
                    d.other(horizon_client::block_entity_item::BLOCK_ENTITY_DATA)
                        .is_some()
                })
            });
            self.command_block_placed((pos[0], pos[1], pos[2]), !data);
        }
        if let Some(stack) = stack
            && matches!(
                self.world.block_entities.get(&(pos[0], pos[1], pos[2])),
                Some(horizon_client::containers::BlockEntity::Jukebox(_))
            )
        {
            self.jukebox_placed(pos, stack);
        }
        self.block_set_placed_by(level, at, None, stack);
        let _ = self.process_level_events();
        true
    }
    /// Remove a block in place (`Level.removeBlock`), preserving its fluid.
    pub(super) fn level_remove_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        moved: bool,
    ) -> bool {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return false;
        }
        let changed =
            horizon_world::level::change_cause::scope(super::block_change_cause::mod_cause, || {
                self.with_level(|_, level, ticks| level.remove_block_write(ticks, pos, moved))
            });
        let _ = self.process_level_events();
        changed
    }
    /// Tell the neighbours of `pos` that a block changed there, as vanilla's own writes do:
    /// `Neighbours` (`Level.updateNeighborsAt`: a lever's or a button's own block, and the one
    /// it is attached to, when the signal it gives changes), `NeighboursExcept(direction)`
    /// (`updateNeighborsAtExceptFromFacing`: a diode's front) or `OutputSignal`
    /// (`updateNeighbourForOutputSignal`: the comparators beside it, when its comparator output
    /// changes without its state changing). `source` is the state whose block vanilla passes as
    /// the one that changed. False, with nothing done, off the level in place, for a position
    /// that isn't loaded, or for a `source` that is no block state.
    pub(super) fn level_update_neighbors(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        source: BlockStateId,
        update: NeighbourUpdate,
    ) -> Result<bool, mod_api::LevelWriteError> {
        if !self.native_level_write_position(level, pos)? {
            return Ok(false);
        }
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| {
            b.neighbour_update(level, ticks, at, b.block(source), update)
        });
        let _ = self.process_level_events();
        Ok(true)
    }
    /// Tell the block at `pos` that `source`'s block beside it changed (`Level.neighborChanged`),
    /// as a diode tells the block in front of it before updating that block's neighbours. False,
    /// with nothing done, as for `update_neighbors`: off the level in place, for a position that
    /// isn't loaded, or for a `source` that is no block state.
    pub(super) fn level_neighbor_changed(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        source: BlockStateId,
    ) -> Result<bool, mod_api::LevelWriteError> {
        if !self.native_level_write_position(level, pos)? {
            return Ok(false);
        }
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| b.neighbor_changed_at(level, ticks, at, b.block(source)));
        let _ = self.process_level_events();
        Ok(true)
    }
    /// `level_update_shape`: the state `BlockState.updateShape` gives the block at `pos` for a
    /// neighbour in `direction` that became `neighbour`. Writes nothing; ticks it asks for queue.
    /// None off the level in place, for a position that isn't loaded and for a `neighbour` that is
    /// no block state.
    pub(super) fn level_update_shape(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        direction: horizon_core::geometry::Direction,
        neighbour: BlockStateId,
    ) -> Option<BlockStateId> {
        if !self.native_level_write_allowed(level, pos)
            || self.dim.key() != level.dimension()
            || self.pack.assets.registry.state(neighbour).is_none()
        {
            return None;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let [dx, dy, dz] = direction.normal();
        let beside = at.offset(dx, dy, dz);
        let shaped = self.with_level(|b, level, ticks| {
            b.update_shape(level, ticks, state, at, direction, beside, neighbour)
        });
        let _ = self.process_level_events();
        Some(shaped)
    }
    /// `level_update_from_neighbour_shapes`: the state `Block.updateFromNeighbourShapes` gives the
    /// block at `pos`. Writes nothing. None as for `level_update_shape`.
    pub(super) fn level_update_from_neighbour_shapes(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<BlockStateId> {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return None;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let shaped = self
            .with_level(|b, level, ticks| b.update_from_neighbour_shapes(level, ticks, at, state));
        let _ = self.process_level_events();
        Some(shaped)
    }
    /// `level_update_from_neighbour_shapes_typed`: the state `Block.updateFromNeighbourShapes`
    /// gives `state` at `pos`. Writes nothing; ticks neighbour shapes ask for are queued.
    pub(super) fn level_update_from_neighbour_shapes_typed(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Result<BlockStateId, mod_api::LevelWriteError> {
        if !self.native_level_write_position(level, pos)? {
            return Ok(state);
        }
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let shaped = self
            .with_level(|b, level, ticks| b.update_from_neighbour_shapes(level, ticks, at, state));
        let _ = self.process_level_events();
        Ok(shaped)
    }
    /// Destroy a block in the level in place (`Level.destroyBlock`), optionally dropping
    /// resources with `tool` (None is an empty hand). With `collect`, return the dropped
    /// stacks without spawning their item entities; otherwise return an empty list after
    /// spawning them. The one level drop path runs loot, block-drop hooks and experience
    /// once, in vanilla's random order. `drop` false suppresses resources entirely.
    /// None means nothing broke: air, a refused write, a stale handle, a client, an
    /// unloaded/out-of-height position, or a parked level.
    pub(super) fn level_destroy_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        drop: bool,
        tool: Option<&ItemStack>,
        collect: bool,
    ) -> Option<Vec<ItemStack>> {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return None;
        }
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let (changed, mut drops) = self.with_level(|b, level, ticks| {
            level.drop_tool = Some(((pos[0], pos[1], pos[2]), tool.cloned()));
            level.drop_into = collect.then(Vec::new);
            let changed = b.destroy_block(level, ticks, at, drop);
            (changed, level.drop_into.take().unwrap_or_default())
        });
        self.search_drop_maps(&mut drops, Some(pos.map(|v| f64::from(v) + 0.5)), false);
        let _ = self.process_level_events();
        if changed && collect && self.provenance_on() {
            use horizon_core::provenance::{Actor, MintSource};
            self.provenance_minted(&mut drops, MintSource::BlockBreak, Actor::Server, pos);
        }
        changed.then_some(drops)
    }
    /// `level_destroy_block` with `breaker` as the breaking entity
    /// (`Level.destroyBlock(pos, dropResources, entity)`), attributed on `block_drops`,
    /// the enchanted block loot roll and the `minecraft:block_destroy` game event.
    pub(super) fn level_destroy_block_with_entity(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        drop: bool,
        breaker: Option<EntityRef>,
        tool: Option<&ItemStack>,
        collect: bool,
    ) -> Option<Vec<ItemStack>> {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return None;
        }
        let breaker_target = match breaker {
            Some(entity) => {
                let target = self.native_entity_target(entity)?;
                if self.target_level(target).key() != level.dimension() {
                    return None;
                }
                Some(target)
            }
            None => None,
        };
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let (changed, mut drops) = self.with_level(|b, level, ticks| {
            level.drop_tool = Some(((pos[0], pos[1], pos[2]), tool.cloned()));
            level.drop_entity = breaker;
            level.drop_breaker_at = breaker.map(|_| at);
            level.drop_into = collect.then(Vec::new);
            let changed = b.destroy_block_with_entity(level, ticks, at, drop, breaker.is_some());
            (changed, level.drop_into.take().unwrap_or_default())
        });
        self.search_drop_maps(&mut drops, Some(pos.map(|v| f64::from(v) + 0.5)), false);
        // The primary `block_destroy` event is posted when the queued level events
        // process, with this breaker as its source; the neighbour events the break
        // cascades post sourceless from inside the update, as in vanilla.
        match breaker_target {
            Some(Target::Guest(conn)) if self.lan_acting != Some(conn) => {
                let processed = self.as_guest(conn, |g| {
                    g.with_sculk_actor(Some(horizon_client_core::who::EventSource::Player), |g| {
                        let _ = g.process_level_events();
                    });
                });
                if processed.is_none() {
                    // The guest scope refused: the events still post as the guest's.
                    self.with_sculk_actor(
                        Some(horizon_client_core::who::EventSource::Player),
                        |g| {
                            let _ = g.process_level_events();
                        },
                    );
                }
            }
            other => {
                let actor = match other {
                    Some(Target::Player | Target::Guest(_)) => {
                        Some(horizon_client_core::who::EventSource::Player)
                    }
                    Some(Target::Mob(id)) => Some(horizon_client_core::who::EventSource::Mob(id)),
                    Some(
                        Target::Item(id)
                        | Target::Orb(id)
                        | Target::Projectile(id)
                        | Target::Stand(id)
                        | Target::Frame(id)
                        | Target::Painting(id)
                        | Target::Boat(id)
                        | Target::Cart(id)
                        | Target::Other(id)
                        | Target::Fangs(id)
                        | Target::Crystal(id)
                        | Target::Dragon(id)
                        | Target::DragonPart(id)
                        | Target::Tnt(id)
                        | Target::Cushion(id)
                        | Target::Falling(id)
                        | Target::Rocket(id)
                        | Target::Trident(id)
                        | Target::Spawner(id)
                        | Target::Cloud(id)
                        | Target::General(id)
                        | Target::Hook(id)
                        | Target::Knot(id),
                    ) => Some(horizon_client_core::who::EventSource::Entity(id)),
                    None => None,
                };
                self.with_sculk_actor(actor, |g| {
                    let _ = g.process_level_events();
                });
            }
        }
        if changed && collect && self.provenance_on() {
            use horizon_core::provenance::{Actor, MintSource};
            self.provenance_minted(&mut drops, MintSource::BlockBreak, Actor::Server, pos);
        }
        changed.then_some(drops)
    }

    /// Send `ServerLevel.destroyBlockProgress` in this level: stages 0..9 show a crack,
    /// any other stage removes it. A machine uses a stable negative breaker id.
    pub(super) fn level_set_break_progress(
        &mut self,
        level: LevelRef,
        breaker: i32,
        pos: [i32; 3],
        progress: i32,
    ) -> bool {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return false;
        }
        self.after_commit(After::BreakProgress(breaker, pos, progress));
        true
    }
    /// `Level.sendBlockUpdated`: queue the block at `pos` to be sent to the clients again.
    pub(super) fn level_send_block_updated(&mut self, level: LevelRef, pos: [i32; 3]) -> bool {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return false;
        }
        self.notify_block_clients((pos[0], pos[1], pos[2]));
        true
    }
    /// `LevelRenderer.destroyBlockProgress` for this client's own view only.
    pub(super) fn level_set_client_break_progress(
        &mut self,
        level: LevelRef,
        breaker: i32,
        pos: [i32; 3],
        progress: i32,
    ) -> bool {
        if self.is_logical_server() || self.native_level_read_world(level).is_none() {
            return false;
        }
        self.destroy_block_progress(breaker, pos, progress);
        true
    }
    /// `ItemStack.getDestroySpeed` of `tool` on the block at `pos`.
    pub(super) fn level_block_break_speed(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        tool: Option<&ItemStack>,
    ) -> Option<f32> {
        let world = self.native_level_read_world(level)?;
        if !world.loaded(pos[0], pos[2]) || !world.shape.contains_y(pos[1]) {
            return None;
        }
        let state = world.block(pos[0], pos[1], pos[2]);
        let name = &self.res.facts().get(state).name;
        Some(self.items().mining_speed(tool, name))
    }
    /// Place the configured feature `feature` at `pos` as `/place feature` does (Paper's
    /// `World#generateTree`). Refusals are checked in order and named by [`FeatureRefusal`]; an
    /// unloaded, out-of-world or locked position places nothing and is `Ok(false)`.
    pub(super) fn level_generate_tree(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        feature: &str,
    ) -> Result<bool, mod_api::FeatureRefusal> {
        use mod_api::FeatureRefusal;
        if !self.is_logical_server() {
            return Err(FeatureRefusal::Client);
        }
        if !self.level_handle_current(level) {
            return Err(FeatureRefusal::Stale);
        }
        if self.dim.key() != level.dimension() {
            return Err(FeatureRefusal::NotInPlace);
        }
        if !self.native_level_write_allowed(level, pos) {
            return Ok(false);
        }
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let (placed, entities) = self
            .with_level(|b, level, ticks| b.place_feature(level, ticks, feature, at))
            .ok_or(FeatureRefusal::UnknownFeature)?;
        for entity in entities {
            self.spawn_entity_from_nbt(horizon_core::nbt::Tag::Compound(entity));
        }
        let _ = self.process_level_events();
        Ok(placed)
    }
    /// Place the registry structure `structure` with its start in the chunk of `pos`, as
    /// `/place structure` does. Refusals are checked in order and named by [`StructureRefusal`];
    /// an unloaded, out-of-world or locked position, a structure with no start there and a piece
    /// that failed are `Ok(false)`.
    pub(super) fn level_generate_structure(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        structure: &str,
    ) -> Result<bool, mod_api::StructureRefusal> {
        use mod_api::StructureRefusal;
        if !self.is_logical_server() {
            return Err(StructureRefusal::Client);
        }
        if !self.level_handle_current(level) {
            return Err(StructureRefusal::Stale);
        }
        if self.dim.key() != level.dimension() {
            return Err(StructureRefusal::NotInPlace);
        }
        if !self.native_level_write_allowed(level, pos) {
            return Ok(false);
        }
        self.place_structure_for_mod(structure, pos)
            .ok_or(StructureRefusal::UnknownStructure)
    }
    /// Apply bone meal to the block at `pos` as a dispenser does (`BoneMealItem.growCrop`, then
    /// `growWaterPlant`): the mods' `bonemeal` hook first, level event 1505 when something grew.
    /// False for a refused write, a stale or parked handle, a client, and a block that did not
    /// grow.
    pub(super) fn level_bone_meal(&mut self, level: LevelRef, pos: [i32; 3]) -> bool {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return false;
        }
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let mut stack = horizon_client::items::ItemStack::new("minecraft:bone_meal", 1);
        let ask = self.bonemeal(at, false, &mut stack);
        let grown = self.with_level(|b, level, ticks| {
            ask.crop
                .unwrap_or_else(|| b.grow_crop(level, ticks, at, ask.check))
                || b.grow_water_plant(level, ticks, at, None)
        });
        if grown {
            self.level_events
                .push(horizon_world::level::LevelEvent::LevelEvent {
                    id: 1505,
                    pos: at,
                    data: 15,
                    source: None,
                });
        }
        let _ = self.process_level_events();
        grown
    }
    /// One of the biome's bone meal features placed at the air block `pos` (the flower branch
    /// of `GrassBlock.performBonemeal`). False for a refused write, a stale or parked handle, a
    /// client, a block that is not air and a biome without such a feature.
    pub(super) fn level_bone_meal_flower(&mut self, level: LevelRef, pos: [i32; 3]) -> bool {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return false;
        }
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| b.place_grass_bone_meal_flower(level, ticks, at))
    }
    /// Set the biome of the cell holding `pos` to `biome` (`/fillbiome` for one cell). False for a
    /// refused write, a stale or parked handle, a client, an unknown biome and an unchanged cell.
    pub(super) fn level_set_biome(&mut self, level: LevelRef, pos: [i32; 3], biome: &str) -> bool {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return false;
        }
        self.set_biome_at(pos, biome)
    }
    /// Set the biome of every 4x4x4 cell holding a block of `min <= pos < max` to `biome`, cell by
    /// cell through `set_biome_at` (so each changed column is resent, and a transaction journals
    /// it). Refusals are checked whole, before any cell changes, and named by [`BiomeFillRefusal`].
    pub(super) fn level_fill_biome(
        &mut self,
        level: LevelRef,
        min: [i32; 3],
        max: [i32; 3],
        biome: &str,
    ) -> Result<u32, mod_api::BiomeFillRefusal> {
        use mod_api::BiomeFillRefusal;
        const MAX_CELLS: u64 = 16_384;
        if !self.is_logical_server() {
            return Err(BiomeFillRefusal::Client);
        }
        if !self.level_handle_current(level) {
            return Err(BiomeFillRefusal::Stale);
        }
        if self.dim.key() != level.dimension() {
            return Err(BiomeFillRefusal::NotInPlace);
        }
        if !world_biomes!(self).list.iter().any(|b| b.name == biome) {
            return Err(BiomeFillRefusal::UnknownBiome);
        }
        if (0..3).any(|axis| min[axis] >= max[axis]) {
            return Ok(0);
        }
        let (cx0, cx1) = (min[0] >> 2, (max[0] - 1) >> 2);
        let (cy0, cy1) = (min[1] >> 2, (max[1] - 1) >> 2);
        let (cz0, cz1) = (min[2] >> 2, (max[2] - 1) >> 2);
        // Widened and checked: the three spans can each reach 2^30 cells.
        let span = |lo: i32, hi: i32| (i64::from(hi) - i64::from(lo) + 1) as u64;
        let cells = span(cx0, cx1)
            .checked_mul(span(cy0, cy1))
            .and_then(|n| n.checked_mul(span(cz0, cz1)))
            .unwrap_or(u64::MAX);
        if cells > MAX_CELLS {
            return Err(BiomeFillRefusal::TooManyCells {
                asked: u32::try_from(cells).unwrap_or(u32::MAX),
                max: MAX_CELLS as u32,
            });
        }
        let in_height =
            self.world.shape.contains_y(min[1]) && self.world.shape.contains_y(max[1] - 1);
        let columns_loaded = (min[0] >> 4..=(max[0] - 1) >> 4).all(|cx| {
            (min[2] >> 4..=(max[2] - 1) >> 4).all(|cz| self.world.chunks.contains_key(&(cx, cz)))
        });
        if !in_height || !columns_loaded {
            return Err(BiomeFillRefusal::NotLoaded);
        }
        // A carrier transfer fence on any block of a cell refuses the whole box, before any write.
        for cy in cy0..=cy1 {
            for cz in cz0..=cz1 {
                for cx in cx0..=cx1 {
                    for (dx, dy, dz) in (0..64).map(|i| (i & 3, (i >> 2) & 3, i >> 4)) {
                        if self.world.carrier_fences.locks_cell(&[
                            cx * 4 + dx,
                            cy * 4 + dy,
                            cz * 4 + dz,
                        ]) {
                            return Err(BiomeFillRefusal::NotLoaded);
                        }
                    }
                }
            }
        }
        let mut changed = 0u32;
        let mut columns: Vec<(i32, i32)> = Vec::new();
        for cy in cy0..=cy1 {
            for cz in cz0..=cz1 {
                for cx in cx0..=cx1 {
                    if let Some(key) = self.write_biome_at([cx * 4, cy * 4, cz * 4], biome) {
                        changed += 1;
                        if !columns.contains(&key) {
                            columns.push(key);
                        }
                    }
                }
            }
        }
        // One resend for each changed column, however many of its cells changed.
        for key in columns {
            self.after_commit_here(crate::game::transactions::After::Biome(key));
        }
        Ok(changed)
    }
    /// One residency boundary for state-bearing block writes; position refusal is vanilla.
    fn native_level_write_position(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Result<bool, mod_api::LevelWriteError> {
        let world = self.native_level_world_result(level)?;
        if self.dim.key() != level.dimension() {
            return Err(mod_api::LevelWriteError::Unavailable);
        }
        Ok(!self.world.carrier_fences.locks_cell(&pos)
            && world.loaded(pos[0], pos[2])
            && world.shape.contains_y(pos[1]))
    }
    pub(crate) fn native_level_write_allowed(&self, level: LevelRef, pos: [i32; 3]) -> bool {
        // A carrier transfer fence holds this cell: every mod write
        // through the level gate refuses while the operation runs.
        !self.world.carrier_fences.locks_cell(&pos)
            && self.is_logical_server()
            && self.level_handle_current(level)
            && self.world.loaded(pos[0], pos[2])
            && self.world.shape.contains_y(pos[1])
    }
    /// The supplied state's block-local outline, collision or visual boxes at a level
    /// position with an empty context, on a client too: in the level it shows or a
    /// viewed level. The world is never modified. Returns None for a stale handle or
    /// for a closed level. Unloaded neighbors read as air; collision errors return no
    /// boxes, like `block_collision`.
    pub(super) fn level_block_shape(
        &self,
        level: LevelRef,
        state: BlockStateId,
        pos: [i32; 3],
        kind: BlockShapeKind,
    ) -> Option<Vec<[f64; 6]>> {
        let shown = self.dim.key() == level.dimension();
        if !self.is_logical_server() {
            let world = self.client_view_world(level)?;
            // A viewed level keeps its open lids with its world, and animates nothing else.
            let mut viewed = horizon_client::block_entity_anim::BlockEntityAnims::default();
            if !shown && let Some(lid) = world.shulkers.get(&pos) {
                viewed.shulkers.insert(pos, lid.clone());
            }
            let anims = if shown { &self.be_anims } else { &viewed };
            return Some(self.state_shape_boxes(world, anims, state, pos, kind));
        }
        if !self.level_handle_current(level) {
            return None;
        }
        let (world, anims) = if shown {
            (&self.world, &self.be_anims)
        } else {
            let dim = self
                .levels
                .parked_dims()
                .into_iter()
                .find(|dim| dim.key() == level.dimension())?;
            (
                self.levels.parked_world(dim)?,
                self.levels.parked_anims(dim)?,
            )
        };
        Some(self.state_shape_boxes(world, anims, state, pos, kind))
    }
    /// Clip a ray against collider, outline or visual shapes and optional fluids, in the world
    /// `native_level_view_world` reads, with an empty collision context. The legacy
    /// form of `level_clip_typed`: a miss answers the miss hit, and an unloaded
    /// column, a stale level or a non-finite ray answers None.
    pub(super) fn level_clip(
        &self,
        level: LevelRef,
        from: [f64; 3],
        to: [f64; 3],
        blocks: ClipBlock,
        fluids: ClipFluid,
    ) -> Option<ClipHit> {
        Self::clip_outcome_to_legacy_hit(
            self.level_clip_typed(level, from, to, blocks, fluids, CollisionContext::Empty),
            from,
            to,
        )
    }
    /// Gameplay's face support in the current or a parked server level, or on a client
    /// in the level it shows or a viewed level, including live block entities for dynamic
    /// shapes. None for stale or closed levels, unloaded blocks, positions outside build
    /// height, unsupported states or a shape query error.
    pub(super) fn level_block_face_sturdy(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        face: BlockFace,
        support: mod_api::SupportType,
    ) -> Option<bool> {
        let state = self.level_block_state(level, pos)?;
        let world = self.native_level_view_world(level)?;
        face_sturdy_in(
            world,
            self.res.behaviours(),
            self.res.collision(),
            state,
            pos,
            face,
            support,
        )
    }

    /// The entity's position (`Entity.position`): its feet, the middle of
    /// its box for a painting or an item frame.
    pub(super) fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        if self.native_lifecycle.epoch() == Some(entity.epoch())
            && let Some((id, position)) = self.native_lifecycle.entity_sections.write_position
            && id == entity.id()
        {
            return Some(position);
        }
        match self.native_entity_read_target(entity) {
            Some(target) => self.target_position(target),
            None => self
                .far_entity(entity)
                .and_then(|far| Some(far.place?.position))
                .or_else(|| self.native_client_display_position(entity))
                .or_else(|| {
                    self.native_client_tracked(entity)
                        .map(|(_, position)| position)
                }),
        }
    }
    /// The entity's position at the start of the current tick (`Entity.xo`,
    /// `yo`, `zo`).
    pub(super) fn entity_previous_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        match self.native_entity_read_target(entity) {
            Some(target) => self.target_previous_position(target),
            None => self.native_client_display_position(entity).or_else(|| {
                self.native_client_tracked(entity)
                    .map(|(_, position)| position)
            }),
        }
    }
    /// The block the entity's position is in (`Entity.blockPosition`). API
    /// 373.
    pub(super) fn entity_block_position(&self, entity: EntityRef) -> Option<[i32; 3]> {
        self.entity_position(entity)
            .map(|p| p.map(|v| v.floor() as i32))
    }
    /// The entity's yaw and pitch in degrees (`Entity.getYRot`, `getXRot`); 0
    /// for the kinds that don't turn. API 373.
    pub(super) fn entity_rotation(&self, entity: EntityRef) -> Option<[f32; 2]> {
        match self.native_entity_read_target(entity) {
            Some(target) => Some(self.target_rotation(target)),
            // A player another region holds, as the roster last had them.
            None => Some(self.far_entity(entity)?.place?.rotation),
        }
    }
    /// The entity's yaw and pitch in degrees at the start of the current tick
    /// (`Entity.yRotO`, `xRotO`), or `None` for kinds that do not store a
    /// previous rotation.
    pub(super) fn entity_previous_rotation(&self, entity: EntityRef) -> Option<[f32; 2]> {
        self.target_previous_rotation(self.native_entity_read_target(entity)?)
    }
    /// Whether the entity is alive (`Entity.isAlive` / `LivingEntity.isAlive`):
    /// not removed, and for living entities with health above zero.
    pub(super) fn entity_is_alive(&self, entity: EntityRef) -> Option<bool> {
        match self.native_entity_read_target(entity)? {
            Target::Player => self
                .player
                .as_ref()
                .map(|p| p.health.health() > 0.0 && !p.health.dead_or_dying()),
            Target::Guest(conn) => self.command_guest(conn).map(|g| !g.dead && g.health > 0.0),
            Target::Mob(id) => self.mob_by_id(id).map(|m| !m.removed && m.alive()),
            Target::Stand(id) => self
                .armor_stands
                .iter()
                .find(|a| a.id == id)
                .map(|a| a.health > 0.0),
            Target::Dragon(id) => self.dragon.get(id).map(|d| d.alive()),
            // A part is an entity for as long as its parent is, and the walk
            // never finds it, so the fallback below would call a dead
            // dragon's parts alive.
            Target::DragonPart(id) => self.resident_dragon_part(id).map(|(d, _)| d.alive()),
            _ => match self.native_walk_entity(entity.id()) {
                Some(h) => Some(super::entity::with_entity!(self, h, e => e.is_alive())),
                None => Some(true),
            },
        }
    }
    /// The entity's type (`Entity.getType`): `minecraft:zombie`. API
    /// 373.
    pub(super) fn entity_kind(&self, entity: EntityRef) -> Option<mod_api::EntityTypeKey> {
        // During its AddEntity dispatch the packet type wins, even over a
        // stale occupant an id reuse is replacing.
        if let Some(kind) = self.constructing_kind(entity) {
            return mod_api::__private::resolved_entity_type_key(kind);
        }
        match self.native_entity_read_target(entity) {
            Some(target) => self.native_entity_kind_key(target),
            None => {
                mod_api::__private::resolved_entity_type_key(self.native_client_tracked(entity)?.0)
            }
        }
    }
    /// The entity's UUID as far as it is known (`Entity.getUUID`): a player's
    /// profile, the one a saved entity has, or the one a writable host gave it
    /// (`entity_uuid`). None for a mob that has none yet, and for a stale
    /// handle. On a client, the one the server added it with. API 410.
    pub(super) fn entity_known_uuid(&self, entity: EntityRef) -> Option<u128> {
        if let Some(r) = &self.remote {
            let id = super::entity_id_to_wire(entity.id());
            if self.native_entity_read_target(entity).is_none()
                && self.native_client_tracked(entity).is_none()
            {
                return None;
            }
            if let Some(words) =
                self.known_resident_entity_uuid_at(self.native_level_key(), entity.id())
            {
                return Some(uuid_from_words(words));
            }
            if let Some((uuid, _)) = r.level_player(id) {
                return Some(uuid);
            }
            return self
                .persist
                .uuids
                .get(&entity.id())
                .copied()
                .map(uuid_from_words);
        }
        let Some(target) = self.native_entity_target(entity) else {
            return self.far_entity(entity).map(|far| far.uuid);
        };
        let words = match target {
            Target::Player => {
                let dimension = self.current_player_resident_location()?.owner.dimension;
                self.known_resident_entity_uuid_at(dimension, entity.id())?
            }
            Target::Guest(conn) => return self.command_guest(conn).map(|g| g.uuid),
            _ => self.known_uuid_for(entity.id())?,
        };
        Some(uuid_from_words(words))
    }
    /// The UUID a server's entity that is not a player is known by: the one
    /// it is saved with, else the one already minted for it.
    pub(in crate::game) fn known_uuid_for(&self, id: u32) -> Option<[i32; 4]> {
        self.known_resident_entity_uuid_at(self.dim.key(), id)
            .or_else(|| self.persist.uuids.get(&id).copied())
    }
    /// The same known UUID by entity id alone, for the goal view: the
    /// tick's mob list is taken out of the game, so the view cannot resolve
    /// the mob through the host, but the UUID table stays in the game.
    pub(super) fn known_mob_uuid(&self, id: u32) -> Option<u128> {
        self.known_uuid_for(id).map(uuid_from_words)
    }
    /// The entity's UUID (`Entity.getUUID`), the one it is saved with; an
    /// entity that has none yet gets it now, as a new vanilla entity does.
    /// On a client, the one the server added it with (a player's is its
    /// profile's). API 373.
    pub(super) fn entity_uuid(&mut self, entity: EntityRef) -> Option<u128> {
        if let Some(uuid) = self.entity_known_uuid(entity) {
            return Some(uuid);
        }
        // Only a server's mob (or another entity that is not a player or a
        // guest) without a UUID gets one now; a client never mints one.
        if self.remote.is_some() {
            return None;
        }
        match self.native_entity_target(entity)? {
            Target::Player | Target::Guest(_) => None,
            _ => Some(uuid_from_words(self.uuid_for(entity.id()))),
        }
    }
    /// The level the entity is in (`Entity.level`): on a client, the
    /// client's level. API 373.
    pub(super) fn entity_level(&self, entity: EntityRef) -> Option<LevelRef> {
        let key = match self.native_entity_read_target(entity) {
            Some(t) if self.is_logical_server() => self.target_level(t).key(),
            Some(_) => self.native_level_key(),
            None if self.is_logical_server() => {
                Dim::from_id(&self.far_entity(entity)?.place?.dimension).key()
            }
            None => self
                .native_client_tracked(entity)
                .map(|_| self.native_level_key())?,
        };
        Some(self.level_ref(entity.epoch(), key))
    }
}

/// A saved UUID's four ints (`UUIDUtil.uuidFromIntArray`) as one number.
fn uuid_from_words(words: [i32; 4]) -> u128 {
    words
        .iter()
        .fold(0, |uuid, w| (uuid << 32) | u128::from(*w as u32))
}
