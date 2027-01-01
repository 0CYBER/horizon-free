//! Block entity handles: storage writes join the journal; explicit world notifications happen
//! immediately and survive abort. Raw mod storage writes and restores synthesize no notice.
use super::Game;
use horizon_client::{
    block_entity_nbt,
    containers::{BlockEntity, ModBlockEntity},
    lan::menu::{Menu, Slots},
    save,
    world::World,
};
use horizon_core::nbt::{Compound, Tag};
use horizon_items::items::ItemStack;
use horizon_world::registry::BlockStateId;
use mod_api::__private::game::*;
use mod_api::{
    BlockEntityDataError, BlockEntityError, BlockEntityItemError, BlockEntityRef,
    BlockEntityTypeKey, LevelRef, PlayerRef, Transaction,
};

#[path = "native_block_entity_refs/transfer.rs"]
mod transfer;

/// The most chunks one `level_block_entities` read spans.
const MAX_BLOCK_ENTITY_CHUNKS: i64 = 64;

impl Game<'_> {
    fn native_block_entity_target(&self, entity: BlockEntityRef) -> Option<(&World, &BlockEntity)> {
        let world = self.native_level_view_world(entity.fields().level)?;
        let fields = entity.fields();
        if world.block_entities.generation(&(
            fields.position[0],
            fields.position[1],
            fields.position[2],
        )) != Some(fields.generation)
        {
            return None;
        }
        // A previously issued handle belongs to the resident copy until
        // eviction. Looking up a new handle by position still uses the window.
        let [x, _, z] = fields.position;
        world.chunks.get_chunk(x >> 4, z >> 4)?;
        Some((world, stored_block_entity(world, fields.position)?))
    }

    /// Find a block entity in a loaded chunk of an open level. On the client this
    /// includes mod block entities in viewed levels. An entity taken out for
    /// its tick cannot be read in that tick.
    pub(super) fn block_entity(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockEntityRef> {
        let world = self.native_level_view_world(level)?;
        loaded_block_entity(world, pos)?;
        let generation = world.block_entities.generation(&(pos[0], pos[1], pos[2]))?;
        Some(mod_api::__private::game::block_entity_ref(
            level, pos, generation,
        ))
    }

    /// `block_entity`, also for a block entity taken out for its own tick: its generation
    /// stays in place while it is out.
    pub(super) fn block_entity_identity(
        &self,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<BlockEntityRef> {
        let world = self.native_level_view_world(level)?;
        if !world.loaded(pos[0], pos[2]) {
            return None;
        }
        let generation = world.block_entities.generation(&(pos[0], pos[1], pos[2]))?;
        Some(mod_api::__private::game::block_entity_ref(
            level, pos, generation,
        ))
    }

    /// The block entities in the box `min` to `max` (maxima exclusive) of an open server
    /// level, in its loaded chunks, sorted by position (`LevelChunk.getBlockEntities` over the
    /// box's chunks). None for an empty box, one wholly outside the level's height and one over
    /// more than 64 chunks.
    pub(super) fn level_block_entities(
        &self,
        level: LevelRef,
        min: [i32; 3],
        max: [i32; 3],
    ) -> Option<Vec<mod_api::BlockEntityAt>> {
        let world = self.native_level_read_world(level)?;
        if (0..3).any(|axis| min[axis] >= max[axis]) {
            return None;
        }
        let bottom = world.shape.min_y;
        if max[1] <= bottom
            || i64::from(min[1]) >= i64::from(bottom) + i64::from(world.shape.height)
        {
            return None;
        }
        // `max` is past the box, so its last block is `max - 1`: no overflow, min < max.
        let (chunk_min, chunk_max) = (
            [min[0] >> 4, min[2] >> 4],
            [(max[0] - 1) >> 4, (max[2] - 1) >> 4],
        );
        let across = |axis: usize| i64::from(chunk_max[axis]) - i64::from(chunk_min[axis]) + 1;
        if across(0) * across(1) > MAX_BLOCK_ENTITY_CHUNKS {
            return None;
        }
        let inside = |(x, y, z): (i32, i32, i32)| {
            (min[0]..max[0]).contains(&x)
                && (min[1]..max[1]).contains(&y)
                && (min[2]..max[2]).contains(&z)
        };
        let mut found = Vec::new();
        for chunk_x in chunk_min[0]..=chunk_max[0] {
            for chunk_z in chunk_min[1]..=chunk_max[1] {
                let Some(chunk) = world.chunks.get_chunk(chunk_x, chunk_z) else {
                    continue;
                };
                for &pos in world.block_entities.in_chunk((chunk_x, chunk_z)) {
                    if !inside(pos) {
                        continue;
                    }
                    let Some(entity) = world
                        .block_entities
                        .get(&pos)
                        .filter(|entity| !save::block_entity_placeholder(entity))
                    else {
                        continue;
                    };
                    let (x, y, z) = pos;
                    let state = chunk.block(x & 15, y, z & 15);
                    let Some(block) = self.pack.assets.registry.state(state) else {
                        continue;
                    };
                    let id = save::block_entity_id(entity, &block.name).to_owned();
                    found.push(mod_api::BlockEntityAt::new([x, y, z], id));
                }
            }
        }
        found.sort_unstable_by_key(|at| at.pos);
        Some(found)
    }

    /// `Level.removeBlockEntity` (`LevelChunk.removeBlockEntity`) in the level in place: the
    /// block entity at `pos` goes with what the level keeps beside it (a hopper's cooldown, its
    /// name, the tag it was loaded with, an end gateway's beam), and its block stays. What it
    /// stores is gone for good once committed: no drops and no neighbour updates. An open
    /// transaction puts it back on abort. False off the level in place, for a position that
    /// isn't loaded, and without a block entity there.
    pub(super) fn level_remove_block_entity(&mut self, level: LevelRef, pos: [i32; 3]) -> bool {
        if !self.native_level_write_allowed(level, pos) || self.dim.key() != level.dimension() {
            return false;
        }
        if loaded_block_entity(&self.world, pos).is_none() {
            return false;
        }
        let key = (pos[0], pos[1], pos[2]);
        self.journal_remove_block_entity(key);
        self.block_activity
            .hoppers
            .remove(&self.world.block_entities.stored(key));
        self.world.set_block_name(key, None);
        self.world.forget_block_entity_source(key);
        self.be_anims.gateway_servers.remove(&pos);
        true
    }

    /// The data of the block entity at `pos`, as saved without identity or position
    /// metadata, for the hook that hears its block's removal: the entity is gone from
    /// the world by then, so it is read first. None for a block without one, or while
    /// no mod listens.
    pub(in crate::game) fn removed_block_entity_data(
        &self,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Option<Compound> {
        if !mod_api::__private::listened(mod_api::HookId::PlayerDestroyedBlock) {
            return None;
        }
        let entity = loaded_block_entity(&self.world, pos)?;
        let block = &self.pack.assets.registry.state(state)?.name;
        save_without_metadata(&self.world, (pos[0], pos[1], pos[2]), entity, block)
    }

    /// Read the current block entity at `pos` as saved data without identity metadata.
    /// A position with no loaded block entity, including a chunk that is not loaded, reads None.
    pub(super) fn block_entity_data_at(&self, pos: [i32; 3]) -> Option<Compound> {
        let [x, y, z] = pos;
        let block = &self
            .pack
            .assets
            .registry
            .state(self.world.block(x, y, z))?
            .name;
        block_entity_data_at(&self.world, block, pos)
    }

    /// The saved data of `entity` at `key` without identity or position metadata, with its
    /// `CustomName`, for a block `block`: what a handle to it reads.
    pub(in crate::game) fn saved_block_entity_data(
        &self,
        key: (i32, i32, i32),
        entity: &BlockEntity,
        block: &str,
    ) -> Option<Compound> {
        save_without_metadata(&self.world, key, entity, block)
    }

    /// Opens a block entity's menu for a connected player (`ServerPlayer.openMenu`).
    /// Returns Stale for an invalidated entity; Ok(false) for a wrong-level player,
    /// non-provider, cancelled open, or an unconnected player such as a fake player.
    pub(super) fn player_open_menu(
        &mut self,
        player: PlayerRef,
        entity: BlockEntityRef,
    ) -> Result<bool, BlockEntityError> {
        self.native_block_entity_target(entity)
            .ok_or(BlockEntityError::Stale)?;
        if self.player_handle_read(player).is_none() || !self.level_in_place(entity.fields().level)
        {
            return Ok(false);
        }
        let Some(conn) = self.lan.as_ref().and_then(|host| {
            host.hub
                .guests
                .iter()
                .find(|guest| {
                    guest.uuid == player.fields().uuid
                        && guest.placed
                        && guest.dimension == entity.fields().level.dimension_id()
                })
                .map(|guest| guest.conn)
        }) else {
            return Ok(false);
        };
        let [x, y, z] = entity.fields().position;
        match self.open_block_menu(conn, (x, y, z)) {
            super::lan_actions::MenuOpen::Stale => Err(BlockEntityError::Stale),
            opened => Ok(opened == super::lan_actions::MenuOpen::Opened),
        }
    }

    /// The block entity's type (`BlockEntity.getType`).
    pub(super) fn block_entity_kind(&self, entity: BlockEntityRef) -> Option<BlockEntityTypeKey> {
        let (world, block_entity) = self.native_block_entity_target(entity)?;
        let [x, y, z] = entity.fields().position;
        let state = world.resident_block(x, y, z)?;
        let block = &self.pack.assets.registry.state(state)?.name;
        mod_api::__private::block_entity_type_key(save::block_entity_id(block_entity, block))
    }

    /// The block entity's position.
    pub(super) fn block_entity_position(&self, entity: BlockEntityRef) -> Option<[i32; 3]> {
        self.native_block_entity_target(entity)?;
        Some(entity.fields().position)
    }

    /// The block entity's level.
    pub(super) fn block_entity_level(&self, entity: BlockEntityRef) -> Option<LevelRef> {
        self.native_block_entity_target(entity)?;
        Some(entity.fields().level)
    }

    /// The data saved without identity or position metadata
    /// (`BlockEntity.saveWithoutMetadata`).
    pub(super) fn block_entity_data(&self, entity: BlockEntityRef) -> Option<Compound> {
        let (world, block_entity) = self.native_block_entity_target(entity)?;
        let [x, y, z] = entity.fields().position;
        let state = world.resident_block(x, y, z)?;
        let block = &self.pack.assets.registry.state(state)?.name;
        save_without_metadata(world, (x, y, z), block_entity, block)
    }

    /// The vanilla lock's item predicate, if present on a loaded block entity.
    pub(super) fn block_entity_lock(&self, entity: BlockEntityRef) -> Option<Compound> {
        let (world, _) = self.native_block_entity_target(entity)?;
        let [x, y, z] = entity.fields().position;
        match world.block_lock((x, y, z))? {
            Tag::Compound(lock) => Some(lock.clone()),
            _ => None,
        }
    }

    /// Change the lock through the same storage used by container opening and saving.
    pub(super) fn block_entity_set_lock(
        &mut self,
        entity: BlockEntityRef,
        lock: Option<Compound>,
    ) -> Result<bool, BlockEntityError> {
        let (key, block) = self
            .native_block_entity_write_target(entity)
            .ok_or(BlockEntityError::Stale)?;
        if matches!((self.world.block_lock(key), &lock), (None, None))
            || matches!((self.world.block_lock(key), &lock), (Some(Tag::Compound(old)), Some(new)) if old == new)
        {
            return Ok(false);
        }
        let Some(mut tag) = self
            .world
            .block_entities
            .get(&key)
            .and_then(|current| save_with_metadata(&self.world, key, current, &block))
        else {
            return Ok(false);
        };
        match lock {
            Some(lock) => {
                tag.insert("lock".into(), Tag::Compound(lock));
            }
            None => {
                tag.remove(&"lock".into());
            }
        }
        self.journal_block_entity(key);
        // A mod's block entity loaded with a lock has it among its own fields too, and they are
        // saved as they are: a lock taken off here would come back with the next load.
        if let Some(BlockEntity::Mod(entity)) = self.world.block_entities.get_mut(&key)
            && matches!(entity.nbt.get(&"lock".into()), Some(Tag::Compound(_)))
        {
            match tag.get(&"lock".into()) {
                Some(new) => entity.nbt.insert("lock".into(), new.clone()),
                None => entity.nbt.remove(&"lock".into()),
            };
        }
        self.world.set_block_lock(key, &Tag::Compound(tag));
        self.block_entity_updated(key);
        self.container_changed(key);
        Ok(true)
    }

    /// A loaded block entity of the server level in place, when a write may change it.
    pub(super) fn native_block_entity_write_key(
        &self,
        entity: BlockEntityRef,
    ) -> Option<(i32, i32, i32)> {
        if !self.level_in_place(entity.fields().level) {
            return None;
        }
        let pos = entity.fields().position;
        self.native_block_entity_target(entity)?;
        Some((pos[0], pos[1], pos[2]))
    }

    /// The block entity's key and block name when a write may change it.
    pub(super) fn native_block_entity_write_target(
        &self,
        entity: BlockEntityRef,
    ) -> Option<((i32, i32, i32), String)> {
        let key = self.native_block_entity_write_key(entity)?;
        let block = self
            .pack
            .assets
            .registry
            .state(self.world.block(key.0, key.1, key.2))?
            .name
            .clone();
        Some((key, block))
    }

    /// A snapshot of a mod block entity's menu data slots, on the server or in the
    /// client's copy. None for a stale/missing/vanilla entity. Item storage is separate.
    pub(super) fn block_entity_data_slots(&self, entity: BlockEntityRef) -> Option<Vec<i32>> {
        let (_, BlockEntity::Mod(block_entity)) = self.native_block_entity_target(entity)? else {
            return None;
        };
        Some(block_entity.data.clone())
    }

    /// Set a mod block entity's menu data slot silently in the current transaction.
    /// Ok(false) for a vanilla entity, invalid slot or equal value; Stale for an invalidated
    /// or unwritable handle. Notification is explicit; this does not resize slots.
    pub(super) fn block_entity_set_data_slot(
        &mut self,
        entity: BlockEntityRef,
        slot: u32,
        value: i32,
    ) -> Result<bool, BlockEntityError> {
        let key = self
            .native_block_entity_write_key(entity)
            .ok_or(BlockEntityError::Stale)?;
        let Some(block_entity) = self.mod_block_entity_write_target(key) else {
            return Ok(false);
        };
        let index = slot as usize;
        if block_entity
            .data
            .get(index)
            .is_none_or(|current| *current == value)
        {
            return Ok(false);
        }
        self.write_mod_block_entity(key, |block_entity| block_entity.data[index] = value);
        Ok(true)
    }

    /// Sizes a mod block entity's menu data explicitly, using the same write
    /// target, journal and Changed notice as scalar data-slot writes.
    pub(super) fn block_entity_set_data_slots(
        &mut self,
        entity: BlockEntityRef,
        values: Vec<i32>,
    ) -> Result<bool, BlockEntityDataError> {
        let limit = usize::from(horizon_mod_package::content::MAX_MENU_SLOTS);
        if values.len() > limit {
            return Err(BlockEntityDataError::TooManySlots {
                count: values.len() as u64,
                limit: limit as u64,
            });
        }
        let key = self
            .native_block_entity_write_key(entity)
            .ok_or(BlockEntityDataError::Stale)?;
        let block_entity = self
            .mod_block_entity_write_target(key)
            .ok_or(BlockEntityDataError::Unavailable)?;
        if block_entity.data == values {
            return Ok(false);
        }
        self.write_mod_block_entity(key, |block_entity| block_entity.data = values);
        Ok(true)
    }

    fn mod_block_entity_write_target(&self, key: (i32, i32, i32)) -> Option<&ModBlockEntity> {
        let BlockEntity::Mod(block_entity) = self.world.block_entities.get(&key)? else {
            return None;
        };
        Some(block_entity)
    }

    // The target was resolved above, and journaling invokes no listener that could replace it.
    fn write_mod_block_entity(
        &mut self,
        key: (i32, i32, i32),
        edit: impl FnOnce(&mut ModBlockEntity),
    ) {
        self.journal_block_entity(key);
        self.edit_mod_block_entity(key, edit);
    }

    /// `edit` on a resolved mod holder; the caller journaled the storage. Notification is the
    /// mod's explicit responsibility, including any notice it wants while restoring storage.
    fn edit_mod_block_entity(
        &mut self,
        key: (i32, i32, i32),
        edit: impl FnOnce(&mut ModBlockEntity),
    ) {
        let BlockEntity::Mod(block_entity) = self.world.block_entities.get_mut(&key).unwrap()
        else {
            unreachable!("resolved mod holder replaced before its write")
        };
        edit(block_entity);
    }

    /// Read a configured mod holder's declared internal item slot, without automation policy.
    pub(super) fn block_entity_item_slot(
        &self,
        entity: BlockEntityRef,
        slot: u32,
    ) -> Result<Option<ItemStack>, BlockEntityItemError> {
        let (world, BlockEntity::Mod(block_entity)) = self
            .native_block_entity_target(entity)
            .ok_or(BlockEntityItemError::Stale)?
        else {
            return Err(BlockEntityItemError::Unavailable);
        };
        let [x, y, z] = entity.fields().position;
        mod_item_slots(world, (x, y, z), slot)?;
        Ok(block_entity.items.get(slot as usize).cloned().flatten())
    }

    /// Replace internal storage under the existing transaction; external ITEMS routing is separate.
    pub(super) fn block_entity_set_item_slot(
        &mut self,
        entity: BlockEntityRef,
        tx: &Transaction,
        slot: u32,
        stack: Option<ItemStack>,
    ) -> Result<bool, BlockEntityItemError> {
        if !self.transaction_holds(tx) || !self.transaction_open_here() {
            return Ok(false);
        }
        let key = self
            .native_block_entity_write_key(entity)
            .ok_or(BlockEntityItemError::Stale)?;
        let block_entity = self
            .mod_block_entity_write_target(key)
            .ok_or(BlockEntityItemError::Unavailable)?;
        let slots = mod_item_slots(&self.world, key, slot)?;
        if let Some(stack) = &stack {
            if stack.count == 0
                || stack.item.as_ref() == "minecraft:air"
                || self.items().get(&stack.item).is_none()
            {
                return Err(BlockEntityItemError::InvalidStack);
            }
            let limit = self.stack_max_size(stack);
            if stack.count > limit {
                return Err(BlockEntityItemError::StackTooLarge {
                    count: stack.count,
                    limit,
                });
            }
        }
        let index = slot as usize;
        if block_entity.items.get(index).and_then(Option::as_ref) == stack.as_ref() {
            return Ok(false);
        }
        let in_place = index < block_entity.items.len();
        self.journal_chunk_mark((key.0 >> 4, key.2 >> 4));
        // A slot of a list already its full length: the journal keeps that slot, not the
        // entity's whole saved data. A list still to grow is kept whole, length and all.
        if in_place {
            self.journal_block_entity_slot(key, index);
            self.edit_mod_block_entity(key, |block_entity| block_entity.items[index] = stack);
            return Ok(true);
        }
        self.write_mod_block_entity(key, |block_entity| {
            let items = &mut block_entity.items;
            if items.len() < slots {
                items.resize(slots, None);
            }
            items[index] = stack;
        });
        Ok(true)
    }

    /// Merges `data` into the block entity's saved data and loads it, as `/data merge block`
    /// does (`BlockDataAccessor.setData`: `loadWithComponents`, `setChanged`, then
    /// `sendBlockUpdated`, so comparators re-read it and clients get the update). `id`, `x`,
    /// `y` and `z` in `data` are ignored. Ok(true) when data changed; Ok(false) for data
    /// nested too deep, no change, or data the entity cannot load. Stale or unwritable
    /// handles return BlockEntityError::Stale. Inside a transaction an
    /// abort puts the block entity, its name, `lock`, loot table roll and attachments back.
    pub(super) fn block_entity_merge_data(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(entity, data, false, true)
    }

    /// Replaces the saved payload, retaining identity and position metadata.
    /// Uses the same transactional load and client update path as `merge_data`.
    /// Ok(false) for unsupported data or no change; Stale for an invalidated handle.
    pub(super) fn block_entity_replace_data(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(entity, data, true, true)
    }

    /// `BlockEntityRef::set_shapes`: publish the outline and collision of a block declaring
    /// `shapes_from_block_entity` (None: back to its declared shapes). Checked, never clamped;
    /// journaled, so an abort puts the old shapes back. A change goes to clients with the block
    /// entity's update and updates the neighbours.
    pub(super) fn block_entity_set_shapes(
        &mut self,
        entity: BlockEntityRef,
        shapes: Option<mod_api::BlockEntityShapes>,
    ) -> Result<bool, mod_api::BlockEntityShapesError> {
        use horizon_client::containers::{MAX_BOXES, PublishedShapes, ShapesRefusal};
        use mod_api::BlockEntityShapesError as E;
        // Out for its own tick, the entity takes them when the tick puts it back.
        let (key, ticking) = match self.native_block_entity_write_key(entity) {
            Some(key) => (key, false),
            None => (self.tick_shapes_target(entity).ok_or(E::Stale)?, true),
        };
        let state = self.world.block(key.0, key.1, key.2);
        if !ticking && self.mod_block_entity_write_target(key).is_none()
            || !self.res.collision().has_block_entity_shapes(state)
        {
            return Err(E::NotDeclared);
        }
        // The same boxes again change nothing: answered before any shape is built.
        let current = if ticking {
            self.tick_shapes_current()
        } else {
            self.mod_block_entity_write_target(key)
                .and_then(ModBlockEntity::shapes)
        };
        let same = match (&shapes, current) {
            (None, None) => true,
            (Some(new), Some(current)) => current.same_boxes(&new.outline, &new.collision),
            _ => false,
        };
        if same {
            return Ok(false);
        }
        let shapes = match shapes {
            None => None,
            Some(shapes) => Some(std::sync::Arc::new(
                PublishedShapes::new(shapes.outline, shapes.collision).map_err(|r| match r {
                    ShapesRefusal::TooManyBoxes { collision, count } => E::TooManyBoxes {
                        collision,
                        count: count as u64,
                        limit: MAX_BOXES as u64,
                    },
                    ShapesRefusal::NotFinite { collision, index } => E::NotFinite {
                        collision,
                        index: index as u64,
                    },
                    ShapesRefusal::InvertedBox { collision, index } => E::InvertedBox {
                        collision,
                        index: index as u64,
                    },
                    ShapesRefusal::Unbuildable => E::Unbuildable,
                })?,
            )),
        };
        if cfg!(debug_assertions)
            && let Some(published) = &shapes
            && published.collision_out_of_reach()
        {
            warn_once_out_of_reach(self.pack.assets.registry.state(state).map(|s| &*s.name));
        }
        if ticking {
            self.tick_shapes_stage(shapes);
        } else {
            self.publish_block_entity_shapes(key, shapes);
        }
        Ok(true)
    }

    /// Puts checked `shapes` on the mod block entity at `key`: journaled, so an abort puts the
    /// old ones back; the block entity's update goes out and the neighbours hear of it.
    pub(super) fn publish_block_entity_shapes(
        &mut self,
        key: (i32, i32, i32),
        shapes: Option<std::sync::Arc<horizon_client::containers::PublishedShapes>>,
    ) {
        let state = self.world.block(key.0, key.1, key.2);
        self.write_mod_block_entity(key, |block_entity| {
            block_entity.set_shapes(shapes);
        });
        self.block_entity_updated(key);
        let at = horizon_core::position::BlockPos::new(key.0, key.1, key.2);
        self.with_level(|b, level, ticks| {
            b.neighbour_update(
                level,
                ticks,
                at,
                b.block(state),
                horizon_core::neighbour_update::NeighbourUpdate::Neighbours,
            )
        });
        let _ = self.process_level_events();
    }

    /// `BlockEntity.setChanged`: notify at once, including inside a transaction. An abort
    /// restores storage, not notifications already delivered to observers or comparators.
    pub(super) fn block_entity_set_changed(
        &mut self,
        entity: BlockEntityRef,
    ) -> Result<bool, BlockEntityError> {
        let key = self
            .native_block_entity_write_key(entity)
            .ok_or(BlockEntityError::Stale)?;
        self.container_changed(key);
        Ok(true)
    }

    /// The custom name (`Nameable.getCustomName`) as plain text. None when the block entity
    /// has none or isn't nameable (chests, barrels, furnaces, hoppers, brewing stands,
    /// banners, beacons, enchanting tables, command blocks...), or for a stale handle or a
    /// client.
    pub(super) fn block_entity_name(&self, entity: BlockEntityRef) -> Option<String> {
        let (world, block_entity) = self.native_block_entity_target(entity)?;
        let [x, y, z] = entity.fields().position;
        match block_entity {
            BlockEntity::Banner(banner) => banner.name.as_ref().map(tag_name),
            _ => world.block_name((x, y, z)).map(tag_name),
        }
    }

    /// The players whose open menu holds this block entity's container (for openers'
    /// containers, `ContainerOpenersCounter.getEntitiesWithContainerOpen`'s players), from the menus the opener counts read
    /// (`tick_mod_container_viewers`, `ChestBlockEntity$1.isOwnContainer`). Guests in
    /// its level, not spectators nor fake players, then the acting player for a menu
    /// their action opened, which the hub records when the action ends. None for a
    /// stale handle or a client.
    pub(super) fn block_entity_viewers(&self, entity: BlockEntityRef) -> Option<Vec<PlayerRef>> {
        if !self.is_logical_server() {
            return None;
        }
        self.native_block_entity_target(entity)?;
        let epoch = self.native_lifecycle.epoch()?;
        let level = entity.fields().level;
        let [x, y, z] = entity.fields().position;
        let key = (x, y, z);
        let mut viewers: Vec<PlayerRef> = self
            .lan
            .iter()
            .flat_map(|host| host.hub.guests.simulation_iter())
            .filter(|g| {
                // The acting guest's mode is live in `Game` during its turn; the hub
                // hears of a change only in `leave_guest`.
                let spectator = if self.lan_acting_uuid == Some(g.uuid) {
                    self.spectator()
                } else {
                    g.spectator()
                };
                g.participates_online()
                    && g.placed
                    && !spectator
                    && g.dimension == level.dimension_id()
                    && g.menu.as_ref().is_some_and(|m| menu_holds(m, key))
            })
            .map(|g| {
                let id = super::wire_entity_id_to_u32(g.entity_id);
                player_ref(mod_api::EntityRef::new(epoch, id), g.uuid)
            })
            .collect();
        if self.level_in_place(level)
            && !self.lan_acting_fake
            && !self.spectator()
            && self
                .container
                .is_some_and(|open| open == key || self.chest_other_half(open) == Some(key))
            && let Some(player) = self.native_acting_player()
            && !viewers.contains(&player)
        {
            viewers.push(player);
        }
        Some(viewers)
    }

    /// Sets the custom name, or clears it with None, as an anvil-renamed item placed with
    /// `components` sets `CustomName`. Plain text only. Clients get a block entity update.
    /// Ok(false) for an entity that is not nameable; Stale for an invalidated or
    /// unwritable handle. Inside a transaction an abort puts the name back.
    pub(super) fn block_entity_set_name(
        &mut self,
        entity: BlockEntityRef,
        name: Option<&str>,
    ) -> Result<bool, BlockEntityError> {
        let (key, block) = self
            .native_block_entity_write_target(entity)
            .ok_or(BlockEntityError::Stale)?;
        let nameable = self
            .world
            .block_entities
            .get(&key)
            .is_some_and(|current| nameable(key, current, &block));
        if !nameable {
            return Ok(false);
        }
        self.journal_block_entity(key);
        match self.world.block_entities.get_mut(&key) {
            Some(BlockEntity::Banner(banner)) => {
                banner.name = name.map(|name| Tag::String(name.into()))
            }
            _ => {
                self.world
                    .set_block_name(key, name.map(|name| Tag::String(name.into())));
            }
        }
        self.block_entity_updated(key);
        Ok(true)
    }
}

/// The block entity as `/data get block` shows it (`saveWithFullMetadata`), with the custom
/// name Horizon keeps beside the model.
pub(super) fn save_with_metadata(
    world: &World,
    pos: (i32, i32, i32),
    entity: &BlockEntity,
    block: &str,
) -> Option<Compound> {
    let mut tag = save::block_entity_data(pos, entity, block, world.block_lock(pos));
    save::write_stored_block_entity_components(&mut tag, entity, world.block_entity_source(pos));
    Game::write_pending_loot(world, pos, block, &mut tag);
    let Tag::Compound(mut data) = tag else {
        return None;
    };
    if let Some(name) = world.block_name(pos) {
        data.insert("CustomName".into(), name.clone());
    }
    Some(data)
}

fn tag_name(name: &Tag) -> String {
    match name {
        Tag::String(text) => text.to_string_lossy(),
        component => horizon_client::component::name_text(component).plain(),
    }
}

pub(super) fn save_without_metadata(
    world: &World,
    pos: (i32, i32, i32),
    entity: &BlockEntity,
    block: &str,
) -> Option<Compound> {
    let mut data = save_with_metadata(world, pos, entity, block)?;
    for key in ["id", "x", "y", "z"] {
        data.remove(&key.into());
    }
    Some(data)
}

/// Whether the block entity keeps a `CustomName` (`Nameable`): its saved form does.
fn nameable(pos: (i32, i32, i32), entity: &BlockEntity, block: &str) -> bool {
    let mut tag = save::block_entity_encode::encode(pos, entity, block);
    if let Tag::Compound(map) = &mut tag {
        map.insert("CustomName".into(), Tag::String("x".into()));
    }
    block_entity_nbt::canonical(&tag).is_some_and(|tag| tag.get("CustomName").is_some())
}

fn mod_item_slots(
    world: &World,
    key: (i32, i32, i32),
    slot: u32,
) -> Result<usize, BlockEntityItemError> {
    let slots = world
        .block_entities
        .mod_container(world.block(key.0, key.1, key.2).0)
        .ok_or(BlockEntityItemError::Unavailable)?
        .slots;
    if slot as usize >= slots {
        return Err(BlockEntityItemError::SlotOutOfBounds {
            slot,
            slots: slots as u32,
        });
    }
    Ok(slots)
}

pub(super) fn block_entity_data_at(world: &World, block: &str, pos: [i32; 3]) -> Option<Compound> {
    let entity = loaded_block_entity(world, pos)?;
    save_without_metadata(world, (pos[0], pos[1], pos[2]), entity, block)
}

fn loaded_block_entity(world: &World, [x, y, z]: [i32; 3]) -> Option<&BlockEntity> {
    if !world.loaded(x, z) {
        return None;
    }
    stored_block_entity(world, [x, y, z])
}

fn stored_block_entity(world: &World, [x, y, z]: [i32; 3]) -> Option<&BlockEntity> {
    world
        .block_entities
        .get(&(x, y, z))
        .filter(|entity| !save::block_entity_placeholder(entity))
}

/// Whether an open menu holds the container at `key` (`isOwnContainer`): a double
/// chest's holds both halves, an ender chest's the block it was opened from.
fn menu_holds(menu: &Menu, key: (i32, i32, i32)) -> bool {
    match menu.slots {
        Slots::Block(at) => at == key,
        Slots::Double(first, second) => first == key || second == key,
        Slots::Ender => menu.pos == Some(key),
        Slots::Native => false,
    }
}

/// Debug builds: warn once per block that published a box beyond one block of its cell, where
/// collision never finds it.
fn warn_once_out_of_reach(block: Option<&str>) {
    static WARNED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let block = block.unwrap_or("?");
    let mut warned = WARNED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !warned.iter().any(|b| b == block) {
        warned.push(block.to_owned());
        log::warn!(
            "{block}: a published collision box reaches more than one block out of its cell, or \
             past an edge or a corner of it; collision finds a box only one block out through a \
             face, as vanilla's does a fence's"
        );
    }
}

#[cfg(test)]
#[path = "native_block_entity_refs/tests.rs"]
mod tests;
