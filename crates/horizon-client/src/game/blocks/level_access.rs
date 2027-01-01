//! The world behaviour adapter, kept beside the block operations it serves.
use super::*;

fn scheduled_tick_in_range(
    tickets: &horizon_client::ticket_levels::Levels,
    command_harness_scheduled_tick_range: bool,
    chunk: horizon_core::position::ChunkPos,
) -> bool {
    if command_harness_scheduled_tick_range {
        tickets.entity_ticking(chunk.x, chunk.z)
    } else {
        tickets.block_ticking(chunk.x, chunk.z)
    }
}

impl GameLevel<'_> {
    /// An integrated window keeps prepared items, and a remote gameplay
    /// table need not include fluid tags. Read the tags the server sent in
    /// configuration or on reload, including an authoritative empty tag.
    fn synced_tag_contains(&self, registry: &str, tag: &str, member: &str) -> Option<bool> {
        let names = self.synced_tags.as_ref()?;
        let tags = names.dynamic.tags.get(registry)?;
        let builtin = names.builtin.get(registry);
        Some(tags.get(tag).is_some_and(|ids| {
            ids.iter().any(|&id| {
                builtin
                    .and_then(|table| table.name(id))
                    .or_else(|| names.dynamic.name(registry, id))
                    == Some(member)
            })
        }))
    }

    fn install_block_entity(
        &mut self,
        pos: BlockPos,
        mut nbt: horizon_core::nbt::Compound,
        feature_state: Option<BlockStateId>,
    ) {
        use horizon_core::nbt::Tag;
        for (k, v) in [("x", pos.x), ("y", pos.y), ("z", pos.z)] {
            nbt.insert(k.into(), Tag::Int(v));
        }
        let block = feature_state.unwrap_or_else(|| self.world.block(pos.x, pos.y, pos.z));
        let Some(state) = self.registry.state(block) else {
            return;
        };
        let name = &state.name;
        let tag = Tag::Compound(nbt);
        if let Some((key, mut entity)) =
            horizon_client::save::decode_block_entity_for_block(&tag, name)
        {
            entity.clean_stacks(&self.items.component_defaults);
            let resolves = matches!(&entity, BlockEntity::Sign(sign) if sign.allow_op_features);
            if resolves && !self.client_side {
                self.emit(LevelEvent::OperatorSignText { pos });
            }
            if feature_state.is_some() {
                // As when promoting a proto chunk, keep metadata beside the model. Install
                // pending loot now: another write in this journal can replace the chest.
                use horizon_client::{save, world::BlockEntityExtras};
                let custom_name = super::block_items::loaded_block_name(&entity, &tag);
                self.world.set_block_name(key, custom_name);
                let mut source = tag;
                let pending_loot = if save::randomizable_container(&entity, name) {
                    let pending = save::PendingContainerLoot::from_tag(&source);
                    if let Tag::Compound(map) = &mut source {
                        save::PendingContainerLoot::clear_tags(map);
                    }
                    pending
                } else {
                    None
                };
                self.world.set_block_entity_extras(
                    key,
                    BlockEntityExtras {
                        source: Some(source),
                        pending_loot,
                    },
                );
                self.world.block_entities.insert(key, entity);
                let stored = self.world.block_entities.stored(key);
                self.world.mark_dirty((stored.0 >> 4, stored.2 >> 4));
                self.emit(LevelEvent::BlockEvent {
                    pos,
                    state: block,
                    kind: "feature_block_entity",
                });
                return;
            }
            self.world.block_entities.insert(key, entity);
            if tag.get("LootTable").is_some()
                || tag
                    .get(horizon_client::block_entity_nbt::WAITING_LOOT)
                    .is_some()
            {
                self.emit(LevelEvent::ContainerLootTable { pos, tag });
            }
        }
    }
}

impl LevelAccess for GameLevel<'_> {
    fn infiniburn(&self) -> Option<&horizon_world::level::data::BlockSet> {
        self.world.infiniburn.as_deref()
    }
    fn golem_heads(&self) -> Option<&horizon_world::level::data::BlockSet> {
        self.world.golem_heads.as_deref()
    }
    fn block_tag_contains(&self, tag: &str, block: &str) -> Option<bool> {
        Some(
            self.synced_tag_contains("minecraft:block", tag, block)
                .unwrap_or_else(|| self.items.block_in_tag(tag, block)),
        )
    }
    fn fluid_tag_contains(&self, tag: &str, fluid: &str) -> Option<bool> {
        Some(
            self.synced_tag_contains("minecraft:fluid", tag, fluid)
                .unwrap_or_else(|| self.items.fluid_in_tag(tag, fluid)),
        )
    }
    fn cake_can_eat(&self, vanilla: bool) -> bool {
        if self.cake_probe {
            self.cake_requested.set(true);
            false
        } else {
            self.cake_answer.unwrap_or(vanilla)
        }
    }

    fn within_world_border(&self, pos: BlockPos) -> bool {
        self.border
            .is_within_bounds(f64::from(pos.x), f64::from(pos.z), 0.0)
    }
    fn redstone_experiments(&self) -> bool {
        self.redstone_experiments
    }
    fn disable_rail_duplication(&self) -> bool {
        self.exploits.disable_rail_duplication
    }
    fn disable_carpet_duplication(&self) -> bool {
        self.exploits.disable_carpet_duplication
    }
    fn disable_tnt_duplication(&self) -> bool {
        self.exploits.disable_tnt_duplication
    }
    fn place_sound_type(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        sounds: Arc<horizon_world::level::data::Sounds>,
    ) -> Arc<horizon_world::level::data::Sounds> {
        self.part_place_sound_type(pos, state, sounds)
    }
    fn allow_hopper_pickup_item(&self, pos: BlockPos, item: &str, count: u32) -> bool {
        let mut cancel = false;
        if self.native_authoritative {
            self.native_hopper_pickup_item(self.dimension, pos, item, count, &mut cancel);
        }
        !cancel
    }
    fn has_native_block_entity(&self, state: BlockStateId) -> bool {
        self.world.block_entities.stateful_entity(state.0)
    }
    fn ensure_block_entity(&mut self, pos: BlockPos, state: BlockStateId) {
        let key = (pos.x, pos.y, pos.z);
        if !self.world.block_entities.stateful_entity(state.0)
            || self.world.block_entities.get(&key).is_some()
        {
            return;
        }
        if let Some(entity) = self.new_block_entity_for_state(state) {
            self.world.block_entities.insert(key, entity);
        }
    }
    fn ensure_companion_block_entity(&mut self, pos: BlockPos, state: BlockStateId) {
        let key = (pos.x, pos.y, pos.z);
        let declared = self
            .registry
            .state(state)
            .is_some_and(|s| horizon_client::block_entity_types::type_for(&s.name).is_some());
        // A state-aware one was made in the write itself.
        if !declared
            || self.world.block_entities.stateful_entity(state.0)
            || self.world.block_entities.get(&key).is_some()
        {
            return;
        }
        if let Some(entity) = self.new_block_entity_for_state(state) {
            self.world.block_entities.insert(key, entity);
        }
    }
    fn observe_block_changed(&self, pos: BlockPos, old: BlockStateId, new: BlockStateId) {
        if self.native_authoritative {
            self.native_block_changed(self.dimension, pos, old, new);
            if super::block_change_cause::heard() {
                self.block_changed_by(pos, old, new);
            }
        }
    }
    fn observes_block_state_change(&self, old: BlockStateId, new: BlockStateId) -> bool {
        self.block_state_change_heard(old, new)
    }
    fn observe_block_state_change(&self, pos: BlockPos, old: BlockStateId, new: BlockStateId) {
        self.block_state_change(pos, old, new, false);
    }
    fn neighbor_notify(&self, pos: BlockPos, skipped: Option<Direction>) -> bool {
        if !self.native_authoritative
            || !mod_api::__private::listened(mod_api::HookId::NeighborNotify)
        {
            return false;
        }
        let mut cancel = false;
        let state = self.block_state(pos);
        self.native_neighbor_notify(self.dimension, pos, state, skipped, &mut cancel);
        cancel
    }
    fn observe_neighbor_changed(
        &mut self,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
        changed: horizon_world::level::BlockId,
        moved: bool,
    ) -> bool {
        if !self.native_authoritative {
            return false;
        }
        let reads = api_values::block_state::block_listens(mod_api::HookId::NeighborChanged, state);
        let writes =
            api_values::block_state::block_listens(mod_api::HookId::NeighborChangedV2, state);
        if reads || writes {
            use api_values::TryIntoApi;
            let Ok(changed) = self.behaviours.table.default_state(changed).try_into_api() else {
                return false;
            };
            let (dimension, changed) = (self.dimension, changed.block());
            if reads {
                self.native_neighbor_changed(ticks, dimension, pos, state, changed, moved);
            }
            if writes {
                self.native_neighbor_changed_v2(ticks, dimension, pos, state, changed, moved);
            }
            // The first cannot write, so only the second can have changed the block.
            return writes;
        }
        false
    }
    fn affect_neighbors_after_removal(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        moved: bool,
        updates: &mut Vec<horizon_core::neighbour_update::NeighbourUpdate>,
    ) {
        if self.native_authoritative {
            self.native_affect_neighbors_after_removal(self.dimension, pos, state, moved, updates);
        }
    }
    fn allow_spread(
        &self,
        kind: horizon_world::level::Spread,
        from: BlockPos,
        to: BlockPos,
    ) -> bool {
        let mut canceled = false;
        if self.native_authoritative {
            let kind = match kind {
                horizon_world::level::Spread::Fluid => "fluid",
                horizon_world::level::Spread::Fire => "fire",
            };
            self.native_block_spread(self.dimension, kind, from, to, &mut canceled);
        }
        !canceled
    }
    fn fluid_place_block(
        &self,
        pos: BlockPos,
        liquid_pos: BlockPos,
        state: BlockStateId,
    ) -> Option<BlockStateId> {
        let mut new_state = state;
        let mut cancel = false;
        if self.native_authoritative {
            self.native_fluid_place_block(
                self.dimension,
                pos,
                liquid_pos,
                state,
                &mut new_state,
                &mut cancel,
            );
        }
        (!cancel).then_some(new_state)
    }
    fn allow_fluid_tick(&self, pos: BlockPos, fluid: &'static str) -> bool {
        let mut cancel = false;
        if self.native_authoritative {
            self.native_fluid_tick(self.dimension, pos, fluid, &mut cancel);
        }
        !cancel
    }
    fn fluid_gravity(&self, pos: BlockPos, fluid: &'static str) -> Direction {
        let mut down = Direction::Down;
        if self.native_authoritative {
            self.native_fluid_gravity(self.dimension, pos, fluid, &mut down);
        }
        down
    }
    fn allow_fluid_level_change(
        &self,
        pos: BlockPos,
        fluid: &'static str,
        from: i32,
        to: i32,
    ) -> bool {
        let mut cancel = false;
        if self.native_authoritative {
            self.native_fluid_level_change(self.dimension, pos, fluid, from, to, &mut cancel);
        }
        !cancel
    }
    fn create_fluid_source(&self, pos: BlockPos, state: BlockStateId, vanilla: bool) -> bool {
        let mut can_convert = vanilla;
        if self.native_authoritative {
            self.native_create_fluid_source(self.dimension, pos, state, &mut can_convert);
        }
        can_convert
    }
    fn mod_fluid_rules(
        &self,
        pos: BlockPos,
        fluid: horizon_world::fluid::ModFluid,
        registered: horizon_world::fluid::ModFluidRules,
    ) -> horizon_world::fluid::ModFluidRules {
        if !self.native_authoritative {
            return registered;
        }
        Self::answered_fluid_rules(self.dimension, pos, fluid, registered, |call| {
            self.native_fluid_rules(call)
        })
    }
    fn allow_block_ignite(&self, pos: BlockPos, cause: &'static str) -> bool {
        self.block_ignite_allowed(pos, cause)
    }
    fn block_grow_feature<'a>(
        &mut self,
        pos: BlockPos,
        feature: Option<&'a str>,
    ) -> Option<std::borrow::Cow<'a, str>> {
        if !self.native_authoritative
            || !mod_api::__private::listened(mod_api::HookId::BlockGrowFeature)
        {
            return feature.map(std::borrow::Cow::Borrowed);
        }
        let mut feature = feature.map(str::to_owned);
        let mut cancel = false;
        self.native_block_grow_feature(self.dimension, pos, &mut feature, &mut cancel);
        feature.filter(|_| !cancel).map(std::borrow::Cow::Owned)
    }
    fn structure_grow(&self, source: BlockPos, placed: &[[i32; 3]]) {
        if self.native_authoritative && mod_api::__private::listened(mod_api::HookId::StructureGrow)
        {
            self.native_structure_grow(self.dimension, source, placed);
        }
    }
    fn crop_grow_pre(&mut self, pos: BlockPos, state: BlockStateId, vanilla: bool) -> bool {
        if !self.native_authoritative || !mod_api::__private::listened(mod_api::HookId::CropGrowPre)
        {
            return vanilla;
        }
        let mut result = mod_api::TriState::Default;
        self.native_crop_grow_pre(self.dimension, pos, state, &mut result);
        result.or(vanilla)
    }
    fn crop_grow_post(&mut self, pos: BlockPos, original: BlockStateId) {
        if self.native_authoritative && mod_api::__private::listened(mod_api::HookId::CropGrowPost)
        {
            let state = self.block_state(pos);
            self.native_crop_grow_post(self.dimension, pos, original, state);
        }
    }
    fn allow_block_burn(&self, pos: BlockPos) -> bool {
        self.block_burn_allowed(pos)
    }
    fn allow_big_dripleaf_tilt(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        tilt: &'static str,
        entity: u32,
    ) -> bool {
        self.big_dripleaf_tilt_allowed(pos, state, tilt, entity)
    }
    fn allow_leaves_decay(&self, pos: BlockPos) -> bool {
        let mut cancel = false;
        if self.native_authoritative {
            self.native_leaves_decay(self.dimension, pos, &mut cancel);
        }
        !cancel
    }
    fn has_water_ticket(&self, pos: BlockPos) -> bool {
        self.world.water_tickets.contains([pos.x, pos.y, pos.z])
    }
    fn allow_moisture_change(&self, pos: BlockPos, from: i32, to: i32) -> bool {
        let mut cancel = false;
        if self.native_authoritative {
            self.native_moisture_change(self.dimension, pos, from, to, &mut cancel);
        }
        !cancel
    }
    fn observe_sponge_absorb(&self, pos: BlockPos) {
        if self.native_authoritative {
            self.native_sponge_absorb(self.dimension, pos);
        }
    }
    fn allow_block_fade(&self, pos: BlockPos, from: BlockStateId, to: BlockStateId) -> bool {
        let mut cancel = false;
        if self.native_authoritative {
            self.native_block_fade(self.dimension, pos, from, to, &mut cancel);
        }
        !cancel
    }
    fn allow_block_form(&self, pos: BlockPos, from: BlockStateId, to: BlockStateId) -> bool {
        let mut cancel = false;
        if self.native_authoritative {
            self.native_block_form(self.dimension, pos, from, to, &mut cancel);
        }
        !cancel
    }
    fn note_block_change(
        &self,
        pos: BlockPos,
        instrument: u8,
        old: i32,
        mut new: i32,
    ) -> Option<i32> {
        let mut cancel = false;
        if self.native_authoritative {
            let context = mod_api::NoteBlockChange {
                dimension: self.dimension,
                pos,
                instrument: mod_api::NoteInstrument::ALL[usize::from(instrument)],
                old_note: old,
            };
            self.native_note_block_change(&context, &mut new, &mut cancel);
        }
        (!cancel).then_some(new)
    }
    fn note_block_play(
        &self,
        pos: BlockPos,
        by_player: bool,
        instrument: &mut u8,
        note: &mut i32,
    ) -> bool {
        use mod_api::NoteInstrument;
        if !self.native_authoritative
            || !mod_api::__private::listened(mod_api::HookId::NoteBlockPlay)
        {
            return true;
        }
        let mut played_instrument = NoteInstrument::ALL[usize::from(*instrument)];
        let mut played = *note;
        let mut cancel = false;
        let (player, player_entity_id) = if by_player {
            (self.native_player, self.native_player_entity)
        } else {
            (None, None)
        };
        self.native_note_block_play(mod_api::__private::NoteBlockPlayCall {
            dimension: self.dimension,
            player,
            player_entity_id,
            pos,
            instrument: &mut played_instrument,
            note: &mut played,
            cancel: &mut cancel,
        });
        *instrument = played_instrument as u8;
        // A note out of 0 to 24 keeps the block's own.
        if (0..=24).contains(&played) {
            *note = played;
        }
        !cancel
    }
    fn allow_portal_spawn(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        shape: &horizon_world::level::PortalShape,
    ) -> bool {
        let mut cancel = false;
        if self.native_authoritative && mod_api::__private::listened(mod_api::HookId::PortalSpawn) {
            let b = shape.bottom_left;
            let shape = mod_api::PortalShape::from(mod_api::__private::built::PortalShape {
                x_axis: shape.x_axis,
                bottom_left: [b.x, b.y, b.z],
                width: shape.width,
                height: shape.height,
            });
            self.native_portal_spawn(self.dimension, pos, state, shape, &mut cancel);
        }
        !cancel
    }
    fn allow_bell_ring(&self, pos: BlockPos) -> bool {
        let mut cancel = false;
        if self.native_authoritative {
            self.native_bell_ring(self.dimension, self.native_player, pos, &mut cancel);
        }
        !cancel
    }
    fn allow_cauldron_level_change(
        &self,
        pos: BlockPos,
        from: i32,
        to: i32,
        reason: &'static str,
    ) -> bool {
        let mut cancel = false;
        if self.native_authoritative {
            self.native_cauldron_level_changed(mod_api::__private::CauldronLevelChangedCall {
                dimension: self.dimension,
                player: self.native_player,
                pos,
                from_level: from,
                to_level: to,
                reason,
                cancel: &mut cancel,
            });
        }
        !cancel
    }
    fn allow_piston_move(
        &self,
        piston: BlockPos,
        direction: horizon_core::geometry::Direction,
        extending: bool,
        push: &[BlockPos],
        destroy: &[BlockPos],
    ) -> bool {
        self.piston_move_allowed(piston, direction, extending, push, destroy)
    }
    fn on_destroyed_by_push_reaction(
        &mut self,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
        direction: Direction,
        fluid: FluidState,
    ) {
        self.destroyed_by_push_reaction(ticks, pos, state, direction, fluid);
    }
    fn observe_piston_moved(
        &self,
        piston: BlockPos,
        direction: horizon_core::geometry::Direction,
        extending: bool,
        push: &[BlockPos],
        destroy: &[BlockPos],
    ) {
        self.piston_moved(piston, direction, extending, push, destroy);
    }
    fn has_signal_source_hook(&self) -> bool {
        self.native_authoritative
            && mod_api::__private::has_scoped_hook(mod_api::HookId::IsSignalSource)
    }
    fn adjust_signal_source(&self, state: BlockStateId, vanilla: bool) -> bool {
        let mut source = vanilla;
        if self.native_authoritative {
            self.native_is_signal_source(state, &mut source);
        }
        source
    }
    fn adjust_is_slime_block(&self, state: BlockStateId, vanilla: bool) -> bool {
        self.part_is_slime_block(state, vanilla)
    }
    fn adjust_is_sticky_block(&self, state: BlockStateId, vanilla: bool) -> bool {
        self.part_is_sticky_block(state, vanilla)
    }
    fn adjust_can_stick_to(&self, state: BlockStateId, other: BlockStateId, vanilla: bool) -> bool {
        self.part_can_stick_to(state, other, vanilla)
    }
    fn has_weak_power_hook(&self) -> bool {
        self.native_authoritative
            && mod_api::__private::has_scoped_hook(mod_api::HookId::ShouldCheckWeakPower)
    }
    fn adjust_should_check_weak_power(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Direction,
        vanilla: bool,
    ) -> bool {
        let mut check = vanilla;
        self.native_should_check_weak_power(self.dimension, pos, state, direction, &mut check);
        check
    }
    fn has_rail_hook(&self) -> bool {
        self.rail_hooked()
    }
    fn adjust_rail_direction(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        vanilla: horizon_world::level::RailShape,
    ) -> horizon_world::level::RailShape {
        self.part_rail_direction(pos, state, vanilla)
    }
    fn adjust_rail_can_make_slopes(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        vanilla: bool,
    ) -> bool {
        self.part_rail_can_make_slopes(pos, state, vanilla)
    }
    fn adjust_rail_flexible(&self, pos: BlockPos, state: BlockStateId, vanilla: bool) -> bool {
        self.part_rail_flexible(pos, state, vanilla)
    }
    fn adjust_rail_valid_shape(
        &self,
        state: BlockStateId,
        shape: horizon_world::level::RailShape,
        vanilla: bool,
    ) -> bool {
        self.part_rail_valid_shape(state, shape, vanilla)
    }
    fn has_redstone_wire_connection_hook(&self) -> bool {
        self.native_authoritative
            && mod_api::__private::has_scoped_hook(mod_api::HookId::ShouldRedstoneWireConnectTo)
    }
    fn adjust_should_redstone_wire_connect_to(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Option<Direction>,
        vanilla: bool,
    ) -> bool {
        let mut connected = vanilla;
        self.native_should_redstone_wire_connect_to(
            self.dimension,
            pos,
            state,
            direction,
            &mut connected,
        );
        connected
    }
    fn adjust_remove_block(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        moved_by_piston: bool,
        vanilla: BlockStateId,
    ) -> BlockStateId {
        self.removal_replacement(pos, state, moved_by_piston, vanilla)
    }
    fn has_connection_hook(&self) -> bool {
        self.native_authoritative
            && (mod_api::__private::has_scoped_hook(mod_api::HookId::ConnectsTo)
                || mod_api::__private::has_scoped_hook(mod_api::HookId::CanBeConnectedTo))
    }
    fn adjust_can_be_connected_to(
        &self,
        kind: horizon_core::connection_kind::ConnectionKind,
        pos: BlockPos,
        state: BlockStateId,
        connector: BlockStateId,
        direction: Direction,
        face_solid: bool,
        vanilla: bool,
    ) -> bool {
        self.can_be_connected_to(kind, pos, state, connector, direction, face_solid, vanilla)
    }
    fn adjust_connects_to(
        &self,
        kind: horizon_core::connection_kind::ConnectionKind,
        pos: BlockPos,
        state: BlockStateId,
        neighbour: BlockStateId,
        direction: Direction,
        face_solid: bool,
        vanilla: bool,
    ) -> bool {
        let mut connected = vanilla;
        self.native_connects_to(native_hooks::ConnectsToCall {
            dimension: self.dimension,
            pos,
            state,
            kind,
            neighbour,
            direction,
            face_solid,
            connected: &mut connected,
        });
        connected
    }
    fn adjust_signal(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Direction,
        direct: bool,
        vanilla: i32,
    ) -> i32 {
        native_level_signals::adjust_signal(direction, vanilla, |face, signal| {
            if self.native_authoritative {
                self.native_block_signal(self.dimension, pos, state, face, direct, signal);
            }
        })
    }
    fn adjust_has_analog_output(&self, state: BlockStateId, vanilla: bool) -> bool {
        let mut output = vanilla;
        if self.native_authoritative {
            self.native_has_analog_output(state, &mut output);
        }
        output
    }
    fn adjust_analog_output(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Direction,
        vanilla: i32,
    ) -> i32 {
        let mut output = vanilla;
        if self.native_authoritative {
            self.native_analog_output(self.dimension, pos, state, direction, &mut output);
        }
        output.clamp(0, 15)
    }
    /// Only the server's switch counts: a client replays what its server sent (a piston's block
    /// event), whatever its own copy of the mod list says.
    #[inline]
    fn template_suppressed(&self, state: BlockStateId) -> bool {
        self.native_authoritative && super::code_block_owners::suppressed(self.registry, state)
    }
    fn before_random_tick(
        &mut self,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: &mut BlockStateId,
        handled: &mut bool,
    ) {
        if self.native_authoritative {
            // Any block the hook writes moves the world's revision on.
            let revision = self.world.revision;
            self.native_random_tick(ticks, self.dimension, pos, *state, handled);
            if !*handled && self.world.revision != revision {
                *state = self.block_state(pos);
            }
        }
    }
    fn before_on_place(
        &mut self,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: &mut BlockStateId,
        old: BlockStateId,
        moved: bool,
        handled: &mut bool,
    ) {
        if self.native_authoritative
            && api_values::block_state::block_listens(mod_api::HookId::OnPlace, *state)
        {
            // Any block the hook writes moves the world's revision on.
            let revision = self.world.revision;
            self.native_on_place(
                ticks,
                native_hooks::OnPlaceCall {
                    dimension: self.dimension,
                    pos,
                    state: *state,
                    old,
                    moved,
                    handled,
                },
            );
            if !*handled && self.world.revision != revision {
                *state = self.block_state(pos);
            }
        }
    }
    fn before_tick_block(
        &mut self,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: &mut BlockStateId,
        handled: &mut bool,
    ) {
        if self.native_authoritative {
            // Any block the hook writes moves the world's revision on.
            let revision = self.world.revision;
            self.native_tick_block(ticks, self.dimension, pos, *state, handled);
            if !*handled && self.world.revision != revision {
                *state = self.block_state(pos);
            }
        }
    }
    fn before_update_shape(
        &self,
        ticks: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
        direction: Direction,
        neighbour_pos: BlockPos,
        neighbour: BlockStateId,
        new: &mut Option<BlockStateId>,
    ) {
        if self.native_authoritative {
            self.native_update_shape(
                ticks,
                native_hooks::UpdateShapeCall {
                    dimension: self.dimension,
                    pos,
                    state,
                    direction,
                    neighbour_pos,
                    neighbour,
                    new,
                },
            );
        }
    }
    fn placement_source(&self, context: &PlacementContext) -> Option<PlacementSource> {
        if !self.native_authoritative
            || !mod_api::__private::item_listens(mod_api::HookId::PlacementContext, &context.item)
        {
            return None;
        }
        let mut answer = None;
        self.native_placement_context(self.dimension, context, &mut answer);
        match answer? {
            mod_api::PlacementSource::Player {
                yaw,
                pitch,
                sneaking,
            } if yaw.is_finite() && pitch.is_finite() => Some(PlacementSource::Player {
                yaw,
                pitch,
                sneaking,
            }),
            mod_api::PlacementSource::Directional { direction } => {
                Some(PlacementSource::Directional { direction })
            }
            _ => None,
        }
    }
    fn before_can_be_replaced(
        &self,
        ticks: &Ticks,
        pos: BlockPos,
        state: BlockStateId,
        context: &PlacementContext,
        replaceable: &mut Option<bool>,
    ) {
        // Asked on both sides, as vanilla asks `BlockBehaviour.canBeReplaced`.
        if crate::game::api_values::block_state::block_listens(
            mod_api::HookId::CanBeReplaced,
            state,
        ) {
            let key = (pos.x, pos.y, pos.z);
            let block_entity = self
                .api_level
                .zip(self.world.block_entities.generation(&key))
                .map(|(level, generation)| {
                    mod_api::__private::game::block_entity_ref(
                        level,
                        [pos.x, pos.y, pos.z],
                        generation,
                    )
                });
            super::mod_api_host::LevelView::new(self, ticks).native_can_be_replaced(
                native_hooks::CanBeReplacedCall {
                    dimension: self.dimension,
                    pos,
                    state,
                    block_entity,
                    context,
                    stack: self.placed_stack.as_ref(),
                    replaceable,
                },
            );
        }
    }
    #[allow(clippy::option_option)]
    fn before_state_for_placement(
        &self,
        ticks: &Ticks,
        state: BlockStateId,
        context: &PlacementContext,
        fluid: FluidState,
        answer: &mut Option<Option<BlockStateId>>,
    ) {
        // Asked on both sides, as vanilla asks `Block.getStateForPlacement`: a
        // remote client predicts placement with any local mod part for the block.
        if let Some(fluid) = native_world_read::api_fluid_state(fluid) {
            super::mod_api_host::LevelView::new(self, ticks).native_state_for_placement(
                self.dimension,
                state,
                context,
                fluid,
                answer,
            );
        }
    }
    fn before_can_survive(
        &self,
        ticks: &Ticks,
        pos: BlockPos,
        state: BlockStateId,
        survives: &mut Option<bool>,
    ) {
        // Asked on both sides, as vanilla asks `BlockBehaviour.canSurvive`: a
        // remote client predicts placement survival with any local mod part.
        super::mod_api_host::LevelView::new(self, ticks).native_can_survive(
            self.dimension,
            pos,
            state,
            survives,
        );
    }
    fn before_can_sustain_plant(
        &self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: BlockPos,
        sustains: &mut Option<bool>,
    ) {
        if self.native_authoritative {
            self.native_can_sustain_plant(self.dimension, state, ground, ground_pos, sustains);
        }
    }
    fn asks_is_fertile(&self) -> bool {
        self.native_authoritative && mod_api::__private::has_scoped_hook(mod_api::HookId::IsFertile)
    }
    fn before_is_fertile(&self, state: BlockStateId, pos: BlockPos, fertile: &mut bool) {
        self.native_is_fertile(self.dimension, state, pos, fertile);
    }
    fn asks_can_be_hydrated(&self, state: BlockStateId) -> bool {
        self.native_authoritative
            && crate::game::api_values::block_state::block_listens(
                mod_api::HookId::CanBeHydrated,
                state,
            )
    }
    fn before_can_be_hydrated(
        &self,
        state: BlockStateId,
        pos: BlockPos,
        fluid: FluidState,
        fluid_pos: BlockPos,
        hydrates: &mut Option<bool>,
    ) {
        if let Some(fluid) = native_world_read::api_fluid_state(fluid) {
            self.native_can_be_hydrated(self.dimension, state, pos, fluid, fluid_pos, hydrates);
        }
    }
    fn before_may_place_on(
        &self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: BlockPos,
        may: &mut Option<bool>,
    ) {
        if self.native_authoritative {
            self.native_may_place_on(self.dimension, state, ground, ground_pos, may);
        }
    }
    fn is_client_side(&self) -> bool {
        self.client_side
    }
    fn is_valid_bonemeal_target(&self, pos: BlockPos, state: BlockStateId) -> Option<bool> {
        // Asked on both sides, as vanilla asks `isValidBonemealTarget`: a
        // client predicts the use with it. Only a mod answers.
        let mut valid = None;
        self.native_is_valid_bonemeal_target(self.dimension, pos, state, &mut valid);
        valid
    }
    fn is_bonemeal_success(&mut self, pos: BlockPos, state: BlockStateId) -> bool {
        let mut success = false;
        if self.native_authoritative {
            self.native_is_bonemeal_success(self.dimension, pos, state, &mut success);
        }
        success
    }
    fn perform_bonemeal(&mut self, ticks: &mut Ticks, pos: BlockPos, state: BlockStateId) {
        if self.native_authoritative {
            self.native_perform_bonemeal(ticks, self.dimension, pos, state);
        }
    }
    fn before_fire_odds(
        &self,
        state: BlockStateId,
        pos: BlockPos,
        face: Direction,
        odds: &mut Option<(i32, i32)>,
    ) {
        self.answer_fire_odds(state, pos, face, odds);
    }
    fn before_is_fire_source(&self, state: BlockStateId, pos: BlockPos, source: &mut Option<bool>) {
        self.answer_is_fire_source(state, pos, source);
    }
    fn before_ignited_by_lava(
        &self,
        state: BlockStateId,
        pos: BlockPos,
        face: Direction,
        ignites: &mut Option<bool>,
    ) {
        self.answer_ignited_by_lava(state, pos, face, ignites);
    }
    fn on_caught_fire(
        &mut self,
        ticks: &mut Ticks,
        state: BlockStateId,
        pos: BlockPos,
        face: Direction,
    ) {
        self.caught_fire(ticks, state, pos, face);
    }
    fn before_smoke_source(&self, state: BlockStateId, smoke: &mut Option<bool>) {
        self.answer_smoke_source(state, smoke);
    }
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.world.world_surface(x, z, |s| self.facts.is_air(s))
    }
    fn precipitation(&self, pos: BlockPos) -> Option<horizon_world::level::Precipitation> {
        self.behaviours.precipitation_info(self, pos)
    }
    fn is_raining_at(&self, pos: BlockPos) -> bool {
        self.behaviours.is_raining_at(self, pos)
    }
    /// `getEntitiesWithContainerOpen` is not empty: a player or guest has the
    /// container open, or a copper golem has the chest open
    /// (`CopperGolem.hasContainerOpen`).
    fn container_open(&self, pos: BlockPos) -> bool {
        let key = (pos.x, pos.y, pos.z);
        self.open_containers.contains(&key) || self.golem_chests.contains(&key)
    }
    /// `getBlockEntity(pos) instanceof Container` for
    /// `JukeboxBlockEntity.isInPlaylistMode`, mirroring `Containers::view`'s
    /// block-entity test.
    fn block_entity_is_container(&self, pos: BlockPos) -> bool {
        let key = (pos.x, pos.y, pos.z);
        match self.world.block_entities.get(&key) {
            Some(BlockEntity::Mod(m)) => {
                !m.id().is_empty()
                    && self
                        .world
                        .block_entities
                        .mod_container(self.world.block(pos.x, pos.y, pos.z).0)
                        .is_some()
            }
            Some(entity) => {
                let state = self.world.block(pos.x, pos.y, pos.z);
                !entity.slots().is_empty()
                    && self
                        .registry
                        .state(state)
                        .is_none_or(|s| s.name != horizon_client::containers::ENDER_CHEST)
            }
            None => false,
        }
    }
    /// `ContainerOpenersCounter.recheckOpeners` for the block entity at `pos`,
    /// through `ChestBlock.tick`, `EnderChestBlock.tick` and `BarrelBlock.tick`:
    /// the count a recount of the players with that container open finds, and
    /// the count it replaces. Only the block entities that keep a counter and
    /// a scheduled recheck answer; anything else is `None`.
    fn recheck_container_openers(&mut self, pos: BlockPos) -> Option<(i32, i32)> {
        use horizon_world::level::classes::Class;
        let data = self.behaviours.data(self.world.block(pos.x, pos.y, pos.z));
        if !(data.is(Class::Chest) || data.is(Class::EnderChest) || data.is(Class::Barrel)) {
            return None;
        }
        Some(crate::game::block_entity_anims::recheck_opener_count(
            self.lid_openers,
            self.open_containers,
            (pos.x, pos.y, pos.z),
        ))
    }

    fn block_entity_analog_signal(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        direction: Direction,
    ) -> i32 {
        if let Some(s) = self.registry.state(state)
            && s.name == "minecraft:detector_rail"
        {
            return self.detector_rail_signal(
                pos,
                s.properties.get("powered").is_some_and(|v| v == "true"),
            );
        }
        if let Some(signal) = command_blocks::analog_signal(self.world, (pos.x, pos.y, pos.z)) {
            return signal;
        }
        if let Some(signal) = sculk::sensor_signal(self.world, self.behaviours, state, pos) {
            return signal;
        }
        if let Some((_, comparator)) = jukebox::jukebox_signals(self.world, self.items, pos) {
            return comparator;
        }
        if let Some(signal) = creaking::heart_signal(self.world, pos) {
            return if self.registry.state(state).is_some_and(|s| {
                s.properties
                    .get("creaking_heart_state")
                    .is_some_and(|v| v == "uprooted")
            }) {
                0
            } else {
                signal
            };
        }
        if let Some(signal) = books::lectern_signal(self.world, self.registry, state, pos) {
            return signal;
        }
        if let Some(signal) =
            machines::shelf_signal(self.world, self.registry, state, pos, direction)
        {
            return signal;
        }
        machines::container_signal(self, pos)
    }
    fn item_frame_analog_output(&self, pos: BlockPos, facing: Direction) -> Option<i32> {
        let mut frames = self
            .item_frames
            .iter()
            .filter(|f| f.pos == [pos.x, pos.y, pos.z] && f.facing == facing as u8);
        let frame = frames.next().filter(|_| frames.next().is_none())?;
        // ItemFrame.getAnalogOutput.
        Some(
            frame
                .item
                .as_ref()
                .map_or(0, |_| i32::from(frame.rotation % 8) + 1),
        )
    }
    fn block_entity_signal(
        &self,
        pos: BlockPos,
        state: BlockStateId,
        _direction: Direction,
    ) -> i32 {
        native_level_signals::block_entity_signal(
            self.world,
            self.registry,
            self.items,
            self.lid_openers,
            pos,
            state,
        )
    }
    fn biome_name(&self, pos: BlockPos) -> Option<&str> {
        let chunk = self.world.visible_chunk(pos.x >> 4, pos.z >> 4)?;
        Some(&self.biomes.get(chunk.biome(pos.x, pos.y, pos.z)).name)
    }
    fn biome_temperature(
        &self,
        pos: BlockPos,
    ) -> Option<horizon_world::worldgen::biome_temperature::BiomeTemperatureSettings> {
        let chunk = self.world.visible_chunk(pos.x >> 4, pos.z >> 4)?;
        Some(
            self.biomes
                .get(chunk.biome(pos.x, pos.y, pos.z))
                .temperature_settings(),
        )
    }
    fn world_seed(&self) -> i64 {
        self.seed
    }
    fn day_time(&self) -> i64 {
        self.world.day_time
    }
    fn game_rules(&self) -> horizon_world::level::GameRules {
        self.rules
    }
    fn difficulty(&self) -> i32 {
        self.difficulty
    }
    /// `ServerLevel.canSpreadFireAround`: a player (not a spectator) closer
    /// than the `fire_spread_radius_around_player` rule to the block's corner
    /// (`ChunkMap.anyPlayerCloseEnoughTo`); -1 spreads everywhere.
    fn can_spread_fire_around(&self, pos: BlockPos) -> bool {
        self.player_near_fire(pos)
    }
    fn increased_fire_burnout(&self, pos: BlockPos) -> bool {
        self.biome_burns_out_fire(pos)
    }
    /// `CREAKING_ACTIVE` at `pos` through the level dimension's gameplay
    /// environment (dimension, biome and timeline layers), each timeline on
    /// the clock it names, from the level's own clock totals.
    fn creaking_active(&self, pos: BlockPos) -> Option<bool> {
        let noise = self
            .world
            .visible_chunk(pos.x >> 4, pos.z >> 4)
            .map(|c| &self.biomes.get(c.biome(pos.x, pos.y, pos.z)).attributes);
        let clock = |name: &str| {
            self.clock_times
                .iter()
                .find(|(n, _)| *n == name)
                .map(|&(_, total)| total)
                .unwrap_or(0)
        };
        match self.environment.value_at(
            "gameplay/creaking_active",
            &clock,
            (
                if self.raining { 1.0 } else { 0.0 },
                if self.thundering { 1.0 } else { 0.0 },
            ),
            noise,
            None,
        ) {
            Some(horizon_world::environment_attributes::Value::Bool(active)) => Some(active),
            _ => None,
        }
    }
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.world.block(pos.x, pos.y, pos.z)
    }
    fn cardinal_blocks(&self, pos: BlockPos) -> [BlockStateId; 6] {
        self.world.cardinal_blocks(pos.x, pos.y, pos.z)
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        // `Level.setBlock`: a server level of the Debug preset never changes.
        if self.debug && !self.client_side {
            return None;
        }
        if !self.world.loaded(pos.x, pos.z)
            || pos.y < self.world.bottom_y()
            || pos.y >= self.world.top_y()
        {
            return None;
        }
        if self.client_side {
            // What the server has a block do here (a piston's push) ends a client mod's ghosts, as
            // its block updates do.
            self.world.end_ghost([pos.x, pos.y, pos.z]);
        }
        let previous = self.world.block(pos.x, pos.y, pos.z);
        self.world
            .set_with_notification(pos.x, pos.y, pos.z, state, false)
            .ok()?;
        if self.client_side
            && previous != state
            && mod_api::__private::listened(mod_api::HookId::ClientBlockChanged)
        {
            self.client_block_changes.push((pos, previous, state));
        }
        Some(previous)
    }
    fn send_block_updated(&mut self, pos: BlockPos) {
        // `ChunkHolder.blockChanged` reads `getTickingChunk`: the chunk's full status, not the
        // simulation distance. A chunk a player sees past the simulation distance is told its
        // changes too; it is never sent again while it stays in view, so a change kept from it
        // stays missing there.
        if (self.client_side || self.tickets.loaded_ticking(pos.x >> 4, pos.z >> 4))
            && let Some(log) = &mut self.world.block_log
        {
            log.push((pos.x, pos.y, pos.z));
        }
        // Vanilla's full chunk status, as the network log above. Independent of log presence.
        if !self.client_side && self.tickets.loaded_ticking(pos.x >> 4, pos.z >> 4) {
            self.world.path_type_block_updated(pos);
        }
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.world.loaded(pos.x, pos.z)
    }
    fn min_y(&self) -> i32 {
        self.world.shape.min_y
    }
    fn max_y(&self) -> i32 {
        // Exclusive, as LevelAccess::max_y documents.
        self.world.shape.max_y()
    }
    fn random(&mut self) -> &mut horizon_core::random::LegacyRandom {
        self.native_level_random()
    }
    fn game_time(&self) -> i64 {
        self.world.game_time
    }
    fn block_light(&self, pos: BlockPos) -> i32 {
        i32::from(self.world.light(pos.x, pos.y, pos.z) & 15)
    }
    fn sky_light(&self, pos: BlockPos) -> i32 {
        i32::from(self.world.light(pos.x, pos.y, pos.z) >> 4)
    }
    fn sky_darken(&self) -> i32 {
        self.darken
    }
    fn sun_angle(&self, _pos: BlockPos) -> f32 {
        let clock = |name: &str| {
            self.clock_times
                .iter()
                .find(|(n, _)| *n == name)
                .map(|&(_, total)| total)
                .unwrap_or(0)
        };
        self.environment
            .sample(&horizon_client::environment::Sample {
                day_time: self.world.day_time,
                clock: Some(&clock),
                ..Default::default()
            })
            .sun_angle
    }
    /// `Level.environmentAttributes().getValue(EYEBLOSSOM_OPEN, pos)`: the
    /// level's full stack (dimension, biome, its timelines on their clocks)
    /// at `pos`, the one biome there (no interpolator). `TriState.DEFAULT`
    /// (no layer answers) leaves the flower as it is.
    fn eyeblossom_open(&self, pos: BlockPos) -> Option<bool> {
        use horizon_world::environment_attributes::Value;
        let noise = self
            .world
            .visible_chunk(pos.x >> 4, pos.z >> 4)
            .map(|chunk| {
                let info = self.biomes.get(chunk.biome(pos.x, pos.y, pos.z));
                self.environment
                    .biome(&info.name)
                    .unwrap_or(&info.attributes)
            });
        let clock = |name: &str| {
            self.clock_times
                .iter()
                .find(|(n, _)| *n == name)
                .map(|&(_, total)| total)
                .unwrap_or(0)
        };
        let weather = if self.world.shape.sky_light
            && !self.world.shape.has_ceiling
            && self.dimension != LevelDimension::End
        {
            self.world.weather.levels(1.0)
        } else {
            (0.0, 0.0)
        };
        match self
            .environment
            .value_at("gameplay/eyeblossom_open", &clock, weather, noise, noise)
        {
            Some(Value::TriState(state)) => state.as_bool(),
            _ => None,
        }
    }
    fn is_raining(&self) -> bool {
        self.raining
    }
    fn is_thundering(&self) -> bool {
        self.thundering
    }
    fn dimension(&self) -> LevelDimension {
        self.dimension
    }
    /// `Level.isUnobstructed`: the placed state's collision shape against the player.
    /// `Level.isUnobstructed(state, pos, CollisionContext.of(player))`: no
    /// entity that blocks building is in the state's collision shape.
    fn is_unobstructed(&self, pos: BlockPos, state: BlockStateId) -> bool {
        let player = self.player_collision.as_ref();
        let context = player.map_or_else(
            || CollisionContext::empty(false),
            |player| {
                CollisionContext::for_entity(
                    CollisionEntity {
                        identity: EntityIdentity(0),
                        kind: horizon_world::collision_context::EntityContextKind::Player,
                        y: player.y,
                        descending: player.descending,
                        main_hand: Some(CollisionItem {
                            item: &player.main_hand_item,
                            count: player.main_hand_count,
                        }),
                    },
                    false,
                )
            },
        );
        let mut scene = collisions::SceneCollisions {
            world: &*self.world,
            binding: self.collision,
            subject: player.map(|player| horizon_client::collisions::PowderSnowSubject {
                fall_distance: player.fall_distance,
                leather_boots: player.leather_boots,
                ..Default::default()
            }),
        };
        let Ok(shape) = self
            .collision
            .collision_shape_with_context(&mut scene, state, pos, &context)
        else {
            return false;
        };
        if shape.is_empty() {
            return true;
        }
        let shape = shape.moved(horizon_core::geometry::Vec3::new(
            f64::from(pos.x),
            f64::from(pos.y),
            f64::from(pos.z),
        ));
        horizon_world::entity_obstruction::is_unobstructed(
            &mut BuildingObstruction(self.building_blocker_boxes()),
            None,
            &shape,
        )
        .unwrap_or(false)
    }
    /// `ServerLevel.shouldTickBlocksAt`: only the block-ticking ticket range.
    fn should_tick_blocks_at(&self, chunk: horizon_core::position::ChunkPos) -> bool {
        self.tickets.block_ticking(chunk.x, chunk.z)
    }
    /// `ServerLevel.isPositionTickingWithEntitiesLoaded`: block ticking, a
    /// ticking chunk, and its entities loaded.
    fn is_ticking_chunk(&self, chunk: horizon_core::position::ChunkPos) -> bool {
        let in_range = scheduled_tick_in_range(
            &self.tickets,
            self.command_harness_scheduled_tick_range,
            chunk,
        );
        in_range
            && ticking_chunk(self.world, chunk.x, chunk.z)
            && !self.world.entities_pending.contains(&(chunk.x, chunk.z))
    }
    /// Entities that trigger pressure plates, tripwires, detector rails and
    /// wooden buttons: the players (the host and the LAN guests), the mobs,
    /// the minecarts and the other entities that don't ignore block triggers,
    /// and for `EntityQuery::Arrows` the arrows.
    fn count_entities(&self, area: Aabb, query: EntityQuery) -> usize {
        let hit = |(lo, hi): &([f64; 3], [f64; 3])| {
            area.intersects(Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            ))
        };
        let carts = || self.cart_boxes.iter().filter(|b| hit(b)).count();
        let others = || {
            self.crystals
                .iter()
                .map(dragon::Crystal::bounds)
                .chain(self.trigger_hooks.iter().map(|&(bounds, _)| bounds))
                .chain(self.trigger_extras.iter().copied())
                .filter(|b| area.intersects(*b))
                .count()
        };
        let arrows = || self.arrow_boxes.iter().filter(|b| hit(b)).count();
        let players = || {
            self.player_box
                .iter()
                .chain(&self.guest_boxes)
                .filter(|b| hit(b))
                .count()
        };
        match query {
            EntityQuery::Minecart => carts(),
            EntityQuery::Arrows => arrows(),
            EntityQuery::Mobs => players() + self.count_triggers::<true>(area),
            EntityQuery::Everything => players() + self.count_triggers::<false>(area) + others(),
        }
    }
    fn emit(&mut self, event: LevelEvent) {
        match event {
            // Block.dropResources draws its loot and spots right away.
            // `popResource` only drops server-side (`!level.isClientSide`):
            // a client's moveBlocks (a piston's block event) skips it.
            LevelEvent::DropResources { pos, state } if !self.client_side => {
                self.drop_resources_now(pos, state)
            }
            LevelEvent::DropResources { .. } => {}
            // `ClientLevel.playSeededSound` plays only when the excluded
            // player is this client's own: the block's `playSound(null, ...)`
            // (a piston's move, a note) reaches it from the server instead.
            LevelEvent::Sound { .. } if self.client_side => {}
            // NoteBlock.triggerEvent plays the head's sound with a null
            // player, so only the server's level plays it; a guest or a
            // remote client hears it from the sound packet.
            LevelEvent::BlockEvent {
                kind: "note_custom_sound",
                ..
            } if self.client_side => {}
            // Block.popResource of the block's own item (tall flowers, flower beds).
            LevelEvent::BlockEvent {
                pos,
                state,
                kind: "pop_block_item",
            } => self.pop_block_item(pos, state),
            // ComposterBlock.extractProduce: bone meal above the composter.
            LevelEvent::Player {
                pos,
                effect: PlayerEffect::DropItem(item),
                ..
            } => self.pop_above(pos, item),
            // Picking a sweet berry bush or cave vines: the harvest loot,
            // popped before the pick sound draws its pitch.
            LevelEvent::Player {
                pos,
                state,
                effect: PlayerEffect::InteractLoot(table),
            } => self.drop_interact_loot(pos, state, table),
            event => self.events.push(event),
        }
    }
    fn has_mod_block_entity(&self, pos: BlockPos) -> bool {
        // Asked on every block change: no lookup until a mod block entity exists.
        self.world.block_entities.has_mods()
            && matches!(
                self.world.block_entities.get(&(pos.x, pos.y, pos.z)),
                Some(BlockEntity::Mod(_))
            )
    }
    fn adjust_piston_carries_block_entity(
        &self,
        pos: BlockPos,
        state: BlockStateId,
    ) -> Option<bool> {
        self.piston_carries_block_entity(pos, state)
    }
    fn piston_block_entity_carriable(&self, pos: BlockPos, state: BlockStateId) -> bool {
        self.block_entity_carriable(pos, state)
    }
    fn carry_block_entity(&mut self, from: BlockPos, to: BlockPos) {
        self.carry_mod_block_entity(from, to);
    }
    fn land_block_entity(&mut self, pos: BlockPos) -> bool {
        self.land_carried_block_entity(pos)
    }
    fn discard_carried_block_entity(&mut self, pos: BlockPos) {
        self.world
            .block_entities
            .discard_carried(&(pos.x, pos.y, pos.z));
    }
    /// `ShulkerBoxBlockEntity.isClosed`: the lid state the block-entity tick
    /// copied from `be_anims` (`ShulkerBoxBlock.getBlockSupportShape`).
    fn shulker_is_closed(&self, pos: BlockPos) -> Option<bool> {
        self.world
            .shulkers
            .get(&[pos.x, pos.y, pos.z])
            .map(|s| s.status == horizon_client::block_entity_anim::ShulkerStatus::Closed)
    }
    fn shulker_lid_progress(&self, pos: BlockPos) -> Option<f32> {
        self.world
            .shulkers
            .get(&[pos.x, pos.y, pos.z])
            .map(|s| s.progress)
    }
    fn remove_block_entity(&mut self, pos: BlockPos, old: BlockStateId, side_effects: bool) -> u8 {
        if let Some(change) = &mut self.command_block_transition
            && change.preserve(self.world, pos, old)
        {
            // Returning 0 skips remove_entity's side effects once; command blocks have no contents or drops.
            return 0;
        }
        use horizon_client::block_entity_types::{WATER_CAULDRON, type_for};
        // A cauldron action may already have put the incoming holder in storage
        // so the mod could fill it within the savepoint. It is not the old holder.
        let key = (pos.x, pos.y, pos.z);
        if self.facts.get(old).name.as_ref() == "minecraft:cauldron"
            && self.facts.get(self.block_state(pos)).name.as_ref() == WATER_CAULDRON
            && matches!(self.world.block_entities.get(&key), Some(BlockEntity::Mod(entity))
                if Some(entity.id()) == type_for(WATER_CAULDRON))
        {
            return 0;
        }
        self.remove_entity(pos, old, side_effects)
    }
    fn load_block_entity(&mut self, pos: BlockPos, nbt: horizon_core::nbt::Compound) {
        self.install_block_entity(pos, nbt, None);
    }
    fn can_write_mod_feature(&self, pos: BlockPos) -> bool {
        !self.client_side && !self.debug && self.is_loaded(pos)
    }
    fn load_feature_block_entity(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        nbt: horizon_core::nbt::Compound,
    ) {
        self.install_block_entity(pos, nbt, Some(state));
    }
    fn create_feature_spawner(&mut self, pos: BlockPos, nbt: horizon_core::nbt::Compound) {
        // Guard at the owner/insert boundary as well as the live feature sink.
        // Existing entries of every class retain the prior no-op behavior.
        if self
            .registry
            .state(self.world.block(pos.x, pos.y, pos.z))
            .is_none_or(|state| state.name != "minecraft:spawner")
            || self
                .world
                .block_entities
                .contains_key(&(pos.x, pos.y, pos.z))
        {
            return;
        }
        self.load_block_entity(pos, nbt);
    }
    fn set_command_block_powered(&mut self, pos: BlockPos, powered: bool) -> Option<(bool, bool)> {
        command_blocks::set_powered(self.world, self.registry, (pos.x, pos.y, pos.z), powered)
    }
    /// `PotentSulfurBlockEntity.resetCountdown`.
    fn reset_potent_sulfur_countdown(&mut self, pos: BlockPos) {
        if let Some(BlockEntity::PotentSulfur(sulfur)) =
            self.world.block_entities.get_mut(&(pos.x, pos.y, pos.z))
        {
            sulfur.waiting_countdown = -1;
        }
    }
}

#[cfg(test)]
mod command_harness_tick_range_tests {
    use super::scheduled_tick_in_range;
    use horizon_client::ticket_levels::{ChunkTickets, Sources};
    use horizon_core::position::ChunkPos;

    #[test]
    fn command_harness_bounds_scheduled_ticks_without_changing_random_ticks() {
        let mut manager = ChunkTickets::default();
        manager.update(Some(Sources {
            players: vec![(0, 0)],
            view_distance: 8,
            simulation_distance: 2,
            ..Sources::default()
        }));
        let tickets = manager.levels();

        assert!(scheduled_tick_in_range(&tickets, true, ChunkPos::new(2, 0)));
        assert!(!scheduled_tick_in_range(
            &tickets,
            true,
            ChunkPos::new(3, 0)
        ));
        assert!(scheduled_tick_in_range(
            &tickets,
            false,
            ChunkPos::new(3, 0)
        ));
        assert!(tickets.random_ticking(2, 0));
        assert!(!tickets.random_ticking(3, 0));
    }
}
