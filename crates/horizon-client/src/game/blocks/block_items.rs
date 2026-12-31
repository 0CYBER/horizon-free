//! Block entities and the items that carry them
//! (`horizon_client::block_entity_item`): the item Pick Block gives, with the
//! block entity's data on Ctrl in creative, and the data and components a
//! placed item gives its block entity.
use super::Game;
use horizon_client::{
    Result, block_entity_item, block_entity_nbt, containers::BlockEntity, item_data,
    items::ItemStack, save,
};
use horizon_core::nbt::{Compound, JavaString, Tag};
use horizon_world::{
    level::{Behaviours, classes::Class, flags},
    registry::{BlockRegistry, BlockStateId},
};

/// The component patch of `stack`.
fn components(stack: &ItemStack) -> Compound {
    match item_data::encode_components(stack) {
        Some(Tag::Compound(c)) => c,
        _ => Compound::new(),
    }
}

/// `patch`'s components onto `stack`, over its own.
fn apply_patch(stack: &mut ItemStack, patch: Compound) {
    if patch.is_empty() {
        return;
    }
    let mut all = components(stack);
    all.extend(patch);
    (stack.damage, stack.extra) = item_data::decode_components(Some(&Tag::Compound(all)));
}

/// `BlockItemStateProperties.updateState`: `state` with the stack's
/// `minecraft:block_state` properties the block has set on it, or `state`
/// itself when the stack carries none (or none it can take). Vanilla
/// applies each property on its own and skips a value the block does not
/// take (`updateState` falls back per property), so a bogus value for one
/// property drops only that property, not the whole component.
pub(super) fn item_block_state_in(
    registry: &BlockRegistry,
    state: BlockStateId,
    stack: &ItemStack,
) -> BlockStateId {
    let Some(Tag::Compound(saved)) = stack.data().and_then(|d| d.other("minecraft:block_state"))
    else {
        return state;
    };
    let Some(current) = registry.state(state) else {
        return state;
    };
    // Only the properties the block has, and only where they change it.
    let props: Vec<(String, String)> = saved
        .iter()
        .filter_map(|(k, v)| match v {
            Tag::String(v) => Some((k.to_string_lossy(), v.to_string_lossy())),
            _ => None,
        })
        .filter(|(k, v)| current.properties.get(k).is_some_and(|old| old != v))
        .collect();
    let mut new = state;
    for (k, v) in &props {
        let Some(mut s) = registry.state(new).cloned() else {
            return state;
        };
        s.properties.insert(k.clone(), v.clone());
        if let Ok(resolved) = registry.resolve(&s) {
            new = resolved;
        }
    }
    new
}

pub(super) fn loaded_block_name(entity: &BlockEntity, tag: &Tag) -> Option<Tag> {
    match entity {
        BlockEntity::Banner(_) | BlockEntity::Sign(_) => None,
        BlockEntity::Mod(_) => {
            save::text(tag.get("CustomName")).map(|name| Tag::String(name.as_str().into()))
        }
        _ => tag.get("CustomName").and_then(block_entity_nbt::component),
    }
}

/// `BlockState.getCloneItemStack`'s item: the block's own item, unless the
/// block overrides it. A block with no item of its own still has one to pick:
/// a stem's seeds, a crop's seed item, a vine's harvest.
fn clone_item<'a>(name: &str, block_item: &'a str) -> &'a str {
    match name {
        // StemBlock and AttachedStemBlock: the seeds it grew from.
        "minecraft:pumpkin_stem" | "minecraft:attached_pumpkin_stem" => "minecraft:pumpkin_seeds",
        "minecraft:melon_stem" | "minecraft:attached_melon_stem" => "minecraft:melon_seeds",
        // CropBlock.getCloneItemStack: new ItemStack(getBaseSeedId()).
        "minecraft:wheat" => "minecraft:wheat_seeds",
        "minecraft:carrots" => "minecraft:carrot",
        "minecraft:potatoes" => "minecraft:potato",
        "minecraft:beetroots" => "minecraft:beetroot_seeds",
        "minecraft:torchflower_crop" => "minecraft:torchflower_seeds",
        // BambooSaplingBlock, SweetBerryBushBlock and the two cave vine
        // blocks: new ItemStack(their harvest item).
        "minecraft:bamboo_sapling" => "minecraft:bamboo",
        "minecraft:sweet_berry_bush" => "minecraft:sweet_berries",
        "minecraft:cave_vines" | "minecraft:cave_vines_plant" => "minecraft:glow_berries",
        // BigDripleafStemBlock: new ItemStack(Blocks.BIG_DRIPLEAF).
        "minecraft:big_dripleaf_stem" => "minecraft:big_dripleaf",
        // GrowingPlantBodyBlock: new ItemStack(getHeadBlock()), the block that
        // carries the item.
        "minecraft:kelp_plant" => "minecraft:kelp",
        // TallSeagrassBlock.getCloneItemStack: new ItemStack(Blocks.SEAGRASS),
        // for both halves of a plant whose own item is air.
        "minecraft:tall_seagrass" => "minecraft:seagrass",
        "minecraft:twisting_vines_plant" => "minecraft:twisting_vines",
        "minecraft:weeping_vines_plant" => "minecraft:weeping_vines",
        // CandleCakeBlock: new ItemStack(Blocks.CAKE), for every colour and
        // the plain `minecraft:candle_cake`, whose own item is air.
        _ if name == "minecraft:candle_cake" || name.ends_with("_candle_cake") => "minecraft:cake",
        _ => block_item,
    }
}

fn picked_item<'a>(
    behaviours: &'a Behaviours,
    state: BlockStateId,
    item: &'a str,
) -> Option<&'a str> {
    let plant = behaviours.data(state);
    let potted = plant
        .is(Class::FlowerPot)
        .then_some(plant.link)
        .flatten()
        .map(|block| &*behaviours.block_data(block).item)
        .filter(|item| *item != "minecraft:air");
    Some(potted.unwrap_or(item)).filter(|item| *item != "minecraft:air")
}

impl Game<'_> {
    /// Plain projection for the existing container-title consumers. The live
    /// `BaseContainerBlockEntity` name remains a Component, not rendered text.
    pub(super) fn block_name_plain(&self, key: (i32, i32, i32)) -> Option<String> {
        self.world.block_name(key).map(|name| match name {
            Tag::String(text) => text.to_string_lossy(),
            component => horizon_client::component::name_text(component).plain(),
        })
    }

    /// The block entity at `key` as vanilla saves it.
    fn saved_block_entity(&self, key: (i32, i32, i32)) -> Option<Tag> {
        let block = &self
            .res
            .facts()
            .get(self.world.block(key.0, key.1, key.2))
            .name;
        let Some(entity) = self.world.block_entities.get(&key) else {
            let pos = [key.0, key.1, key.2];
            let tag = match block.as_ref() {
                "minecraft:comparator" => self.comparator_data(pos),
                "minecraft:decorated_pot" => self.pot_data(pos),
                _ => None,
            }?;
            return block_entity_nbt::canonical(&tag);
        };
        let mut tag = save::block_entity_data(key, entity, block, self.world.block_lock(key));
        save::write_stored_block_entity_components(
            &mut tag,
            entity,
            self.world.block_entity_source(key),
        );
        if let (Some(name), Tag::Compound(map)) = (self.world.block_name(key), &mut tag) {
            map.insert("CustomName".into(), name.clone());
        }
        Self::write_pending_loot(&self.world, key, block, &mut tag);
        if matches!(entity, BlockEntity::Mod(_)) {
            // The mod owns its serializer; the vanilla canonicalizer only knows
            // vanilla entity types and must not discard this instance's data.
            Some(tag)
        } else {
            block_entity_nbt::canonical(&tag)
        }
    }

    /// The `CustomName` a block entity loads from `tag`
    /// (`BaseContainerBlockEntity.loadAdditional`): kept beside the model in
    /// `block_names`, and dropped when the tag has none. Banners and signs
    /// keep their name themselves. True when the name changed.
    pub(super) fn load_block_name(
        &mut self,
        key: (i32, i32, i32),
        entity: &BlockEntity,
        tag: &Tag,
    ) -> bool {
        if matches!(entity, BlockEntity::Banner(_) | BlockEntity::Sign(_)) {
            return false;
        }
        self.world
            .set_block_name(key, loaded_block_name(entity, tag))
    }

    /// `BlockState.getCloneItemStack` of the block at `pos`, then, with
    /// `include_data`, `ServerGamePacketListenerImpl.addBlockDataToItem`.
    pub(super) fn picked_stack(&self, pos: [i32; 3], include_data: bool) -> Option<ItemStack> {
        let mut stack = self.clone_stack(pos, include_data)?;
        if include_data {
            self.add_block_data(pos, &mut stack);
        }
        Some(stack)
    }

    /// `ServerGamePacketListenerImpl.addBlockDataToItem`: the block entity at
    /// `pos`, if any, onto `stack` (`BlockItem.setBlockEntityData`, then
    /// `ItemStack.applyComponents(collectComponents())`).
    pub(super) fn add_block_data(&self, pos: [i32; 3], stack: &mut ItemStack) {
        if let Some(mut saved) = self.saved_block_entity((pos[0], pos[1], pos[2])) {
            crate::game::api_values::merge_components(&mut saved, self.mod_entity_components(pos));
            apply_patch(stack, block_entity_item::pick(&saved));
        }
    }

    /// `BlockState.getCloneItemStack` of the block at `pos`: the item alone,
    /// with what the block itself puts on it; `include_data` as vanilla passes it.
    pub(super) fn clone_stack(&self, pos: [i32; 3], include_data: bool) -> Option<ItemStack> {
        let key = (pos[0], pos[1], pos[2]);
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let facts = self.res.facts().get(state);
        // PistonHeadBlock.getCloneItemStack: the piston the head belongs to.
        let head = self
            .pack
            .assets
            .registry
            .state(state)
            .filter(|s| s.name.as_str() == "minecraft:piston_head")
            .map(|s| match s.properties.get("type") {
                Some(t) if t == "sticky" => "minecraft:sticky_piston",
                _ => "minecraft:piston",
            });
        let item = clone_item(&facts.name, head.unwrap_or(&facts.pick_item));
        // FlowerPotBlock.getCloneItemStack: a potted plant picks as that plant
        // (`new ItemStack(potted)`), an empty pot as the pot itself.
        let item = picked_item(self.res.behaviours(), state, item)?;
        let mut stack = ItemStack::new(item, 1);
        let mut patch = Compound::new();
        // BeehiveBlock.getCloneItemStack: the honey level as the item's block state.
        if include_data
            && let Some(level) = self
                .pack
                .assets
                .registry
                .state(state)
                .filter(|s| {
                    matches!(
                        horizon_client::block_entity_types::factory_acts_as(&s.name),
                        "minecraft:beehive" | "minecraft:bee_nest"
                    )
                })
                .and_then(|s| s.properties.get("honey_level"))
        {
            patch.insert(
                "minecraft:block_state".into(),
                Tag::compound([("honey_level", Tag::String(level.as_str().into()))]),
            );
        }
        // CopperGolemStatueBlock.getCloneItemStack: the statue's pose as the item's
        // block_state (`CopperGolemStatueBlockEntity.getItem`), data or not.
        if let Some(pose) = self
            .pack
            .assets
            .registry
            .state(state)
            .filter(|s| s.name.ends_with("copper_golem_statue"))
            .and_then(|s| s.properties.get("copper_golem_pose"))
        {
            patch.insert(
                "minecraft:block_state".into(),
                Tag::compound([("copper_golem_pose", Tag::String(pose.as_str().into()))]),
            );
        }
        // LightBlock.getCloneItemStack, setLightOnStack: the light's level as
        // the item's block state, whether or not the block data is picked.
        if let Some(level) = self
            .pack
            .assets
            .registry
            .state(state)
            .filter(|s| s.name.as_str() == "minecraft:light")
            .and_then(|s| s.properties.get("level"))
        {
            patch.insert(
                "minecraft:block_state".into(),
                Tag::compound([("level", Tag::String(level.as_str().into()))]),
            );
        }
        // AbstractBannerBlock.getCloneItemStack: the banner's own item
        // (BannerBlockEntity.getItem), data or not.
        let banner = matches!(
            self.world.block_entities.get(&key),
            Some(BlockEntity::Banner(_))
        );
        // DecoratedPotBlock.getCloneItemStack: createDecoratedPotInstance, the
        // sherds only.
        let pot = &*facts.name == "minecraft:decorated_pot";
        // CopperGolemStatueBlockEntity.getItem: collectComponents (the golem's
        // custom name), data or not.
        let statue = matches!(
            self.world.block_entities.get(&key),
            Some(BlockEntity::CopperGolemStatue(_))
        );
        if (banner || pot || statue)
            && let Some(saved) = self.saved_block_entity(key)
        {
            let mut picked = block_entity_item::pick(&saved);
            if pot {
                picked.retain(|k, _| *k == JavaString::from("minecraft:pot_decorations"));
            }
            patch.extend(picked);
        }
        apply_patch(&mut stack, patch);
        Some(stack)
    }

    /// `BlockState.getCloneItemStack` of the block at `pos` for the acting
    /// player: the block's own clone item unless a block part's
    /// `clone_item_stack` answers in its place. Does not copy block-entity
    /// data (`add_block_data`).
    pub(in crate::game) fn acting_clone_stack(
        &self,
        pos: [i32; 3],
        include_data: bool,
    ) -> Option<ItemStack> {
        let stack = self.clone_stack(pos, include_data);
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let mut replacement = None;
        self.native_clone_item_stack(
            self.dim.level(),
            horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
            &self.res.facts().get(state).name,
            state,
            include_data,
            &mut replacement,
        );
        replacement.or(stack)
    }

    /// `ShulkerBoxBlock.playerWillDestroy`: a Creative player's filled box is
    /// one item at the block center, with collectComponents and the default pickup delay.
    /// This direct spawn intentionally does not use the block_drops gamerule.
    pub(super) fn drop_creative_shulker(&mut self, pos: [i32; 3]) {
        let key = (pos[0], pos[1], pos[2]);
        // `RandomizableContainerBlockEntity.isEmpty` rolls its loot table, for no player.
        self.unpack_loot(crate::game::container_loot::LootTarget::Block(key), None);
        let filled = matches!(self.world.block_entities.get(&key), Some(BlockEntity::Chest(items))
            if items.iter().flatten().any(|s| s.count > 0));
        if !filled {
            return;
        }
        let Some(saved) = self.saved_block_entity(key) else {
            return;
        };
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let item = self.res.facts().get(state).item.clone();
        // An item that places no shulker box cannot keep them: the break spills them.
        if !crate::game::spill::places_shulker_box(self.res.items(), &item) {
            return;
        }
        let mut stack = ItemStack::new(&item, 1);
        let patch = block_entity_item::collected_components(&saved);
        (stack.damage, stack.extra) = item_data::decode_components(Some(&Tag::Compound(patch)));
        if self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.provenance_on())
        {
            stack.stack_id = self.world.block_stack_id(key);
            if let Some(BlockEntity::Chest(items)) = self.world.block_entities.get(&key) {
                stack.data_mut().container = items
                    .iter()
                    .enumerate()
                    .filter_map(|(slot, stack)| Some((slot as u8, stack.clone()?)))
                    .collect();
            }
        }
        self.spawn_item_own(stack, pos.map(|v| f64::from(v) + 0.5), 10);
    }

    /// `BlockItem.updateBlockStateFromTag`: the properties of the item's
    /// `block_state` component (a hive's honey level, a statue's pose) set on
    /// the block just placed at `pos`. Returns the state it has now.
    pub(super) fn provenance_place_shulker(
        &mut self,
        pos: [i32; 3],
        from: horizon_core::provenance::Location,
        mut stack: ItemStack,
        actor: horizon_core::provenance::Actor,
    ) {
        use horizon_core::provenance::{Cause, Location, Transaction};
        let key = (pos[0], pos[1], pos[2]);
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let facts = self.res.facts().get(state);
        if !self.res.behaviours().is_shulker_box(state) || stack.item != facts.item {
            return;
        }
        let Some(lan) = self.lan.as_mut() else { return };
        let tick = lan.hub.ticks;
        let Some(mut observer) = lan.hub.provenance_host_mut() else {
            return;
        };
        let Some(entity) = self.world.block_entities.get_mut(&key) else {
            return;
        };
        let dim = horizon_client::lan::provenance::dimension_id(self.dim.id());
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let mut before = observer.snapshot(&max);
        before.stack(from, &mut stack);
        let before = before.finish();
        block_entity_item::preserve_placed_contents(&stack, entity.slots_mut());
        let mut view = observer.hygiene_and_collect(&max);
        for (slot, stack) in entity.slots_mut().iter_mut().enumerate() {
            view.slot(
                Location::Block {
                    dim,
                    pos,
                    slot: slot as u16,
                },
                stack,
            );
        }
        let mut after = view.finish();
        if stack.stack_id.is_tracked() {
            self.world.set_block_stack_id(key, stack.stack_id);
            after.push(super::saving::placed_shulker(
                dim,
                pos,
                stack.stack_id,
                stack.item,
            ));
        }
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
        observer.transaction(
            &Transaction::new(tick, actor, Cause::Place)
                .before(&before)
                .after(&after),
        );
    }

    /// `BlockItemStateProperties.updateState` (see [`item_block_state_in`]).
    pub(super) fn item_block_state(&self, state: BlockStateId, stack: &ItemStack) -> BlockStateId {
        item_block_state_in(&self.pack.assets.registry, state, stack)
    }

    pub(super) fn apply_item_block_state(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        stack: &ItemStack,
    ) -> Result<BlockStateId> {
        let new = self.item_block_state(state, stack);
        if new != state {
            // `level.setBlock(pos, modifiedState, 2)`: no neighbour pass.
            self.level_set_with_flags(pos, new, flags::UPDATE_CLIENTS)?;
            Ok(new)
        } else {
            Ok(state)
        }
    }

    /// `BlockItem.updateBlockEntityComponents` on a client's level, for the
    /// block it predicts at `pos`: the block entity takes the stack's
    /// components but not its `block_entity_data` (`updateCustomBlockEntityTag`
    /// returns on a client), so a copied sign's editor opens with its text (#8102).
    pub(super) fn apply_predicted_item(&mut self, pos: [i32; 3], stack: &ItemStack) {
        let mut stack = stack.clone();
        if stack.data().is_some() {
            stack
                .data_mut()
                .set_other(block_entity_item::BLOCK_ENTITY_DATA, None);
        }
        self.apply_placed_item(pos, &stack, false);
    }

    /// `BlockItem.updateCustomBlockEntityTag` and `updateBlockEntityComponents`
    /// for the block entity just placed at `pos` from `stack`; `game_master`:
    /// the placer can use game master blocks (a dispenser can't).
    pub(super) fn apply_placed_item(
        &mut self,
        pos: [i32; 3],
        stack: &ItemStack,
        game_master: bool,
    ) {
        let key = (pos[0], pos[1], pos[2]);
        let Some(saved) = self.saved_block_entity(key) else {
            return;
        };
        self.pending.banner.remove(&pos);
        let placed = block_entity_item::place(&saved, &components(stack), game_master);
        if placed == saved {
            return;
        }
        if !self.world.block_entities.contains_key(&key) {
            if self.set_pot_data(pos, &placed).is_none()
                && self.load_comparator_output(pos, &placed).flatten() == Some(true)
            {
                self.mark_block_entity_updated(key);
            }
            return;
        }
        let block = self.world.block(pos[0], pos[1], pos[2]);
        let name = &self.res.facts().get(block).name;
        let Some((_, mut entity)) = save::decode_block_entity_for_block(&placed, name) else {
            return;
        };
        if self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.provenance_on())
            && !self.creative
            && stack.count == 1
            && self.res.behaviours().is_shulker_box(block)
        {
            block_entity_item::preserve_placed_contents(stack, entity.slots_mut());
        }
        entity.clean_stacks(&self.items().component_defaults);
        // The new crafter's state flag (CrafterBlock.newBlockEntity), which
        // its saved data has no part of.
        if let (BlockEntity::Crafter(new), Some(BlockEntity::Crafter(old))) =
            (&mut entity, self.world.block_entities.get(&key))
        {
            new.state_triggered = old.state_triggered;
        }
        self.resolve_loaded_sign(pos, &mut entity);
        self.take_loot_table(key, &placed, &mut entity);
        self.load_block_name(key, &entity, &placed);
        self.world.set_block_entity_metadata(key, &placed);
        self.world.block_entities.insert(key, entity);
        self.update_spawner_display(key);
    }
}

#[cfg(test)]
#[path = "block_items/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "block_items/plain_name_overlay_tests.rs"]
mod plain_name_overlay_tests;

#[cfg(test)]
#[path = "block_items/styled_name_model_tests.rs"]
mod styled_name_model_tests;

#[cfg(test)]
#[path = "tests/item_block_state_tests.rs"]
mod item_block_state_tests;
