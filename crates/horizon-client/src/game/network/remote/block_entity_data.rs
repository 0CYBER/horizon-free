//! Applies block entity synchronization before notifying client listeners.
use super::*;
use mod_api::BlockEntityDataSource;
impl Game<'_> {
    /// `handleBlockEntityData`: the block entity at `pos`, when it is of the
    /// packet's type, loads the tag (`loadWithComponents`). An empty compound
    /// leaves stored fields unchanged; update packets still send a notice.
    pub(in crate::game) fn remote_block_entity_data(
        &mut self,
        pos: [i32; 3],
        kind: i32,
        source: BlockEntityDataSource,
        tag: &Tag,
    ) {
        let key = (pos[0], pos[1], pos[2]);
        let Some(name) = self
            .remote
            .as_ref()
            .and_then(|r| r.builtin.get("minecraft:block_entity_type")?.name(kind))
        else {
            return;
        };
        // A decorated pot is no block entity here: its tag is kept with the chunk.
        if name == "minecraft:decorated_pot" {
            if let Tag::Compound(fields) = tag
                && !fields.is_empty()
            {
                let mut full = fields.clone();
                full.insert("id".into(), Tag::String(name.into()));
                for (k, v) in ["x", "y", "z"].into_iter().zip(pos) {
                    full.insert(k.into(), Tag::Int(v));
                }
                crate::game::spill::put_saved_entity(&mut self.world, pos, Tag::Compound(full));
                // The section is drawn again with the pot's sherds.
                let state = self.world.block(pos[0], pos[1], pos[2]);
                let _ = self.world.set(pos[0], pos[1], pos[2], state);
            }
            return;
        }
        let block = self.world.block(pos[0], pos[1], pos[2]);
        let block_name = &self.res.facts().get(block).name;
        use horizon_client::block_entity_types::{WATER_CAULDRON, type_for};
        if block_name.as_ref() == WATER_CAULDRON
            && type_for(WATER_CAULDRON) == Some(name)
            && matches!(tag, Tag::Compound(_) | Tag::End)
            && self.world.is_loaded_at(pos[0], pos[1], pos[2])
            && !self.world.block_entities.contains_key(&key)
        {
            self.world.block_entities.insert(
                key,
                BlockEntity::Mod(Box::new(horizon_client::containers::ModBlockEntity::new(
                    name.to_owned(),
                    Default::default(),
                ))),
            );
        }
        let Tag::Compound(fields) = tag else {
            return;
        };
        // Only the declared type on one of its valid blocks accepts an update tag.
        let mut changed = false;
        if let Some(BlockEntity::Mod(m)) = self.world.block_entities.get_mut(&key)
            && m.id() == name
            && horizon_client::block_entity_types::valid(block_name, name) == Some(true)
        {
            let before = m.revision();
            // The shapes it published for its block come beside the mod's fields: a
            // record, or an empty compound for a clear. Anything else there is the mod's.
            let shapes_key = horizon_client::containers::SHAPES_KEY.into();
            let rest;
            let fields = match fields.get(&shapes_key) {
                Some(Tag::Compound(shapes))
                    if shapes.is_empty()
                        || horizon_client::containers::PublishedShapes::from_tag(shapes)
                            .is_some() =>
                {
                    m.receive_shapes_tag(shapes);
                    rest = {
                        let mut rest = fields.clone();
                        rest.remove(&shapes_key);
                        rest
                    };
                    &rest
                }
                _ => fields,
            };
            m.merge_update_tag(fields);
            changed = m.revision() != before;
            if source == BlockEntityDataSource::UpdatePacket || !fields.is_empty() {
                self.notify_block_entity_data_received(pos, source, fields);
            }
        }
        if changed {
            self.world.mark_block_dirty(pos[0], pos[1], pos[2]);
        }
        if let Some(BlockEntity::Mod(_)) = self.world.block_entities.get(&key) {
            return;
        }
        let Some(entity) = self.world.block_entities.get(&key) else {
            return;
        };
        if entity.id() != name || fields.is_empty() && !matches!(entity, BlockEntity::Conduit(_)) {
            return;
        }
        let mut full = fields.clone();
        full.insert("id".into(), Tag::String(name.into()));
        for (k, v) in ["x", "y", "z"].into_iter().zip(pos) {
            full.insert(k.into(), Tag::Int(v));
        }
        if let Some((_, mut loaded)) =
            horizon_client::save::decode_block_entity(&Tag::Compound(full))
        {
            keep_client_state(self.world.block_entities.get(&key), &mut loaded);
            let command_block = matches!(loaded, BlockEntity::CommandBlock(_));
            self.world.block_entities.insert(key, loaded);
            self.update_spawner_display(key);
            // The section is drawn again with what the block entity shows.
            let state = self.world.block(pos[0], pos[1], pos[2]);
            let _ = self.world.set(pos[0], pos[1], pos[2], state);
            if command_block {
                self.command_block_data_arrived(key);
            }
        }
    }
}

impl Game<'_> {
    pub(in crate::game) fn remote_block_entity_packet(
        &mut self,
        p: horizon_protocol::packets::play::BlockEntityData,
    ) {
        // ClientPacketListener.handleBlockEntityData looks up the block entity
        // through ClientChunkCache.getChunk, which is empty outside the window.
        if self.remote_chunk_in_range(p.pos[0] >> 4, p.pos[2] >> 4) {
            self.remote_block_entity_data(
                p.pos,
                p.kind,
                BlockEntityDataSource::UpdatePacket,
                &p.tag,
            );
        }
    }
}
