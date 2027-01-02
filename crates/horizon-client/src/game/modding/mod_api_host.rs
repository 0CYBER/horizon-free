use super::Game;
use super::api_values::{TryIntoApi, TryIntoEngine};
use super::attachment_sync::server_attachment_listener;
use horizon_client::health::HitWrite;
use mod_api::{AttachmentAccess, BlockPos, Direction};
use {
    horizon_mod_runtime::attachments::{ATTACHMENTS_KEY, attachment_compound},
    horizon_world::level::Ticks,
};

fn world_attachments(
    world: &mut horizon_client::world::World,
    holder: mod_api::Holder,
) -> Result<&mut mod_api::Attachments, mod_api::AttachmentError> {
    use mod_api::{AttachmentError, Holder};
    if holder == Holder::Level {
        return Ok(&mut world.attachments);
    }
    if let Holder::BlockEntity([x, y, z]) = holder {
        let pos = (x, y, z);
        let chunk = world
            .chunks
            .get(&(x >> 4, z >> 4))
            .ok_or(AttachmentError::MissingHolder)?;
        attachment_compound(
            chunk
                .saved
                .as_ref()
                .and_then(|e| e.block_entity_sources.iter().find(|(p, _)| *p == pos))
                .and_then(|(_, tag)| tag.get(ATTACHMENTS_KEY)),
        )?;
        let map = world
            .block_entities
            .attachments_mut(pos)
            .ok_or(AttachmentError::MissingHolder)?;
        // The chunk was found above, so its data is loaded for setDirty.
        world.modified.insert((x >> 4, z >> 4));
        return Ok(map);
    }
    let Holder::Chunk([x, z]) = holder else {
        return Err(AttachmentError::MissingHolder);
    };
    let map = world.chunks.attachments_mut(&(x, z))?;
    // attachments_mut required the chunk, so its data is loaded for setDirty.
    world.modified.insert((x, z));
    Ok(map)
}

impl Game<'_> {
    /// Attachment membership uses physical presence (except removed mobs), not the
    /// command resolver's pending-removal masks. Limit resolution to this level.
    fn attachment_entity_exists(&self, id: u32) -> bool {
        use horizon_client::join_seq::residency::table::EntityLookup;
        matches!(
            self.resident_entities
                .table
                .borrow_mut()
                .entity_lookup(&self.dim.key(), id, |at| {
                    use horizon_client::join_seq::residency::Kind;
                    match at.owner.kind {
                        Kind::Hook | Kind::Player => self
                            .locate_specialized_resident_owner(at)
                            .map(|mut source| {
                                // Hooks were counted by physical presence, regardless of pending
                                // removals. Players were not, but must still validate their row.
                                source.value.1 = at.owner.kind == Kind::Hook;
                                source
                            }),
                        _ => self.locate_resident_attachment_owner(at),
                    }
                }),
            EntityLookup::Found {
                value: (_, true),
                ..
            }
        )
    }

    /// Object ownership for persistence cleanup, never a level-query membership set.
    pub(super) fn retained_entity_ids(&self) -> std::collections::HashSet<u32> {
        let mut retained = self.live_entity_ids();
        retained.extend(self.waiting_pearl_ids());
        retained.extend(self.persist.off_level.keys().copied());
        retained
    }

    /// The attachments of entities that left the level, dropped: each tick
    /// while any entity has some. Only those entities are looked at, and
    /// nothing else of the entities' memory changes.
    pub(super) fn prune_entity_attachments(&mut self) {
        let alive = self.retained_entity_ids();
        let gone: Vec<u32> = self
            .persist
            .uuids
            .keys()
            .copied()
            .filter(|id| self.entity_attachments.contains_key(id) && !alive.contains(id))
            .collect();
        for id in gone {
            self.forget_entity_initialization(mod_api::Holder::Entity(id));
            self.entity_attachments.remove(&id);
        }
    }

    /// A local `Hud.setOverlayMessage`, not a server action or packet.
    pub(in crate::game) fn show_action_bar(&mut self, line: horizon_client::text::Text) {
        if self.native_window() && self.lan_acting.is_none() {
            self.titles.set_overlay(line, false);
        }
    }

    pub(super) fn native_authoritative(&self) -> bool {
        self.is_logical_server()
    }

    /// Access a holder's attachment map, to lend to a mod: a server's, whose
    /// synced changes are sent at the pass's end, or a client's copy of what
    /// its server synced.
    pub(super) fn attachment_map(
        &mut self,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> Result<&mut mod_api::Attachments, mod_api::AttachmentError> {
        if matches!(holder, mod_api::Holder::OriginalPlayer(_)) {
            return self.attachment_slot(holder, access);
        }
        if self.client_attachment_entity_exists(holder) {
            self.initialize_entity_on_access(holder);
        }
        if self.native_authoritative() {
            self.world.attachment_syncs.insert(holder);
            return self.attachment_map_quiet(holder, access);
        }
        let Some(remote) = self.remote.as_mut() else {
            return Err(mod_api::AttachmentError::MissingHolder);
        };
        remote.attachments.entry(holder).or_default();
        self.bind_remote_attachment(holder);
        let remote = self.remote.as_mut().unwrap();
        Ok(remote.attachments.get_mut(&holder).unwrap())
    }

    /// `attachment_map` without recording the holder for the sync. Inside a transaction, the
    /// map is kept as it was on its first access, so an abort puts it back.
    pub(super) fn attachment_map_quiet(
        &mut self,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> Result<&mut mod_api::Attachments, mod_api::AttachmentError> {
        if matches!(holder, mod_api::Holder::OriginalPlayer(_)) {
            return self.attachment_slot(holder, access);
        }
        if !self.native_authoritative() {
            return Err(mod_api::AttachmentError::MissingHolder);
        }
        self.journal_attachments(holder);
        self.attachment_slot(holder, access)
    }

    /// Bind first-store contents to their real owner, including writes made before
    /// insertion by EntityConstructing listeners. Never invent a temporary owner.
    pub(in crate::game) fn bind_resident_entity_attachments(
        &mut self,
        id: u32,
    ) -> Result<(), mod_api::AttachmentError> {
        use mod_api::AttachmentError;
        let id = std::num::NonZeroU32::new(id).ok_or(AttachmentError::MissingHolder)?;
        if matches!(
            self.with_resident_slot(&self.dim.key(), id, |slot| slot.is_bound()),
            super::entity_residency::SlotAccess::Done(true)
        ) {
            return Ok(());
        }
        if !matches!(
            self.server_resident_entity(id.get()),
            horizon_client::join_seq::residency::table::EntityLookup::Found {
                value: super::commands::Target::Mob(_)
                    | super::commands::Target::Painting(_)
                    | super::commands::Target::DragonPart(_)
                    | super::commands::Target::General(_),
                ..
            }
        ) {
            return Ok(());
        }
        if !self.entity_attachments.contains_key(&id.get()) {
            return Ok(());
        }
        // Cleanup owns per-level UUID metadata, while attachment maps are global.
        // Record the actual part identity so its level alone retires its map.
        if self.level_dragon_part(id.get()).is_some() {
            let uuid = self.uuid_for(id.get());
            self.persist.uuids.insert(id.get(), uuid);
        }
        let level = self
            .level(self.dim.id())
            .ok_or(AttachmentError::MissingHolder)?;
        let holder =
            mod_api::AttachmentHolder::Entity(mod_api::EntityRef::new(level.epoch(), id.get()));
        let index = self.attachment_indexes.entry(self.dim).or_default().clone();
        let mut map = self.entity_attachments.remove(&id.get()).unwrap();
        self.with_resident_slot(&self.dim.key(), id, |slot| {
            if !slot.is_bound() {
                slot.bind(&mut map, &index, holder);
            }
        });
        self.entity_attachments.insert(id.get(), map);
        Ok(())
    }

    /// Where `holder`'s attachment map lives now: an entity's by its object ID, a player's where
    /// their state is (swapped in for a guest's turn, or kept beside), the world's others.
    pub(super) fn attachment_slot(
        &mut self,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> Result<&mut mod_api::Attachments, mod_api::AttachmentError> {
        use mod_api::AttachmentError;
        if let mod_api::Holder::Entity(id) = holder {
            if self.entity_initialization.active != Some(holder) {
                use super::entity_residency::SlotAccess;
                use horizon_client::join_seq::residency::Kind;
                let id = std::num::NonZeroU32::new(id).ok_or(AttachmentError::MissingHolder)?;
                match self.with_resident_slot(&self.dim.key(), id, |_| ()) {
                    SlotAccess::Done(()) => {}
                    SlotAccess::Taken => return Err(AttachmentError::HolderBusy),
                    SlotAccess::Missing => return Err(AttachmentError::MissingHolder),
                    SlotAccess::UnsupportedKind(kind) => {
                        let name = match kind {
                            Kind::Mob => "mob",
                            Kind::Item => "item",
                            Kind::Orb => "orb",
                            Kind::Projectile => "projectile",
                            Kind::Stand => "armorstand",
                            Kind::Frame => "itemframe",
                            Kind::Painting => "painting",
                            Kind::Boat => "boat",
                            Kind::Cart => "minecart",
                            Kind::Other => "other",
                            Kind::Fangs => "fangs",
                            Kind::Crystal => "crystal",
                            Kind::Dragon => "dragon",
                            Kind::Tnt => "tnt",
                            Kind::Falling => "falling",
                            Kind::Rocket => "rocket",
                            Kind::Trident => "trident",
                            Kind::Spawner => "spawner",
                            Kind::Cloud => "cloud",
                            Kind::Cushion => "cushion",
                            Kind::Knot => "knot",
                            Kind::Player => "player",
                            Kind::Hook => "hook",
                            Kind::General => "general",
                            Kind::DragonPart => "dragonpart",
                        };
                        return Err(AttachmentError::UnsupportedHolder(name));
                    }
                }
            }
            if self.entity_initialization.active != Some(holder)
                && !self.attachment_entity_exists(id)
            {
                return Err(AttachmentError::MissingHolder);
            }
            self.initialize_entity_on_access(holder);
            attachment_compound(
                self.persist
                    .raw
                    .get(&id)
                    .and_then(|tag| tag.get(ATTACHMENTS_KEY)),
            )?;
            if access == AttachmentAccess::Store
                && self
                    .persist
                    .removals
                    .contains(&super::commands::Target::Painting(id))
            {
                return Err(AttachmentError::MissingHolder);
            }
            if access == AttachmentAccess::Store
                && self.entity_initialization.active != Some(holder)
            {
                self.entity_attachments.entry(id).or_default();
                self.bind_resident_entity_attachments(id)?;
            }
            return Ok(self.entity_attachments.entry(id).or_default());
        }
        if let mod_api::Holder::OriginalPlayer(token) = holder {
            return self
                .player_state
                .originals
                .iter_mut()
                .rev()
                .find(|snapshot| snapshot.token() == token)
                .map(|snapshot| &mut snapshot.attachments)
                .ok_or(AttachmentError::MissingHolder);
        }
        if let mod_api::Holder::Player(uuid) = holder {
            let cloning = self
                .player_state
                .originals
                .iter()
                .any(|snapshot| snapshot.uuid() == uuid);
            if self.entity_initialization.active != Some(holder)
                && !cloning
                && self.lan_acting_uuid != Some(uuid)
                && self
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.holder_guest(uuid, self.dim.id()))
                    .is_none()
            {
                return Err(AttachmentError::MissingHolder);
            }
            self.initialize_entity_on_access(holder);
            if self.lan_acting_uuid == Some(uuid) {
                if access == AttachmentAccess::Store
                    && let Some(conn) = self.lan_acting
                {
                    self.bind_player_attachments(conn, true);
                }
                return Ok(&mut self.player_state.attachments);
            }
            let conn = self
                .lan
                .as_ref()
                .and_then(|host| {
                    if self.entity_initialization.active == Some(holder) || cloning {
                        host.hub.guests.iter().find(|guest| guest.uuid == uuid)
                    } else {
                        host.hub.holder_guest(uuid, self.dim.id())
                    }
                })
                .map(|guest| guest.conn)
                .ok_or(AttachmentError::MissingHolder)?;
            if self.lan_guest_swaps.contains(&conn) {
                return Err(AttachmentError::MissingHolder);
            }
            if access == AttachmentAccess::Store {
                self.bind_player_attachments(conn, true);
            }
            return Ok(self
                .lan
                .as_mut()
                .and_then(|host| host.hub.guests.attachments_mut(conn))
                .ok_or(AttachmentError::MissingHolder)?);
        }
        world_attachments(&mut self.world, holder)
    }
}

/// A level a both-side level hook reads, which knows the side it is on.
pub(super) trait SidedLevel: mod_api::LevelHost {
    fn client_side(&self) -> bool;
}

impl SidedLevel for super::GameLevel<'_> {
    fn client_side(&self) -> bool {
        horizon_world::level::LevelAccess::is_client_side(self)
    }
}

impl SidedLevel for super::native_hooks::HitLevel<'_> {
    fn client_side(&self) -> bool {
        self.0.client_side()
    }
}

impl SidedLevel for super::native_hooks::SoundView<'_> {
    fn client_side(&self) -> bool {
        self.0.client_side
    }
}

super::native_tags::impl_tags!(super::native_hooks::SoundView<'_>, level, level.0.items);

impl mod_api::LevelHost for super::native_hooks::SoundView<'_> {
    fn block_entity_data(&self, entity: mod_api::BlockEntityRef) -> Option<mod_api::Compound> {
        use mod_api::__private::game::Fields;
        let fields = entity.fields();
        if self.0.api_level != Some(fields.level) {
            return None;
        }
        let [x, y, z] = fields.position;
        let key = (x, y, z);
        if self.0.world.block_entities.generation(&key) != Some(fields.generation) {
            return Some(
                self.0
                    .world
                    .block_entities
                    .broken(&key, fields.generation)?
                    .data
                    .clone(),
            );
        }
        let entity = self.0.world.block_entities.get(&key)?;
        let facts = self.0.facts?;
        let name = &facts.get(self.0.world.block(x, y, z)).name;
        super::native_block_entity_refs::save_without_metadata(self.0.world, key, entity, name)
    }
    fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<mod_api::Compound> {
        let facts = self.0.facts?;
        let name = &facts.get(self.0.world.block(pos[0], pos[1], pos[2])).name;
        super::native_block_entity_refs::block_entity_data_at(self.0.world, name, pos)
    }
    fn block_state_id(&self, name: &str) -> Option<mod_api::BlockState> {
        super::native_block_states::parse(self.0.block_registries?, self.0.registry, name)?
            .try_into_api()
            .ok()
    }
    fn block_state_default(&self, block: mod_api::BlockKey) -> Option<mod_api::BlockState> {
        super::api_values::default_state(block)?.try_into_api().ok()
    }
    fn block_state(&self, [x, y, z]: [i32; 3]) -> Option<mod_api::BlockState> {
        self.0.world.block(x, y, z).try_into_api().ok()
    }
    fn state_block(&self, state: mod_api::BlockState) -> Option<&str> {
        self.0
            .registry
            .state(state.try_into_engine(&()).ok()?)
            .map(|s| &*s.name)
    }
    fn state_property(&self, state: mod_api::BlockState, key: &str) -> Option<&str> {
        super::native_hooks::state_property(self.0.registry, state.try_into_engine(&()).ok()?, key)
    }
    fn state_string(&self, state: mod_api::BlockState) -> Option<String> {
        self.0
            .registry
            .state(state.try_into_engine(&()).ok()?)
            .map(super::native_block_states::serialize)
    }
    fn min_y(&self) -> i32 {
        self.0.world.shape.min_y
    }
    fn height(&self) -> i32 {
        self.0.world.shape.height
    }
    fn block_in_tag(&self, block: mod_api::BlockKey, tag: &str) -> Option<bool> {
        self.0.items?;
        super::native_world_read::block_in_tag(block, tag)
    }
    fn tags(&self) -> &dyn mod_api::Tags {
        self
    }
    fn fluid_state(&self, [x, y, z]: [i32; 3]) -> Option<mod_api::FluidState> {
        if !self.0.world.is_loaded_at(x, y, z) {
            return None;
        }
        let state = self.0.world.block(x, y, z);
        if let Some(behaviours) = self.0.behaviours {
            super::native_world_read::state_fluid(behaviours, self.0.registry, state)
        } else if let Some(fluids) = self.0.fluid_tables {
            self.0.registry.state(state)?;
            super::native_world_read::api_fluid_state(fluids.fluid(state))
        } else {
            None
        }
    }
    fn state_fluid_state(&self, state: mod_api::BlockState) -> Option<mod_api::FluidState> {
        let state = state.try_into_engine(&()).ok()?;
        if let Some(behaviours) = self.0.behaviours {
            super::native_world_read::state_fluid(behaviours, self.0.registry, state)
        } else if let Some(fluids) = self.0.fluid_tables {
            self.0.registry.state(state)?;
            super::native_world_read::api_fluid_state(fluids.fluid(state))
        } else {
            None
        }
    }
    fn fluid_in_tag(&self, fluid: &str, tag: &str) -> Option<bool> {
        Some(super::native_world_read::fluid_in_tag(
            self.0.items?,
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
        super::native_hooks::with_property(
            self.0.registry,
            state.try_into_engine(&()).ok()?,
            key,
            value,
        )?
        .try_into_api()
        .ok()
    }
    fn brightness(&self, layer: mod_api::LightLayer, pos: [i32; 3]) -> i32 {
        super::native_level_refs::world_brightness(self.0.world, layer, pos)
    }
    fn raw_brightness(&self, pos: [i32; 3], sky_darken: i32) -> i32 {
        self.brightness(mod_api::LightLayer::Block, pos)
            .max(self.brightness(mod_api::LightLayer::Sky, pos) - sky_darken)
    }
    fn is_loaded(&self, [x, y, z]: [i32; 3]) -> bool {
        self.0.world.is_loaded_at(x, y, z)
    }
    fn is_raining_at(&self, pos: [i32; 3]) -> bool {
        let (Some(facts), Some(biomes), Some(behaviours)) =
            (self.0.facts, self.0.biomes, self.0.behaviours)
        else {
            return false;
        };
        super::native_level_world::is_raining_at_world(
            self.0.world,
            facts,
            biomes,
            behaviours,
            self.0.dimension,
            self.0.raining,
            pos,
        )
    }
    fn enabled_features(&self) -> mod_api::FeatureFlags {
        mod_api::FeatureFlags::new(
            self.0
                .enabled_features
                .map(std::sync::Arc::clone)
                .unwrap_or_else(|| std::sync::Arc::from([])),
        )
    }
}

pub(super) fn level_side(level: &impl SidedLevel) -> mod_api::LevelSide<'_> {
    if level.client_side() {
        mod_api::LevelSide::Client(level)
    } else {
        mod_api::LevelSide::Server(level)
    }
}

impl mod_api::LevelHost for super::GameLevel<'_> {
    fn face_sturdy(
        &self,
        pos: [i32; 3],
        face: mod_api::BlockFace,
        support: mod_api::SupportType,
    ) -> Option<bool> {
        if !self.world.is_loaded_at(pos[0], pos[1], pos[2]) {
            return None;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        super::native_entity_refs::face_sturdy_in(
            self.world,
            self.behaviours,
            self.collision,
            state,
            pos,
            face,
            support,
        )
    }
    fn is_solid_render(&self, pos: [i32; 3]) -> Option<bool> {
        if !(self.world.shape.contains_y(pos[1]) && self.world.loaded(pos[0], pos[2])) {
            return None;
        }
        Some(
            self.facts
                .get(self.world.block(pos[0], pos[1], pos[2]))
                .solid_render,
        )
    }
    fn block_entity_data(&self, entity: mod_api::BlockEntityRef) -> Option<mod_api::Compound> {
        use mod_api::__private::game::Fields;
        let fields = entity.fields();
        if self.api_level != Some(fields.level) {
            return None;
        }
        let [x, y, z] = fields.position;
        let key = (x, y, z);
        if self.world.block_entities.generation(&key) != Some(fields.generation) {
            // The block entity of the break whose `block_drops` event is running: the removal
            // took it out of the world, a read-only view of it is held until the event ends.
            return Some(
                self.world
                    .block_entities
                    .broken(&key, fields.generation)?
                    .data
                    .clone(),
            );
        }
        let entity = self.world.block_entities.get(&key)?;
        let name = &self.facts.get(self.world.block(x, y, z)).name;
        super::native_block_entity_refs::save_without_metadata(self.world, key, entity, name)
    }
    fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<mod_api::Compound> {
        let name = &self
            .facts
            .get(self.world.block(pos[0], pos[1], pos[2]))
            .name;
        super::native_block_entity_refs::block_entity_data_at(self.world, name, pos)
    }

    fn block_state_id(&self, name: &str) -> Option<mod_api::BlockState> {
        super::native_block_states::parse(self.block_registries, self.registry, name)?
            .try_into_api()
            .ok()
    }
    fn block_state_default(&self, block: mod_api::BlockKey) -> Option<mod_api::BlockState> {
        super::api_values::default_state(block)?.try_into_api().ok()
    }
    fn block_state(&self, pos: [i32; 3]) -> Option<mod_api::BlockState> {
        horizon_world::level::LevelAccess::block_state(self, BlockPos::new(pos[0], pos[1], pos[2]))
            .try_into_api()
            .ok()
    }
    fn state_block(&self, state: mod_api::BlockState) -> Option<&str> {
        self.native_state_block(state.try_into_engine(&()).ok()?)
    }
    fn state_property(&self, state: mod_api::BlockState, key: &str) -> Option<&str> {
        self.native_state_property(state.try_into_engine(&()).ok()?, key)
    }
    fn state_string(&self, state: mod_api::BlockState) -> Option<String> {
        self.registry
            .state(state.try_into_engine(&()).ok()?)
            .map(super::native_block_states::serialize)
    }
    fn min_y(&self) -> i32 {
        self.world.shape.min_y
    }
    fn height(&self) -> i32 {
        self.world.shape.height
    }
    fn block_in_tag(&self, block: mod_api::BlockKey, tag: &str) -> Option<bool> {
        self.block_tables.tag_items?;
        super::native_world_read::block_in_tag(block, tag)
    }
    fn tags(&self) -> &dyn mod_api::Tags {
        self
    }
    fn block_states(&self) -> mod_api::BlockStates<'_> {
        mod_api::BlockStates::of(&self.block_tables)
    }
    fn fluid_state(&self, pos: [i32; 3]) -> Option<mod_api::FluidState> {
        let [x, y, z] = pos;
        if !(self.world.shape.contains_y(y) && self.world.loaded(x, z)) {
            return None;
        }
        super::native_world_read::state_fluid(
            self.behaviours,
            self.registry,
            self.world.block(x, y, z),
        )
    }
    fn state_fluid_state(&self, state: mod_api::BlockState) -> Option<mod_api::FluidState> {
        super::native_world_read::state_fluid(
            self.behaviours,
            self.registry,
            state.try_into_engine(&()).ok()?,
        )
    }
    fn fluid_in_tag(&self, fluid: &str, tag: &str) -> Option<bool> {
        Some(super::native_world_read::fluid_in_tag(
            self.block_tables.tag_items?,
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
        self.native_state_with_property(state.try_into_engine(&()).ok()?, key, value)?
            .try_into_api()
            .ok()
    }
    fn brightness(&self, layer: mod_api::LightLayer, pos: [i32; 3]) -> i32 {
        super::native_level_refs::world_brightness(self.world, layer, pos)
    }
    fn raw_brightness(&self, pos: [i32; 3], sky_darken: i32) -> i32 {
        horizon_world::level::raw_brightness(
            self,
            BlockPos::new(pos[0], pos[1], pos[2]),
            sky_darken,
        )
    }
    fn is_loaded(&self, pos: [i32; 3]) -> bool {
        self.world.is_loaded_at(pos[0], pos[1], pos[2])
    }
    fn is_raining_at(&self, pos: [i32; 3]) -> bool {
        self.world.is_loaded_at(pos[0], pos[1], pos[2])
            && self
                .behaviours
                .is_raining_at(self, BlockPos::new(pos[0], pos[1], pos[2]))
    }
    fn enabled_features(&self) -> mod_api::FeatureFlags {
        mod_api::FeatureFlags::new(self.enabled_features.clone())
    }
    fn has_item_capability(&self, pos: [i32; 3], side: Option<mod_api::Direction>) -> Option<bool> {
        crate::game::machines::native_items::world_has_item_capability(
            self.world,
            self.registry,
            self.api_level,
            self,
            pos,
            side,
        )
    }
    fn collision_shape(&self, pos: [i32; 3]) -> Option<Vec<[f64; 6]>> {
        super::native_state_shapes::loaded_collision_boxes(self.world, self.collision, pos)
    }
    fn can_see_sky(&self, pos: [i32; 3]) -> Option<bool> {
        Some(super::native_viewed_levels::world_can_see_sky(
            self.world, pos,
        ))
    }
}

impl mod_api::AttachmentHost for Game<'_> {
    fn attachments(
        &mut self,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> Result<&mut mod_api::Attachments, mod_api::AttachmentError> {
        self.attachment_map(holder, access)
    }
    fn attachment_listener(&self, namespace: &str) -> Option<&'static str> {
        if !self.native_authoritative() {
            return None;
        }
        server_attachment_listener(namespace)
    }
}

impl mod_api::AttachmentHost for super::GameLevel<'_> {
    fn attachments(
        &mut self,
        holder: mod_api::Holder,
        _: AttachmentAccess,
    ) -> Result<&mut mod_api::Attachments, mod_api::AttachmentError> {
        if !self.native_authoritative {
            return Err(mod_api::AttachmentError::MissingHolder);
        }
        self.world.attachment_syncs.insert(holder);
        world_attachments(self.world, holder)
    }
    fn attachment_listener(&self, namespace: &str) -> Option<&'static str> {
        server_attachment_listener(namespace)
    }
}

impl mod_api::LevelRandomHost for super::GameLevel<'_> {
    fn is_client_side(&self) -> bool {
        horizon_world::level::LevelAccess::is_client_side(self)
    }
    fn attachments(&mut self) -> &mut dyn mod_api::AttachmentStore {
        self
    }
    fn random(&mut self) -> Option<mod_api::LegacyRandom> {
        Some(self.native_level_random().clone())
    }
    fn set_random(&mut self, random: mod_api::LegacyRandom) -> bool {
        *self.native_level_random() = random;
        true
    }
}

impl mod_api::LevelHost for super::native_hooks::HitLevel<'_> {
    fn block_state_id(&self, name: &str) -> Option<mod_api::BlockState> {
        super::native_block_states::parse(self.0.block_registries()?, self.0.registry(), name)?
            .try_into_api()
            .ok()
    }
    fn block_state_default(&self, block: mod_api::BlockKey) -> Option<mod_api::BlockState> {
        self.0.block_registries()?;
        super::api_values::default_state(block)?.try_into_api().ok()
    }
    fn block_in_tag(&self, block: mod_api::BlockKey, tag: &str) -> Option<bool> {
        self.0.tags()?;
        super::native_world_read::block_in_tag(block, tag)
    }
    fn tags(&self) -> &dyn mod_api::Tags {
        self
    }
    fn fluid_in_tag(&self, fluid: &str, tag: &str) -> Option<bool> {
        Some(super::native_world_read::fluid_in_tag(
            self.0.tags()?,
            fluid,
            tag,
        ))
    }
    fn block_state(&self, pos: [i32; 3]) -> Option<mod_api::BlockState> {
        self.0.block(pos).try_into_api().ok()
    }
    fn state_block(&self, state: mod_api::BlockState) -> Option<&str> {
        self.0
            .registry()
            .state(state.try_into_engine(&()).ok()?)
            .map(|s| &*s.name)
    }
    fn state_property(&self, state: mod_api::BlockState, key: &str) -> Option<&str> {
        super::native_hooks::state_property(
            self.0.registry(),
            state.try_into_engine(&()).ok()?,
            key,
        )
    }
    fn state_string(&self, state: mod_api::BlockState) -> Option<String> {
        self.0
            .registry()
            .state(state.try_into_engine(&()).ok()?)
            .map(super::native_block_states::serialize)
    }
    fn min_y(&self) -> i32 {
        self.0.shape().min_y
    }
    fn height(&self) -> i32 {
        self.0.shape().height
    }
    fn state_with_property(
        &self,
        state: mod_api::BlockState,
        key: &str,
        value: &str,
    ) -> Option<mod_api::BlockState> {
        super::native_hooks::with_property(
            self.0.registry(),
            state.try_into_engine(&()).ok()?,
            key,
            value,
        )?
        .try_into_api()
        .ok()
    }
}

impl mod_api::AttachmentHost for super::native_hooks::HitLevel<'_> {
    fn attachments(
        &mut self,
        holder: mod_api::Holder,
        access: AttachmentAccess,
    ) -> Result<&mut mod_api::Attachments, mod_api::AttachmentError> {
        if self.0.client_side() {
            return Err(mod_api::AttachmentError::MissingHolder);
        }
        let _ = access;
        self.0.attachments(holder)
    }
    fn attachment_listener(&self, namespace: &str) -> Option<&'static str> {
        server_attachment_listener(namespace)
    }
    fn read_only_attachments(&self, holder: mod_api::Holder) -> Option<&mod_api::Attachments> {
        static EMPTY: std::sync::OnceLock<mod_api::Attachments> = std::sync::OnceLock::new();
        if self.0.client_side() {
            return None;
        }
        for party in [mod_api::LivingParty::Victim, mod_api::LivingParty::Causing] {
            if let Some(body) = self.living_party(party)
                && body.holder() == holder
            {
                if let Some(map) = body.attachments() {
                    return Some(map);
                }
                if let mod_api::Holder::Entity(id) = holder {
                    return Some(
                        self.0
                            .entity_attachments()
                            .and_then(|maps| maps.get(&id))
                            .unwrap_or_else(|| EMPTY.get_or_init(mod_api::Attachments::default)),
                    );
                }
            }
        }
        None
    }
}

impl mod_api::LivingReads for super::native_hooks::HitLevel<'_> {
    fn living_view_entity(&self, party: mod_api::LivingParty) -> mod_api::EntityRef {
        let id = self.living_view_id(party);
        let epoch = self.0.epoch().unwrap_or(mod_api::WorldEpoch::new(0));
        mod_api::EntityRef::new(epoch, id)
    }
    fn living_view_id(&self, party: mod_api::LivingParty) -> u32 {
        self.living_party(party)
            .map_or(0, |body| body.entity_id() as u32)
    }
    fn living_view_kind(&self, party: mod_api::LivingParty) -> Option<mod_api::EntityTypeKey> {
        let body = self.living_party(party)?;
        mod_api::__private::resolved_entity_type_key(body.kind_name())
    }
    fn living_view_holder(&self, party: mod_api::LivingParty) -> mod_api::Holder {
        self.living_party(party)
            .map_or(mod_api::Holder::Entity(0), |body| body.holder())
    }
    fn living_view_health(&self, party: mod_api::LivingParty) -> Option<f32> {
        super::native_living_body::body_health(self.living_party(party)?)
    }
    fn living_view_absorption(&self, party: mod_api::LivingParty) -> Option<f32> {
        super::native_living_body::body_absorption(self.living_party(party)?)
    }
    fn living_view_max_health(&self, party: mod_api::LivingParty) -> Option<f32> {
        super::native_living_body::body_max_health(self.living_party(party)?, self.0.attributes())
    }
    fn living_view_effect(
        &self,
        party: mod_api::LivingParty,
        effect: mod_api::EffectKey,
    ) -> Option<mod_api::ActiveEffect> {
        super::native_living_body::body_effect(self.living_party(party)?, effect)
    }
    fn living_view_effects(
        &self,
        party: mod_api::LivingParty,
    ) -> Option<Vec<mod_api::ActiveEffect>> {
        super::native_living_body::body_effects(self.living_party(party)?)
    }
    fn living_view_potion_affected(
        &self,
        party: mod_api::LivingParty,
        effect: mod_api::EffectKey,
    ) -> bool {
        self.living_party(party)
            .is_some_and(|body| super::native_living_body::body_potion_affected(body, effect))
    }
    fn living_view_attribute_value(&self, party: mod_api::LivingParty, id: &str) -> Option<f64> {
        super::native_living_body::body_attribute(
            self.living_party(party)?,
            self.0.attributes(),
            id,
            horizon_world::attribute_map::ValueKind::Computed,
        )
    }
    fn living_view_with_hand_item(
        &self,
        party: mod_api::LivingParty,
        hand: mod_api::Hand,
        read: &mut dyn FnMut(Option<&mod_api::ItemStack>),
    ) {
        let stack = self
            .living_party(party)
            .and_then(|body| super::native_living_body::body_hand_item(body, hand))
            .map(|stack| {
                stack
                    .try_into_api()
                    .expect("live hand item converts to API")
            });
        read(stack.as_ref());
    }
    fn living_view_no_ai(&self, party: mod_api::LivingParty) -> Option<bool> {
        super::native_living_body::body_no_ai(self.living_party(party)?)
    }
}

impl mod_api::HitHost for super::native_hooks::HitLevel<'_> {
    fn victim(&self) -> Option<mod_api::LivingView<'_>> {
        self.living_party(mod_api::LivingParty::Victim)
            .map(|_| mod_api::LivingView::new(self, mod_api::LivingParty::Victim))
    }
    fn causing(&self) -> Option<mod_api::LivingView<'_>> {
        self.living_party(mod_api::LivingParty::Causing)
            .map(|_| mod_api::LivingView::new(self, mod_api::LivingParty::Causing))
    }
    fn entity_push(&mut self, entity: mod_api::EntityRef, delta: [f64; 3]) -> bool {
        self.queue_write(
            self.names(entity) && delta.iter().all(|v| v.is_finite()),
            || HitWrite::Push { entity, delta },
        )
    }
    fn entity_set_velocity(&mut self, entity: mod_api::EntityRef, velocity: [f64; 3]) -> bool {
        self.queue_write(
            self.names(entity) && velocity.iter().all(|v| v.is_finite()),
            || HitWrite::SetVelocity { entity, velocity },
        )
    }
    fn entity_set_invulnerable_time(&mut self, entity: mod_api::EntityRef, ticks: i32) -> bool {
        self.queue_write(self.names(entity), || HitWrite::SetInvulnerableTime {
            entity,
            ticks,
        })
    }
    fn living_add_effect(
        &mut self,
        living: mod_api::LivingRef,
        effect: &mod_api::ActiveEffect,
    ) -> bool {
        self.queue_write(self.names(living.entity()) && effect.duration >= -1, || {
            HitWrite::AddEffect {
                living,
                effect: effect.clone(),
            }
        })
    }
    fn living_remove_effect(
        &mut self,
        living: mod_api::LivingRef,
        effect: mod_api::EffectKey,
    ) -> bool {
        self.queue_write(self.names(living.entity()), || HitWrite::RemoveEffect {
            living,
            effect,
        })
    }
    fn level_play_sound(
        &mut self,
        sound: &str,
        at: [f64; 3],
        source: mod_api::SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool {
        let ok = super::native_hooks::mod_sound_ok(sound, at, source.index(), volume, pitch);
        self.queue_write(ok, || HitWrite::PlaySound {
            sound: sound.to_owned(),
            at,
            source,
            volume,
            pitch,
        })
    }
    fn level_send_particles(
        &mut self,
        options: &mod_api::ParticleOptions,
        state: Option<mod_api::BlockState>,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool {
        let Some(items) = self.0.tags() else {
            return false;
        };
        let (Ok(options), Ok(state)) = (options.try_into_engine(items), state.try_into_engine(&()))
        else {
            return false;
        };
        let registry = self.0.registry();
        let ok = super::native_hooks::mod_particles_ok(
            &options,
            state,
            |id| registry.state(id).is_some(),
            at,
            spread,
            speed,
        );
        self.queue_write(ok, || HitWrite::SendParticles {
            options: Box::new(options),
            state,
            at,
            spread,
            speed,
            count,
        })
    }
}

impl super::native_hooks::HitLevel<'_> {
    /// Whether `entity` is a handle of the world this hit is in.
    fn names(&self, entity: mod_api::EntityRef) -> bool {
        self.0.epoch() == Some(entity.epoch())
    }
    fn queue_write(&self, ok: bool, write: impl FnOnce() -> HitWrite) -> bool {
        if ok {
            self.0.queue_hit_write(write());
        }
        ok
    }
}

impl mod_api::LevelRandomHost for super::native_hooks::HitLevel<'_> {
    fn hit_host(&self) -> Option<&dyn mod_api::HitHost> {
        Some(self)
    }
    fn hit_host_mut(&mut self) -> Option<&mut dyn mod_api::HitHost> {
        self.0.hit_writable().then_some(self)
    }
    fn is_client_side(&self) -> bool {
        self.0.client_side()
    }
    fn swept_entity(&self) -> Option<mod_api::SweptEntity> {
        self.1.copied()
    }
    fn hit_entity(&self) -> Option<mod_api::HitEntity> {
        self.0.hit_entity()
    }
    fn attachments(&mut self) -> &mut dyn mod_api::AttachmentStore {
        self
    }
    fn random(&mut self) -> Option<mod_api::LegacyRandom> {
        Some(mod_api::LegacyRandom::clone(self.0.random()))
    }
    fn set_random(&mut self, random: mod_api::LegacyRandom) -> bool {
        **self.0.random() = random;
        true
    }
}

pub(super) struct LevelTicks<'a, L, T = &'a mut Ticks> {
    pub level: L,
    pub ticks: T,
    _level: std::marker::PhantomData<&'a ()>,
}

/// Read-only level view with access to the simulation's ticks, so placement and survival hooks
/// can read redstone signals alongside block, fluid and collision-shape queries.
pub(super) type LevelView<'a> = LevelTicks<'a, &'a super::GameLevel<'a>, &'a Ticks>;

impl<'a, L, T> LevelTicks<'a, L, T> {
    pub(super) fn new(level: L, ticks: T) -> Self {
        Self {
            level,
            ticks,
            _level: std::marker::PhantomData,
        }
    }
}

impl<'a, L, T> mod_api::LevelHost for LevelTicks<'a, L, T>
where
    L: std::ops::Deref<Target = super::GameLevel<'a>>,
    T: std::ops::Deref<Target = Ticks>,
{
    fn block_entity_data(&self, entity: mod_api::BlockEntityRef) -> Option<mod_api::Compound> {
        mod_api::LevelHost::block_entity_data(&*self.level, entity)
    }
    fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<mod_api::Compound> {
        mod_api::LevelHost::block_entity_data_at(&*self.level, pos)
    }
    fn block_state_id(&self, name: &str) -> Option<mod_api::BlockState> {
        mod_api::LevelHost::block_state_id(&*self.level, name)
    }
    fn block_state_default(&self, block: mod_api::BlockKey) -> Option<mod_api::BlockState> {
        mod_api::LevelHost::block_state_default(&*self.level, block)
    }
    fn block_state(&self, pos: [i32; 3]) -> Option<mod_api::BlockState> {
        mod_api::LevelHost::block_state(&*self.level, pos)
    }
    fn is_solid_render(&self, pos: [i32; 3]) -> Option<bool> {
        mod_api::LevelHost::is_solid_render(&*self.level, pos)
    }
    fn state_block(&self, state: mod_api::BlockState) -> Option<&str> {
        mod_api::LevelHost::state_block(&*self.level, state)
    }
    fn state_property(&self, state: mod_api::BlockState, key: &str) -> Option<&str> {
        mod_api::LevelHost::state_property(&*self.level, state, key)
    }
    fn state_string(&self, state: mod_api::BlockState) -> Option<String> {
        mod_api::LevelHost::state_string(&*self.level, state)
    }
    fn min_y(&self) -> i32 {
        mod_api::LevelHost::min_y(&*self.level)
    }
    fn height(&self) -> i32 {
        mod_api::LevelHost::height(&*self.level)
    }
    fn block_in_tag(&self, block: mod_api::BlockKey, tag: &str) -> Option<bool> {
        mod_api::LevelHost::block_in_tag(&*self.level, block, tag)
    }
    fn tags(&self) -> &dyn mod_api::Tags {
        mod_api::LevelHost::tags(&*self.level)
    }
    fn block_states(&self) -> mod_api::BlockStates<'_> {
        mod_api::LevelHost::block_states(&*self.level)
    }
    fn fluid_state(&self, pos: [i32; 3]) -> Option<mod_api::FluidState> {
        mod_api::LevelHost::fluid_state(&*self.level, pos)
    }
    fn state_fluid_state(&self, state: mod_api::BlockState) -> Option<mod_api::FluidState> {
        mod_api::LevelHost::state_fluid_state(&*self.level, state)
    }
    fn fluid_in_tag(&self, fluid: &str, tag: &str) -> Option<bool> {
        mod_api::LevelHost::fluid_in_tag(&*self.level, fluid, tag)
    }
    fn state_with_property(
        &self,
        state: mod_api::BlockState,
        key: &str,
        value: &str,
    ) -> Option<mod_api::BlockState> {
        mod_api::LevelHost::state_with_property(&*self.level, state, key, value)
    }
    fn brightness(&self, layer: mod_api::LightLayer, pos: [i32; 3]) -> i32 {
        mod_api::LevelHost::brightness(&*self.level, layer, pos)
    }
    fn raw_brightness(&self, pos: [i32; 3], sky_darken: i32) -> i32 {
        mod_api::LevelHost::raw_brightness(&*self.level, pos, sky_darken)
    }
    fn is_loaded(&self, pos: [i32; 3]) -> bool {
        mod_api::LevelHost::is_loaded(&*self.level, pos)
    }
    fn is_raining_at(&self, pos: [i32; 3]) -> bool {
        mod_api::LevelHost::is_raining_at(&*self.level, pos)
    }
    fn enabled_features(&self) -> mod_api::FeatureFlags {
        mod_api::LevelHost::enabled_features(&*self.level)
    }
    fn has_item_capability(&self, pos: [i32; 3], side: Option<mod_api::Direction>) -> Option<bool> {
        mod_api::LevelHost::has_item_capability(&*self.level, pos, side)
    }
    fn try_signal(&self, pos: [i32; 3], direction: Direction) -> Option<i32> {
        Some(
            self.signals()
                .signal(BlockPos::new(pos[0], pos[1], pos[2]), direction),
        )
    }
    fn try_direct_signal(&self, pos: [i32; 3], direction: Direction) -> Option<i32> {
        Some(
            self.signals()
                .direct_signal(BlockPos::new(pos[0], pos[1], pos[2]), direction),
        )
    }
    fn try_direct_signal_to(&self, pos: [i32; 3]) -> Option<i32> {
        Some(
            self.signals()
                .direct_signal_to(BlockPos::new(pos[0], pos[1], pos[2])),
        )
    }
    fn try_best_neighbor_signal(&self, pos: [i32; 3]) -> Option<i32> {
        Some(
            self.signals()
                .best_neighbor_signal(BlockPos::new(pos[0], pos[1], pos[2])),
        )
    }
    fn try_has_neighbor_signal(&self, pos: [i32; 3]) -> Option<bool> {
        Some(
            self.signals()
                .has_neighbor_signal(BlockPos::new(pos[0], pos[1], pos[2])),
        )
    }
    fn collision_shape(&self, pos: [i32; 3]) -> Option<Vec<[f64; 6]>> {
        mod_api::LevelHost::collision_shape(&*self.level, pos)
    }
    fn face_sturdy(
        &self,
        pos: [i32; 3],
        face: mod_api::BlockFace,
        support: mod_api::SupportType,
    ) -> Option<bool> {
        mod_api::LevelHost::face_sturdy(&*self.level, pos, face, support)
    }
    fn can_see_sky(&self, pos: [i32; 3]) -> Option<bool> {
        mod_api::LevelHost::can_see_sky(&*self.level, pos)
    }
}

impl<'a, T> mod_api::LevelRandomHost for LevelTicks<'a, &mut super::GameLevel<'a>, T>
where
    T: std::ops::Deref<Target = Ticks>,
{
    fn is_client_side(&self) -> bool {
        mod_api::LevelRandomHost::is_client_side(&*self.level)
    }
    fn attachments(&mut self) -> &mut dyn mod_api::AttachmentStore {
        mod_api::LevelRandomHost::attachments(&mut *self.level)
    }
    fn random(&mut self) -> Option<mod_api::LegacyRandom> {
        mod_api::LevelRandomHost::random(&mut *self.level)
    }
    fn set_random(&mut self, random: mod_api::LegacyRandom) -> bool {
        mod_api::LevelRandomHost::set_random(&mut *self.level, random)
    }
}

impl<'a, L, T> mod_api::LevelTicksHost for LevelTicks<'a, L, T>
where
    L: std::ops::Deref<Target = super::GameLevel<'a>>,
    T: std::ops::DerefMut<Target = Ticks>,
{
    fn game_time(&self) -> Option<i64> {
        Some(horizon_world::level::LevelAccess::game_time(&*self.level))
    }

    fn schedule_block_tick(&mut self, pos: [i32; 3], block: mod_api::BlockKey, delay: i32) -> bool {
        self.level
            .native_schedule_block_tick(&mut self.ticks, pos, block, delay)
    }
    fn schedule_fluid_tick(&mut self, pos: [i32; 3], fluid: &str, delay: i32) -> bool {
        self.level
            .native_schedule_fluid_tick(&mut self.ticks, pos, fluid, delay)
    }
    fn signal(&self, pos: [i32; 3], direction: Direction) -> i32 {
        self.signals()
            .signal(BlockPos::new(pos[0], pos[1], pos[2]), direction)
    }
    fn direct_signal(&self, pos: [i32; 3], direction: Direction) -> i32 {
        self.signals()
            .direct_signal(BlockPos::new(pos[0], pos[1], pos[2]), direction)
    }
    fn direct_signal_to(&self, pos: [i32; 3]) -> i32 {
        self.signals()
            .direct_signal_to(BlockPos::new(pos[0], pos[1], pos[2]))
    }
    fn best_neighbor_signal(&self, pos: [i32; 3]) -> i32 {
        self.signals()
            .best_neighbor_signal(BlockPos::new(pos[0], pos[1], pos[2]))
    }
    fn has_neighbor_signal(&self, pos: [i32; 3]) -> bool {
        self.signals()
            .has_neighbor_signal(BlockPos::new(pos[0], pos[1], pos[2]))
    }
}

impl<'a, L, T> LevelTicks<'a, L, T>
where
    L: std::ops::Deref<Target = super::GameLevel<'a>>,
    T: std::ops::Deref<Target = Ticks>,
{
    /// The level in place read through the game's own `SignalGetter`, with this write's
    /// comparator outputs.
    fn signals(&self) -> horizon_world::level::Signals<'_, super::GameLevel<'a>> {
        self.level.behaviours.signals(&*self.level, &self.ticks)
    }
}

impl<'a, T> mod_api::LevelWriteHost for LevelTicks<'a, &mut super::GameLevel<'a>, T>
where
    T: std::ops::DerefMut<Target = Ticks>,
{
    fn set_block(
        &mut self,
        pos: [i32; 3],
        state: mod_api::BlockState,
        flags: mod_api::BlockUpdateFlags,
    ) -> bool {
        let Ok(state) = state.try_into_engine(&()) else {
            return false;
        };
        self.level
            .native_set_block(&mut self.ticks, pos, state, flags.bits())
    }

    fn remove_block(&mut self, pos: [i32; 3], moved: bool) -> bool {
        self.level.remove_block_write(&mut self.ticks, pos, moved)
    }

    fn set_block_property(&mut self, pos: [i32; 3], key: &str, value: &str, flags: i32) -> bool {
        self.level
            .native_set_block_property(&mut self.ticks, pos, key, value, flags)
    }

    fn play_sound(
        &mut self,
        sound: &str,
        at: [f64; 3],
        source: usize,
        volume: f32,
        pitch: f32,
    ) -> bool {
        self.level
            .native_play_sound(sound, at, source, volume, pitch)
    }

    fn send_particles(
        &mut self,
        options: &mod_api::ParticleOptions,
        state: Option<mod_api::BlockState>,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool {
        let Ok(state) = state.try_into_engine(&()) else {
            return false;
        };
        let Ok(options) = options.try_into_engine(self.level.items) else {
            return false;
        };
        self.level
            .native_send_particles(&options, state, at, spread, speed, count)
    }

    fn level_event(&mut self, id: i32, pos: [i32; 3], data: i32) -> bool {
        self.level.native_level_event(id, pos, data)
    }

    fn explode(
        &mut self,
        source: Option<mod_api::EntityRef>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        interaction: mod_api::ExplosionInteraction,
        settings: mod_api::ExplosionSettings,
    ) -> bool {
        self.level
            .native_queued_explosion(source, center, radius, fire, interaction, settings)
    }

    fn update_neighbors(
        &mut self,
        pos: [i32; 3],
        source: mod_api::BlockState,
        update: mod_api::NeighbourUpdate,
    ) -> bool {
        let Ok(source) = source.try_into_engine(&()) else {
            return false;
        };
        self.level
            .write_update_neighbors(&mut self.ticks, pos, source, update)
    }

    fn neighbor_changed(&mut self, pos: [i32; 3], source: mod_api::BlockState) -> bool {
        let Ok(source) = source.try_into_engine(&()) else {
            return false;
        };
        self.level
            .write_neighbor_changed(&mut self.ticks, pos, source)
    }
}

super::native_tags::impl_tags!(super::GameLevel<'_>, level, level.block_tables.tag_items);
super::native_tags::impl_tags!(super::native_hooks::HitLevel<'_>, level, level.0.tags());

#[cfg(test)]
#[path = "mod_api_host/attachment_membership_tests.rs"]
mod attachment_membership_tests;
