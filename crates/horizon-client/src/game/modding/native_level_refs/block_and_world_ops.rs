impl Game<'_> {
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
