use super::native_block_entity_refs::save_with_metadata;
use crate::game::Game;
use horizon_client::containers::BlockEntity;
use horizon_core::nbt::{Compound, Tag};
use mod_api::{BlockEntityError, BlockEntityRef};

impl Game<'_> {
    pub(super) fn write_block_entity_data(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
        replace: bool,
        send: bool,
    ) -> Result<bool, BlockEntityError> {
        let (key, block) = self
            .native_block_entity_write_target(entity)
            .ok_or(BlockEntityError::Stale)?;
        let mut nbt = data;
        for field in ["id", "x", "y", "z"] {
            nbt.remove(&field.into());
        }
        // The shapes it published stand beside its data: no data write changes them.
        let shapes_key = horizon_client::containers::SHAPES_KEY;
        // One that never published any takes a record in the data, as a loaded block entity does.
        let published = match self.world.block_entities.get(&key) {
            Some(BlockEntity::Mod(current)) if current.shapes_tag().is_some() => {
                Some(current.clone())
            }
            _ => None,
        };
        if published.is_some() {
            nbt.remove(&shapes_key.into());
        }
        let nbt = Tag::Compound(nbt);
        if horizon_client::nbt_path::too_deep(&nbt, 0) {
            return Ok(false);
        }
        let Some(old) = self
            .world
            .block_entities
            .get(&key)
            .and_then(|current| save_with_metadata(&self.world, key, current, &block))
            .map(Tag::Compound)
        else {
            return Ok(false);
        };
        let base = if replace {
            let mut metadata = Compound::new();
            if let Tag::Compound(fields) = &old {
                for key in ["id", "x", "y", "z"] {
                    if let Some(value) = fields.get(&key.into()) {
                        metadata.insert(key.into(), value.clone());
                    }
                }
                if published.is_some()
                    && let Some(shapes) = fields.get(&shapes_key.into())
                {
                    metadata.insert(shapes_key.into(), shapes.clone());
                }
            }
            Tag::Compound(metadata)
        } else {
            old.clone()
        };
        let merged = horizon_client::data_cmd::merged(&base, &nbt);
        if merged == old {
            return Ok(false);
        }
        self.journal_block_entity(key);
        if !self.load_block_entity_data(key, &merged) {
            return Ok(false);
        }
        if let Some(old) = &published
            && let Some(BlockEntity::Mod(new)) = self.world.block_entities.get_mut(&key)
        {
            new.keep_shapes_of(old);
        }
        if send {
            self.block_entity_updated(key);
        }
        if block == horizon_client::block_entity_types::WATER_CAULDRON {
            self.after_commit_here(crate::game::transactions::After::Changed(key));
        } else {
            self.container_changed(key);
        }
        Ok(true)
    }

    /// Merges `data` and runs `BlockEntity.setChanged` without queueing a client update.
    pub(in crate::game) fn block_entity_merge_data_quiet(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(entity, data, false, false)
    }

    /// Replaces the saved payload and runs `BlockEntity.setChanged` without queueing a client update.
    pub(in crate::game) fn block_entity_replace_data_quiet(
        &mut self,
        entity: BlockEntityRef,
        data: Compound,
    ) -> Result<bool, BlockEntityError> {
        self.write_block_entity_data(entity, data, true, false)
    }

    /// `RandomizableContainer.setLootTable(ResourceKey<LootTable>, long)` for a declared
    /// mod container.
    pub(in crate::game) fn block_entity_set_loot_table(
        &mut self,
        entity: BlockEntityRef,
        table: &str,
        seed: i64,
    ) -> Result<bool, BlockEntityError> {
        let (key, _block) = self
            .native_block_entity_write_target(entity)
            .ok_or(BlockEntityError::Stale)?;
        let is_mod_container = matches!(
            self.world.block_entities.get(&key),
            Some(BlockEntity::Mod(m)) if !m.id().is_empty()
        ) && self.mod_container_slots_at(key).is_some();
        if !is_mod_container {
            return Ok(false);
        }
        let Some(normalized) = horizon_client_core::identifier::normalize_id(table)
            .filter(|id| id.split_once(':').is_some_and(|(_, path)| !path.is_empty()))
        else {
            return Ok(false);
        };
        let stored = self.world.block_entities.stored(key);
        let same = self
            .world
            .chunks
            .get(&(stored.0 >> 4, stored.2 >> 4))
            .and_then(|c| c.saved.as_ref())
            .and_then(|s| s.pending_loot.get(&stored))
            .is_some_and(|existing| {
                existing.table_id() == normalized && existing.seed_value().unwrap_or(0) == seed
            });
        if same {
            return Ok(false);
        }
        let next = horizon_client::save::PendingContainerLoot {
            table: Tag::String(normalized.as_str().into()),
            seed: (seed != 0).then_some(Tag::Long(seed)),
        };
        self.journal_block_entity(key);
        self.world.with_chunk_extras(stored, |extras| {
            extras.pending_loot.insert(stored, next);
        });
        self.world.modified.insert((stored.0 >> 4, stored.2 >> 4));
        Ok(true)
    }

    /// `RandomizableContainer.unpackLootTable(null)`: rolls a waiting loot table into the
    /// container's empty slots and clears the pending table.
    pub(in crate::game) fn block_entity_unpack_loot_table(
        &mut self,
        entity: BlockEntityRef,
    ) -> Result<bool, BlockEntityError> {
        let key = self
            .native_block_entity_write_key(entity)
            .ok_or(BlockEntityError::Stale)?;
        let stored = self.world.block_entities.stored(key);
        let has_pending = self
            .world
            .chunks
            .get(&(stored.0 >> 4, stored.2 >> 4))
            .and_then(|c| c.saved.as_ref())
            .is_some_and(|s| s.pending_loot.contains_key(&stored));
        if !has_pending {
            return Ok(false);
        }
        self.journal_block_entity(key);
        self.unpack_loot(crate::game::container_loot::LootTarget::Block(key), None);
        if self.world.block_entity_extras(key).pending_loot.is_some() {
            return Ok(false);
        }
        self.container_changed(key);
        Ok(true)
    }
}
