// Block entity NBT read/write helpers for `/data` and `/setblock`.
impl Game<'_> {
    /// The block entity part of `BlockInput.place`: load the block entity
    /// from the argument's tag (read; `load_block_entity_nbt` reads SNBT); true when its saved data changed.
    pub(in crate::game) fn load_block_entity_tag(
        &mut self,
        pos: [i32; 3],
        mut tag: horizon_core::nbt::Tag,
    ) -> bool {
        self.normalize_command_block_data(pos, &mut tag);
        if self.pot_data(pos).is_some() {
            return self.set_pot_data(pos, &tag).unwrap_or(false);
        }
        if let Some(changed) = self.load_comparator_output(pos, &tag) {
            let changed = changed.unwrap_or(false);
            if changed {
                self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
            }
            return changed;
        }
        let key = (pos[0], pos[1], pos[2]);
        let was_auto = self.command_block_auto(key);
        let Some(e) = self.world.block_entities.get(&key) else {
            return false;
        };
        let name = self.data_block_name(pos);
        let before = horizon_client::save::block_entity_encode::encode(key, e, &name);
        if let Tag::Compound(c) = &mut tag {
            for k in ["id", "x", "y", "z"] {
                if let Some(v) = before.get(k) {
                    c.insert(k.into(), v.clone());
                }
            }
        }
        let Some((_, mut new)) = self.decode_block_entity_at(key, &tag) else {
            return false;
        };
        self.resolve_loaded_sign(pos, &mut new);
        let rolled = self.take_loot_table(key, &tag, &mut new);
        let after = horizon_client::save::block_entity_encode::encode(key, &new, &name);
        let metadata_changed = self.world.set_block_entity_metadata(key, &tag);
        let name_changed = self.load_block_name(key, &new, &tag);
        let cooldown_changed = if name == "minecraft:hopper" {
            let state = super::super::machines::HopperState::load(&tag);
            let changed = self
                .block_activity
                .hoppers
                .get(&self.world.block_entities.stored(key))
                .map_or(-1, |s| s.cooldown)
                != state.cooldown;
            self.block_activity
                .hoppers
                .insert(self.world.block_entities.stored(key), state);
            changed
        } else {
            false
        };
        let structure_mode = match &new {
            BlockEntity::StructureBlock(b) => Some(b.mode.serialized_name()),
            _ => None,
        };
        if let Some(mode) = structure_mode {
            // `StructureBlockEntity.loadAdditional` calls `updateBlockState()`
            // unconditionally, even when the serialized entity tag is unchanged.
            // State-only sync does not flip `/setblock` into reporting a change.
            self.set_mode_property(key, "minecraft:structure_block", mode);
        }
        if after == before && !rolled && !metadata_changed && !name_changed && !cooldown_changed {
            return false;
        }
        self.world.block_entities.insert(key, new);
        self.update_spawner_display(key);
        self.command_block_loaded(key, was_auto);
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
        true
    }
    fn normalize_command_block_components(&self, pos: [i32; 3], tag: &mut Tag) {
        let key = (pos[0], pos[1], pos[2]);
        if tag.get("components").is_some()
            && !matches!(
                self.world.block_entities.get(&key),
                Some(BlockEntity::Mod(_))
            )
        {
            save::normalize_block_entity_components(tag, &self.ui.registries);
        }
    }
    /// `BlockEntity.loadWithComponents` reads only the fields supported by
    /// the live block entity, regardless of the id supplied by the command.
    fn normalize_command_block_data(&self, pos: [i32; 3], tag: &mut Tag) {
        let key = (pos[0], pos[1], pos[2]);
        if let Some(entity) = self.world.block_entities.get(&key)
            && !matches!(entity, BlockEntity::Mod(_))
            && (tag.get("CustomName").is_some() || tag.get("lock").is_some())
        {
            let state = self.world.block(pos[0], pos[1], pos[2]);
            let name = &self.res.facts().get(state).name;
            let id = save::block_entity_id(entity, name);
            horizon_client::block_entity_item::filter_name_and_lock(id, tag);
        }
        self.normalize_command_block_components(pos, tag);
    }
    pub(in crate::game) fn data_block_name(&self, p: [i32; 3]) -> String {
        let state = self.world.block(p[0], p[1], p[2]);
        self.pack
            .assets
            .registry
            .state(state)
            .map_or_else(|| "minecraft:air".into(), |s| s.name.to_string())
    }

    /// Load the comparator's live output and stored component map. The outer
    /// option identifies comparators and the inner one reports whether loading
    /// succeeded and changed the saved data.
    pub(in crate::game) fn load_comparator_output(
        &mut self,
        p: [i32; 3],
        tag: &Tag,
    ) -> Option<Option<bool>> {
        let mut input = self.comparator_data(p)?;
        let before = input.clone();
        for field in ["OutputSignal", "components"] {
            if let Some(value) = tag.get(field) {
                set_key(&mut input, field, value.clone());
            } else if let Tag::Compound(map) = &mut input {
                map.remove(&field.into());
            }
        }
        let Some(mut normalized) = horizon_client::block_entity_nbt::canonical(&input) else {
            return Some(None);
        };
        if let Some(Tag::Int(value)) = normalized.get("OutputSignal") {
            let pos = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
            self.block_ticks.comparator_outputs.insert(pos, *value);
        }
        if let Tag::Compound(map) = &mut normalized {
            map.remove(&"keepPacked".into());
        }
        let changed = normalized != before;
        if normalized.get("components") != before.get("components") {
            super::super::spill::put_saved_entity(&mut self.world, p, normalized);
        }
        Some(Some(changed))
    }

    /// `ComparatorBlockEntity.saveAdditional`: the circuit holds the live
    /// output, and the chunk's saved block entity holds its explicit components.
    pub(in crate::game) fn comparator_data(&self, p: [i32; 3]) -> Option<Tag> {
        if self.data_block_name(p) != "minecraft:comparator" {
            return None;
        }
        let pos = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
        let saved = self
            .world
            .chunks
            .get(&(p[0] >> 4, p[2] >> 4))
            .and_then(|chunk| chunk.saved.as_deref())
            .and_then(|saved| {
                saved.block_entities.iter().find(|t| {
                    [t.get("x"), t.get("y"), t.get("z")]
                        .map(|v| save::number(v).unwrap_or(0) as i32)
                        == p
                        && save::text(t.get("id")).as_deref() == Some("minecraft:comparator")
                })
            });
        let output = self
            .block_ticks
            .comparator_outputs
            .get(&pos)
            .copied()
            .or_else(|| {
                let tag = horizon_client::block_entity_nbt::canonical(saved?)?;
                horizon_client::nbt_path::int_value(tag.get("OutputSignal")?)
            })
            .unwrap_or(0);
        let components = saved
            .and_then(|tag| tag.get("components"))
            .filter(|tag| matches!(tag, Tag::Compound(_)))
            .cloned()
            .unwrap_or_else(empty);
        Some(Tag::compound([
            ("id", Tag::String("minecraft:comparator".into())),
            ("x", Tag::Int(p[0])),
            ("y", Tag::Int(p[1])),
            ("z", Tag::Int(p[2])),
            ("components", components),
            ("OutputSignal", Tag::Int(output)),
        ]))
    }

    /// `PistonMovingBlockEntity.saveAdditional`, with full command metadata.
    fn moving_piston_data(&self, p: [i32; 3]) -> Option<Tag> {
        let pos = horizon_core::position::BlockPos::new(p[0], p[1], p[2]);
        let (_, piston) = self
            .block_ticks
            .moving_pistons
            .iter()
            .find(|(at, _)| *at == pos)?;
        let mut tag = self.moving_piston_to_nbt(pos, piston);
        // BlockEntity.saveWithoutMetadata includes the component map.
        set_key(&mut tag, "components", empty());
        Some(tag)
    }

    /// `BlockEntity.saveWithFullMetadata` of the block entity at `p`: no
    /// chunk-only keepPacked, and the lock and custom name the model does
    /// not hold. `None` where there is no block entity.
    pub(in crate::game) fn block_entity_nbt(&self, p: [i32; 3]) -> Option<Tag> {
        // A live moving piston is the level's block entity there (#9617).
        if let Some(tag) = self.moving_piston_data(p) {
            return Some(tag);
        }
        if let Some(tag) = self.comparator_data(p).or_else(|| self.pot_data(p)) {
            return Some(tag);
        }
        let key = (p[0], p[1], p[2]);
        let name = self.data_block_name(p);
        let e = self.world.block_entities.get(&key)?;
        // These stay stored until their own tick notices the block is gone;
        // vanilla removes them with the block.
        if matches!(e, BlockEntity::Sculk(_) | BlockEntity::CreakingHeart(_)) && !e.fits(&name) {
            return None;
        }
        let mut tag = save::block_entity_data(key, e, &name, self.world.block_lock(key));
        save::write_stored_block_entity_components(
            &mut tag,
            e,
            self.world.block_entity_source(key),
        );
        if name == "minecraft:hopper" {
            set_key(
                &mut tag,
                "TransferCooldown",
                Tag::Int(self.hopper_cooldown(key)),
            );
        }
        if let (Some(custom), Tag::Compound(map)) = (self.world.block_name(key), &mut tag) {
            map.entry("CustomName".into())
                .or_insert_with(|| custom.clone());
        }
        Self::write_pending_loot(&self.world, key, &name, &mut tag);
        Some(tag)
    }

    /// `BlockEntity.loadWithComponents` for the block entity at `key` from its full saved
    /// `tag` (id and position included): false when the tag doesn't decode.
    pub(in crate::game) fn load_block_entity_data(
        &mut self,
        key: (i32, i32, i32),
        tag: &Tag,
    ) -> bool {
        let mut normalized;
        let tag = if ["components", "CustomName", "lock"]
            .iter()
            .any(|key| tag.get(key).is_some())
        {
            normalized = tag.clone();
            self.normalize_command_block_data([key.0, key.1, key.2], &mut normalized);
            &normalized
        } else {
            tag
        };
        let state = self.world.block(key.0, key.1, key.2);
        let name = &self.res.facts().get(state).name;
        let Some((_, mut new)) = save::decode_block_entity_for_block(tag, name) else {
            return false;
        };
        new.clean_stacks(&self.items().component_defaults);
        self.resolve_loaded_sign([key.0, key.1, key.2], &mut new);
        self.take_loot_table(key, tag, &mut new);
        self.load_block_name(key, &new, tag);
        self.world.block_entities.insert(key, new);
        self.world.set_block_entity_metadata(key, tag);
        self.update_spawner_display(key);
        true
    }
    /// What `BlockDataAccessor.setData` tells the world after a load: `setChanged` and
    /// `sendBlockUpdated(3)`, even when the block state stays the same.
    pub(in crate::game) fn block_entity_updated(&mut self, key: (i32, i32, i32)) {
        use horizon_client::block_entity_types::{WATER_CAULDRON, type_for};
        if type_for(WATER_CAULDRON).is_some()
            && self
                .res
                .facts()
                .get(self.world.block(key.0, key.1, key.2))
                .name
                .as_ref()
                == WATER_CAULDRON
        {
            self.after_commit_here(super::super::transactions::After::CauldronData(key));
            return;
        }
        self.mark_block_entity_updated(key);
        let state = self.world.block(key.0, key.1, key.2);
        // Redraw what shows the block entity (signs, banners).
        let _ = self.world.set(key.0, key.1, key.2, state);
    }
}
