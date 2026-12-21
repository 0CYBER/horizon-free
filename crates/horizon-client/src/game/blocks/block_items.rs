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
    registry::BlockStateId,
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
        let name = if matches!(entity, BlockEntity::Mod(_)) {
            save::text(tag.get("CustomName")).map(|name| Tag::String(name.as_str().into()))
        } else {
            tag.get("CustomName").and_then(block_entity_nbt::component)
        };
        self.world.set_block_name(key, name)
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
                .filter(|s| matches!(s.name.as_str(), "minecraft:beehive" | "minecraft:bee_nest"))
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
        let filled = matches!(self.world.block_entities.get(&key), Some(BlockEntity::Chest(items))
            if items.iter().flatten().any(|s| s.count > 0));
        if !filled {
            return;
        }
        let Some(saved) = self.saved_block_entity(key) else {
            return;
        };
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let mut stack = ItemStack::new(&self.res.facts().get(state).item, 1);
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
        if !super::storage::is_shulker_box(&facts.name) || stack.item != facts.item {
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

    pub(super) fn apply_item_block_state(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        stack: &ItemStack,
    ) -> Result<BlockStateId> {
        let Some(Tag::Compound(saved)) =
            stack.data().and_then(|d| d.other("minecraft:block_state"))
        else {
            return Ok(state);
        };
        let Some(current) = self.pack.assets.registry.state(state) else {
            return Ok(state);
        };
        // Only the properties the block has.
        let props: Vec<(String, String)> = saved
            .iter()
            .filter_map(|(k, v)| match v {
                Tag::String(v) => Some((k.to_string_lossy(), v.to_string_lossy())),
                _ => None,
            })
            .filter(|(k, v)| current.properties.get(k).is_some_and(|old| old != v))
            .collect();
        let props: Vec<(&str, &str)> = props.iter().map(|(k, v)| (&**k, &**v)).collect();
        match self.with_props(state, &props) {
            Some(new) if !props.is_empty() && new != state => {
                // `level.setBlock(pos, modifiedState, 2)`: no neighbour pass.
                self.level_set_with_flags(pos, new, flags::UPDATE_CLIENTS)?;
                Ok(new)
            }
            _ => Ok(state),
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
            && super::storage::is_shulker_box(name)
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
        if matches!(entity, BlockEntity::Mod(_)) {
            self.take_loot_table(key, &placed, &mut entity);
        }
        self.load_block_name(key, &entity, &placed);
        self.world.set_block_entity_metadata(key, &placed);
        self.world.block_entities.insert(key, entity);
        self.update_spawner_display(key);
    }
}

#[cfg(test)]
mod tests {
    use super::{clone_item, picked_item};

    #[test]
    fn a_potted_plant_picks_its_plant_and_an_empty_pot_the_pot() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("block-behaviours.json").exists() {
            return;
        }
        let registry = horizon_world::level::data::load_registry(&root).unwrap();
        let behaviours = horizon_world::level::Behaviours::load(&registry, &root).unwrap();
        let pick = |block: &str, own: &'static str| {
            let state = registry.default_state(block).unwrap();
            picked_item(&behaviours, state, own).map(str::to_owned)
        };
        assert_eq!(
            pick("minecraft:potted_dandelion", "minecraft:air").as_deref(),
            Some("minecraft:dandelion")
        );
        assert_eq!(
            pick("minecraft:potted_oak_sapling", "minecraft:air").as_deref(),
            Some("minecraft:oak_sapling")
        );
        assert_eq!(
            pick("minecraft:flower_pot", "minecraft:flower_pot").as_deref(),
            Some("minecraft:flower_pot")
        );
        assert_eq!(
            pick("minecraft:stone", "minecraft:stone").as_deref(),
            Some("minecraft:stone")
        );
        assert_eq!(pick("minecraft:fire", "minecraft:air"), None);
    }

    /// `StemBlock.getCloneItemStack` and `AttachedStemBlock.getCloneItemStack`:
    /// pumpkin and melon stems, attached or not, pick the seed they grew from;
    /// a block without an override still picks its own item.
    #[test]
    fn stems_pick_their_seeds_and_blocks_their_item() {
        for (stem, seed) in [
            ("minecraft:pumpkin_stem", "minecraft:pumpkin_seeds"),
            ("minecraft:attached_pumpkin_stem", "minecraft:pumpkin_seeds"),
            ("minecraft:melon_stem", "minecraft:melon_seeds"),
            ("minecraft:attached_melon_stem", "minecraft:melon_seeds"),
        ] {
            assert_eq!(clone_item(stem, "minecraft:air"), seed, "{stem}");
        }
        assert_eq!(
            clone_item("minecraft:stone", "minecraft:stone"),
            "minecraft:stone"
        );
    }
    /// The blocks whose `getCloneItemStack` override returns something other
    /// than their own item: a crop's seed item, a sapling's bamboo, a cave
    /// vine's glow berries, a stem block's head. Each of them has no item of
    /// its own, so pick block gave nothing before; a block with an item is
    /// still untouched.
    #[test]
    fn blocks_without_an_item_pick_as_their_harvest() {
        for (block, item) in [
            ("minecraft:wheat", "minecraft:wheat_seeds"),
            ("minecraft:carrots", "minecraft:carrot"),
            ("minecraft:potatoes", "minecraft:potato"),
            ("minecraft:beetroots", "minecraft:beetroot_seeds"),
            ("minecraft:torchflower_crop", "minecraft:torchflower_seeds"),
            ("minecraft:bamboo_sapling", "minecraft:bamboo"),
            ("minecraft:sweet_berry_bush", "minecraft:sweet_berries"),
            ("minecraft:cave_vines", "minecraft:glow_berries"),
            ("minecraft:cave_vines_plant", "minecraft:glow_berries"),
            ("minecraft:big_dripleaf_stem", "minecraft:big_dripleaf"),
            ("minecraft:kelp_plant", "minecraft:kelp"),
            ("minecraft:tall_seagrass", "minecraft:seagrass"),
            ("minecraft:twisting_vines_plant", "minecraft:twisting_vines"),
            ("minecraft:weeping_vines_plant", "minecraft:weeping_vines"),
            ("minecraft:candle_cake", "minecraft:cake"),
            ("minecraft:white_candle_cake", "minecraft:cake"),
            ("minecraft:light_blue_candle_cake", "minecraft:cake"),
        ] {
            assert_eq!(clone_item(block, "minecraft:air"), item, "{block}");
        }
        assert_eq!(
            clone_item("minecraft:sweet_berries", "minecraft:sweet_berries"),
            "minecraft:sweet_berries"
        );
        assert_eq!(
            clone_item("minecraft:cake", "minecraft:cake"),
            "minecraft:cake"
        );
    }

    /// A mod block entity's data rides its item through the game: Ctrl+Pick
    /// Block (`addBlockDataToItem`) puts it on the stack, placing the stack
    /// (`BlockItem.updateCustomBlockEntityTag`) loads it into the new block
    /// entity, and `/give` takes the declared type and refuses an unknown one.
    #[test]
    #[ignore = "daily"]
    fn a_mod_block_entity_rides_its_item_through_the_game() {
        use super::super::native_entity_refs::tests::{run_fresh_cases, with_game_at};
        use super::components;
        use horizon_client::{chunk::Chunk, containers::BlockEntity};
        use mod_api::{self, *};
        use std::sync::Arc;

        const CHILD: &str = "HORIZON_MOD_BLOCK_ENTITY_ITEM_CHILD";
        if run_fresh_cases(
            "game::block_items::tests::a_mod_block_entity_rides_its_item_through_the_game",
            CHILD,
            &["game"],
        ) {
            return;
        }
        const CRATE: &str = "item_test:crate";
        struct Crate;
        #[mod_api::horizon_part]
        impl BlockPart for Crate {}
        #[mod_api::horizon_part]
        impl BlockEntityPart for Crate {
            fn block_entity(
                &self,
                _: LevelSide<'_>,
                _: &mut BlockEntityEvent<'_>,
            ) -> Option<Compound> {
                Some(Compound::from([("Amount".into(), Tag::Int(0))]))
            }
        }
        struct TestMod;
        #[mod_api::__subscriptions]
        impl Hooks for TestMod {
            fn register(&self, registrar: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let kind = registrar
                    .block_entity_type("crate")
                    .blocks(&[CRATE])
                    .build();
                registrar
                    .block_entity_part(&kind, Crate)
                    .expect("native type");
            }
            fn blocks(&self, _context: &mod_api::RegistrationContext, event: &mut BlocksEvent<'_>) {
                event
                    .blocks
                    .push(mod_api::Block::new(CRATE, "minecraft:white_banner"));
            }
        }
        let mods: Mods = Arc::from([ModEntry::new("item_test", Box::new(TestMod))]);
        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();
        let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let root = super::super::mods::content_root(&base, &Default::default())
            .unwrap()
            .prepared()
            .to_path_buf();
        with_game_at(root, |game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let state = game.pack.assets.registry.default_state(CRATE).unwrap();
            for x in [1, 2] {
                assert_eq!(
                    game.level_set_block(level, [x, 64, 0], state, BlockUpdateFlags::NONE),
                    Ok(true)
                );
            }
            let Some(BlockEntity::Mod(first)) = game.world.block_entities.get_mut(&(1, 64, 0))
            else {
                panic!("no mod block entity");
            };
            first.nbt.insert("Amount".into(), Tag::Int(2000));
            // A component it was placed with (`BlockEntity.components`).
            let name =
                Compound::from([("minecraft:custom_name".into(), Tag::String("Box".into()))]);
            first
                .nbt
                .insert("components".into(), Tag::Compound(name.clone()));

            let picked = game.picked_stack([1, 64, 0], true).expect("picked");
            assert_eq!(&*picked.item, CRATE);
            let patch = components(&picked);
            let data = patch
                .get(&"minecraft:block_entity_data".into())
                .expect("data");
            assert_eq!(data.get("id"), Some(&Tag::String(CRATE.into())));
            assert_eq!(data.get("Amount"), Some(&Tag::Int(2000)));
            assert_eq!(data.get("x"), None);
            assert_eq!(data.get("components"), None);
            assert_eq!(
                patch.get(&"minecraft:custom_name".into()),
                Some(&Tag::String("Box".into()))
            );
            // Without Ctrl the item carries nothing.
            let plain = game.picked_stack([1, 64, 0], false).expect("picked");
            assert!(!components(&plain).contains_key(&"minecraft:block_entity_data".into()));

            game.apply_placed_item([2, 64, 0], &picked, false);
            let Some(BlockEntity::Mod(second)) = game.world.block_entities.get(&(2, 64, 0)) else {
                panic!("placing replaced the mod block entity");
            };
            assert_eq!(second.nbt.get(&"Amount".into()), Some(&Tag::Int(2000)));
            assert_eq!(
                second.nbt.get(&"components".into()),
                Some(&Tag::Compound(name))
            );

            // The game's own command tree and registries, as a world opens
            // them; this headless game has no player for the give to reach, so
            // the parse, where the data's type is checked, is what runs.
            game.build_registries();
            game.ui.registries.permission = 4;
            let commands = game.ui.dispatcher.0.clone();
            let give = |kind: &str| {
                let command =
                    format!("give @s {CRATE}[block_entity_data={{id:\"{kind}\",Amount:7}}]");
                commands
                    .parse(&command, &game.ui.registries)
                    .executable()
                    .map(|_| ())
                    .map_err(|e| e.message.plain())
            };
            assert_eq!(give(CRATE), Ok(()));
            assert!(
                give("item_test:nope")
                    .unwrap_err()
                    .contains("item_test:nope")
            );
        });
    }

    /// A content block's `pick_item` is what pick-block takes (`getCloneItemStack`),
    /// whatever the block's own item is: a crop with no item of its own picks its seed,
    /// a block with an item picks another, and one that declares nothing keeps
    /// picking its own item, or nothing when it has none.
    #[test]
    #[ignore = "daily"]
    fn a_content_blocks_pick_item_is_what_pick_block_takes() {
        use super::super::native_entity_refs::tests::{run_fresh_cases, with_game_at};
        use horizon_client::chunk::Chunk;
        use mod_api::{self, *};
        use std::sync::Arc;

        const CHILD: &str = "HORIZON_MOD_PICK_ITEM_CHILD";
        if run_fresh_cases(
            "game::block_items::tests::a_content_blocks_pick_item_is_what_pick_block_takes",
            CHILD,
            &["game"],
        ) {
            return;
        }
        struct TestMod;
        #[mod_api::__subscriptions]
        impl Hooks for TestMod {
            fn blocks(&self, _context: &mod_api::RegistrationContext, event: &mut BlocksEvent<'_>) {
                for (id, item, pick_item) in [
                    ("pick_test:crop", false, Some("minecraft:wheat_seeds")),
                    ("pick_test:gold", true, Some("minecraft:diamond")),
                    ("pick_test:plain", true, None),
                    ("pick_test:ghost", false, None),
                ] {
                    let mut block = mod_api::Block::new(id, "minecraft:stone");
                    block.item = item;
                    block.pick_item = pick_item.map(Into::into);
                    event.blocks.push(block);
                }
            }
        }
        let mods: Mods = Arc::from([ModEntry::new("pick_test", Box::new(TestMod))]);
        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();
        let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let root = super::super::mods::content_root(&base, &Default::default())
            .unwrap()
            .prepared()
            .to_path_buf();
        with_game_at(root, |game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let blocks = [
                "pick_test:crop",
                "pick_test:gold",
                "pick_test:plain",
                "pick_test:ghost",
            ];
            for (x, block) in (1..).zip(blocks) {
                let state = game.pack.assets.registry.default_state(block).unwrap();
                assert!(
                    game.level_set_block(level, [x, 64, 0], state, BlockUpdateFlags::NONE)
                        .unwrap(),
                    "{block} at {x}"
                );
            }
            let picked = |x: i32| {
                game.picked_stack([x, 64, 0], false)
                    .map(|stack| stack.item.to_string())
            };
            assert_eq!(picked(1).as_deref(), Some("minecraft:wheat_seeds"));
            assert_eq!(picked(2).as_deref(), Some("minecraft:diamond"));
            assert_eq!(picked(3).as_deref(), Some("pick_test:plain"));
            assert_eq!(picked(4), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn the_clone_item_stack_read_gives_the_pick_answer() {
        use super::super::native_entity_refs::tests::run_fresh_cases;
        use super::super::native_guest_turn_tests::with_guests;
        use horizon_client::chunk::Chunk;
        use mod_api::{self, *};
        use std::sync::{Arc, Mutex};

        const CHILD: &str = "HORIZON_MOD_CLONE_ITEM_STACK_READ_CHILD";
        if run_fresh_cases(
            "game::block_items::tests::the_clone_item_stack_read_gives_the_pick_answer",
            CHILD,
            &["game"],
        ) {
            return;
        }

        struct Picker(Arc<Mutex<Vec<bool>>>);
        #[mod_api::horizon_part]
        impl BlockPart for Picker {
            fn clone_item_stack(
                &self,
                _: &dyn Host,
                event: &mut CloneItemStackEvent<'_>,
            ) -> Option<mod_api::ItemStack> {
                self.0.lock().unwrap().push(event.include_data);
                event.include_data.then(|| {
                    mod_api::ItemStack::new(
                        mod_api::__private::item_key("minecraft:diamond").unwrap(),
                        1,
                    )
                    .unwrap()
                })
            }
        }
        struct TestMod(Arc<Mutex<Vec<bool>>>);
        #[mod_api::__subscriptions]
        impl Hooks for TestMod {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let stone = r.block_key("minecraft:stone");
                r.block_part(stone, Picker(self.0.clone()));
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods: Mods = Arc::from([ModEntry::new("clone_read", Box::new(TestMod(seen.clone())))]);
        mod_platform::__private::install(mods.clone());
        crate::game::api_values::install_parts(&mods).unwrap();

        with_guests(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let level = game.level(game.dim.id()).unwrap();
            let player = game.player(12).unwrap();
            let guest = game.player(13).unwrap();
            let item = |id| mod_api::__private::item_key(id).unwrap();

            let state = |name| game.pack.assets.registry.default_state(name).unwrap();
            game.world.set(1, 64, 0, state("minecraft:wheat")).unwrap();
            game.world.set(2, 64, 0, state("minecraft:stone")).unwrap();
            game.world.set(3, 64, 0, state("minecraft:chest")).unwrap();
            let mut chest_items = vec![None; 27];
            chest_items[0] = Some(horizon_client::items::ItemStack::new("minecraft:apple", 3));
            game.world
                .block_entities
                .insert((3, 64, 0), crate::game::BlockEntity::Chest(chest_items));
            game.world
                .block_names
                .insert((3, 64, 0), Tag::String("Stash".into()));

            // A crop gives its seed.
            let wheat = player
                .clone_item_stack(game, level, [1, 64, 0], false)
                .expect("wheat clone stack");
            assert_eq!(wheat.item(), item("minecraft:wheat_seeds"));

            // A block part's answer replaces the block's item.
            let replaced = guest
                .clone_item_stack(game, level, [2, 64, 0], true)
                .expect("replaced stack");
            assert_eq!(replaced.item(), item("minecraft:diamond"));
            let fallback = guest
                .clone_item_stack(game, level, [2, 64, 0], false)
                .expect("fallback stack");
            assert_eq!(fallback.item(), item("minecraft:stone"));
            assert_eq!(*seen.lock().unwrap(), vec![true, false]);

            // A chest holding items and a name gives a plain chest, with no block-entity data.
            let chest = player
                .clone_item_stack(game, level, [3, 64, 0], true)
                .expect("chest clone stack");
            assert_eq!(chest.item(), item("minecraft:chest"));
            assert!(chest.components().is_none());
            // Ctrl + Pick Block still copies the chest's block-entity data via add_block_data.
            let picked_chest = game.picked_stack([3, 64, 0], true).expect("picked chest");
            assert_eq!(&*picked_chest.item, "minecraft:chest");
            assert!(picked_chest.data().is_some_and(|d| d.custom_name.is_some()));

            // Air and an unloaded position return None.
            assert!(
                player
                    .clone_item_stack(game, level, [4, 64, 0], false)
                    .is_none()
            );
            assert!(
                player
                    .clone_item_stack(game, level, [100, 64, 0], false)
                    .is_none()
            );

            // A dead player returns None.
            game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
                if g.uuid == 13 {
                    g.dead = true;
                }
            });
            assert!(
                guest
                    .clone_item_stack(game, level, [1, 64, 0], false)
                    .is_none()
            );
        });
    }
}

#[cfg(test)]
mod plain_name_overlay_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_core::position::BlockPos;

    /// BaseContainerBlockEntity's removed external name must not be restored
    /// from the original saved source by the chunk writer.
    #[test]
    #[ignore = "daily"]
    fn removed_actual_plain_name_stays_absent_in_saved_and_reloaded_model() {
        with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            // This fixture has no streaming workers; provide the resident chunk
            // as well as the block-tick chunk before forceload asks for it.
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            assert!(game.run_command("forceload add 0 0"));
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            let clock = game.world.game_time;
            let mut failures = Vec::new();
            for (x, kind, lock) in [(2, "chest", ""), (5, "barrel", ",lock:{items:diamond}")] {
                assert!(game.run_command(&format!("setblock {x} 200 4 {kind}{{CustomName:Original,Items:[{{Slot:0b,id:diamond,count:3}}]{lock}}}")));
                let pos = (x, 200, 4);
                assert!(game.world.loaded(x, 4));
                assert!(game.world.block_names.contains_key(&pos));
                assert_eq!(
                    game.block_entity_nbt([x, 200, 4])
                        .unwrap()
                        .get("CustomName"),
                    Some(&Tag::String("Original".into()))
                );
                let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get(&pos) else {
                    panic!("actual container")
                };
                assert_eq!(&*slots[0].as_ref().unwrap().item, "minecraft:diamond");
                assert_eq!(slots[0].as_ref().unwrap().count, 3);
                if x == 5 {
                    assert!(game.world.block_lock(pos).is_some());
                    let chunk = game.world.chunks.get(&(0, 0)).unwrap();
                    let source = &chunk
                        .saved
                        .as_ref()
                        .unwrap()
                        .block_entity_sources
                        .iter()
                        .find(|(p, _)| *p == pos)
                        .unwrap()
                        .1;
                    assert_eq!(
                        source.get("CustomName"),
                        Some(&Tag::String("Original".into()))
                    );
                }
                assert!(game.run_command(&format!("data remove block {x} 200 4 CustomName")));
                assert!(!game.world.block_names.contains_key(&pos));
                assert!(
                    game.block_entity_nbt([x, 200, 4])
                        .unwrap()
                        .get("CustomName")
                        .is_none()
                );
                let names = game.world.block_names.clone();
                let resident = game.world.chunks.get(&(0, 0)).unwrap();
                if x == 5 {
                    let source = &resident
                        .saved
                        .as_ref()
                        .unwrap()
                        .block_entity_sources
                        .iter()
                        .find(|(p, _)| *p == pos)
                        .unwrap()
                        .1;
                    assert_eq!(
                        source.get("CustomName"),
                        Some(&Tag::String("Original".into())),
                        "real retained source witness"
                    );
                    assert!(source.get("lock").is_some());
                }
                let snapshot = game.with_entities([resident]).remove(0);
                let encoded = save::encode(&snapshot, game.pack.assets.registry, game.res.biomes());
                let Tag::List(entries) = encoded.tag.get("block_entities").unwrap() else {
                    panic!("actual saved entries")
                };
                let saved = entries
                    .iter()
                    .find(|e| save::number(e.get("x")) == Some(i64::from(x)))
                    .unwrap();
                let Tag::List(items) = saved.get("Items").unwrap() else {
                    panic!("actual saved contents")
                };
                assert_eq!(save::number(items[0].get("count")), Some(3));
                if x == 5 {
                    assert!(saved.get("lock").is_some());
                }
                let reloaded =
                    save::decode(&encoded, game.pack.assets.registry, game.res.biomes()).unwrap();
                if saved.get("CustomName").is_some()
                    || reloaded.block_names.iter().any(|(p, _)| *p == pos)
                {
                    failures.push((pos, saved.clone()));
                }
                assert_eq!(
                    game.world.block_names, names,
                    "save is read-only for the name model"
                );
            }
            assert_eq!(game.world.game_time, clock);
            assert!(
                failures.is_empty(),
                "removed actual plain name reappeared from source: {failures:?}"
            );
        });
    }
}

#[cfg(test)]
mod styled_name_model_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_core::position::BlockPos;
    use std::sync::Arc;

    fn parse(input: &str) -> Tag {
        let (tag, used) = horizon_core::nbt::parse_snbt(input).unwrap();
        assert_eq!(used, input.len());
        tag
    }
    fn chunk_saved(game: &Game<'_>, pos: (i32, i32, i32)) -> Tag {
        let resident = game.world.chunks.get(&(0, 0)).unwrap();
        let snapshot = game.with_entities([resident]).remove(0);
        let encoded = save::encode(&snapshot, game.pack.assets.registry, game.res.biomes());
        let Tag::List(entities) = encoded.tag.get("block_entities").unwrap() else {
            panic!("actual chunk entities")
        };
        let saved = entities
            .iter()
            .find(|tag| {
                save::number(tag.get("x")) == Some(i64::from(pos.0))
                    && save::number(tag.get("y")) == Some(i64::from(pos.1))
                    && save::number(tag.get("z")) == Some(i64::from(pos.2))
            })
            .expect("actual saved block entity")
            .clone();
        let decoded = save::decode(&encoded, game.pack.assets.registry, game.res.biomes()).unwrap();
        assert!(decoded.block_entities.iter().any(|(at, _)| *at == pos));
        saved
    }
    fn views(game: &Game<'_>, pos: (i32, i32, i32), want: Option<&Tag>, missing: &mut Vec<String>) {
        assert!(game.world.loaded(pos.0, pos.2));
        let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get(&pos) else {
            panic!("actual modeled container")
        };
        assert_eq!(slots[0].as_ref().unwrap().count, 3);
        assert_eq!(slots[26].as_ref().unwrap().count, 5);
        assert_eq!(&*slots[0].as_ref().unwrap().item, "minecraft:diamond");
        assert_eq!(&*slots[26].as_ref().unwrap().item, "minecraft:apple");
        let no_raw = game.saved_block_entity(pos).unwrap();
        let command = game.block_entity_nbt([pos.0, pos.1, pos.2]).unwrap();
        let chunk = chunk_saved(game, pos);
        for (route, saved) in [
            ("modeled/pick", no_raw),
            ("command", command),
            ("chunk", chunk),
        ] {
            assert_eq!(save::number(saved.get("x")), Some(i64::from(pos.0)));
            assert_eq!(save::number(saved.get("y")), Some(i64::from(pos.1)));
            assert_eq!(save::number(saved.get("z")), Some(i64::from(pos.2)));
            if saved.get("CustomName") != want {
                missing.push(format!(
                    "{route} {pos:?}: {:?} != {want:?}",
                    saved.get("CustomName")
                ));
            }
        }
    }

    fn with_provenance_box(
        test: impl FnOnce(
            &mut Game<'_>,
            &dyn horizon_core::provenance::Sink,
            [i32; 3],
            horizon_core::provenance::StackId,
        ),
    ) {
        use horizon_core::provenance::{Actor, Loaded, Location};
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) =
            horizon_antidupe::load_from_server_toml("[antidupe]\nenabled=true\nlog=''", dir.path())
        else {
            panic!("expected ledger")
        };
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            let pos = [4, 64, 5];
            assert!(game.run_command("setblock 4 64 5 minecraft:shulker_box"));
            game.as_guest(12, |game| {
                game.selected = 0;
                game.inventory[0] = Some(ItemStack::new("minecraft:shulker_box", 1));
            })
            .unwrap();
            let shell = game.lan.as_ref().unwrap().hub.guest(12).unwrap().inventory[0]
                .clone()
                .unwrap();
            let id = shell.stack_id;
            game.as_guest(12, |game| {
                game.consume_held_for_transfer();
                game.provenance_place_shulker(
                    pos,
                    Location::PlayerSlot {
                        player: 12,
                        slot: 0,
                    },
                    shell,
                    Actor::Player {
                        uuid: 12,
                        creative: false,
                        op: 0,
                    },
                );
            })
            .unwrap();
            assert!(id.is_tracked() && game.world.block_stack_id((4, 64, 5)).same_id(id));
            test(game, &*sink, pos, id);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_same_block_commands_replace_the_shulker_shell() {
        with_provenance_box(|game, sink, pos, original| {
            assert!(game.run_command(r#"setblock 4 64 5 minecraft:shulker_box{Items:[{Slot:3b,id:"minecraft:diamond_sword",count:1}]}"#));
            let key = (4, 64, 5);
            assert!(!game.world.block_stack_id(key).is_tracked());
            game.destroy_block_dropping(pos).unwrap();
            let replacement = game
                .dropped
                .iter()
                .find(|item| item.stack.item.as_ref() == "minecraft:shulker_box")
                .unwrap();
            let replacement_id = replacement.stack.stack_id;
            assert!(replacement_id.is_tracked() && !replacement_id.same_id(original));

            assert!(game.run_command("setblock 4 64 5 minecraft:shulker_box"));
            let fresh = horizon_core::provenance::StackId::from_raw(sink.reserve(1).start);
            game.world.set_block_stack_id(key, fresh);
            let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(horizon_core::provenance::Pass::Save, &census);
            let first_entity = game.next_entity;
            assert!(game.run_command(r#"fill 4 64 5 4 64 5 minecraft:shulker_box{Items:[{Slot:3b,id:"minecraft:diamond_pickaxe",count:1}]}"#));
            assert!(!game.world.block_stack_id(key).is_tracked());
            game.destroy_block_dropping(pos).unwrap();
            let filled = game
                .dropped
                .iter()
                .find(|item| {
                    item.id > first_entity && item.stack.item.as_ref() == "minecraft:shulker_box"
                })
                .unwrap();
            assert!(filled.stack.stack_id.is_tracked() && !filled.stack.stack_id.same_id(fresh));
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");
        });
    }

    /// An unload census runs after streaming removed the column: the ID it
    /// assigns to a legacy stack must still queue the chunk for its unload
    /// save, or the ID is lost when the block entities drop unsaved.
    #[test]
    #[ignore = "daily"]
    fn provenance_unload_census_queues_the_removed_chunk_for_saving() {
        with_provenance_box(|game, _sink, _pos, _id| {
            assert!(game.run_command(r#"setblock 4 64 5 minecraft:shulker_box{Items:[{Slot:3b,id:"minecraft:diamond_sword",count:1}]}"#));
            let key = (4, 64, 5);
            // A legacy stack already in the box: reset directly, so no
            // command path has minted it an ID.
            game.world.block_entities.get_mut(&key).unwrap().slots_mut()[3] =
                Some(ItemStack::new("minecraft:diamond_sword", 1));
            assert!(
                !game.world.block_entities.get(&key).unwrap().slots()[3]
                    .as_ref()
                    .unwrap()
                    .stack_id
                    .is_tracked()
            );
            game.world.modified.clear();
            game.world.unload_chunk((0, 0));
            game.collect_chunk_provenance([(0, 0)]).unwrap();
            assert!(
                game.world.block_entities.get(&key).unwrap().slots()[3]
                    .as_ref()
                    .unwrap()
                    .stack_id
                    .is_tracked()
            );
            assert!(
                game.world.modified.contains(&(0, 0)),
                "the unload census must queue the removed chunk for saving"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_rejected_unload_keeps_the_chunk_dirty() {
        with_provenance_box(|game, _, _, _| {
            let mut extra = horizon_client::save::ChunkExtras::default();
            extra
                .root
                .insert("example:bad".into(), horizon_core::nbt::Tag::End);
            Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap()).saved =
                Some(Arc::new(extra));
            game.world.modified.insert((0, 0));
            assert!(!game.save_departing_chunk_keys(&[(0, 0)]));
            assert!(game.save.failed_chunk_writes().contains(&(0, 0)));
            assert!(game.world.modified.contains(&(0, 0)));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_two_blasts_move_then_consume_the_shulker_shell() {
        use crate::game::explosion::{BlockInteraction, ExplosionSource};
        use horizon_core::provenance::{AlertKind, Pass};
        with_provenance_box(|game, sink, pos, id| {
            let before = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Save, &before);
            let center = pos.map(|n| f64::from(n) + 0.5);
            game.server_explode_from(
                center,
                4.0,
                BlockInteraction::Destroy,
                false,
                ExplosionSource::default(),
            )
            .unwrap();
            assert_eq!(game.world.block(pos[0], pos[1], pos[2]), game.world.air);
            let drop = game
                .dropped
                .iter()
                .find(|item| item.stack.stack_id.same_id(id))
                .expect("first blast drops the shell");
            let center = [drop.position.x, drop.position.y, drop.position.z];
            game.server_explode_from(
                center,
                4.0,
                BlockInteraction::Destroy,
                false,
                ExplosionSource::default(),
            )
            .unwrap();
            assert!(
                !game
                    .dropped
                    .iter()
                    .any(|item| item.stack.stack_id.same_id(id))
            );
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");
            game.publish_provenance_census(Pass::Load, &before);
            sink.alerts(&mut alerts);
            assert_eq!(alerts.len(), 1, "{alerts:?}");
            assert!(
                alerts[0].id.same_id(id)
                    && matches!(alerts[0].kind, AlertKind::Resurrection)
                    && alerts[0].detail.contains("terminal"),
                "{alerts:?}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_placed_shulker_survives_disk_and_break_and_clone_rekeys_contents() {
        use horizon_core::provenance::{
            Actor, AlertKind, Loaded, Location, Pass, STACK_ID_NBT_KEY,
        };
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) =
            horizon_antidupe::load_from_server_toml("[antidupe]\nenabled=true\nlog=''", dir.path())
        else {
            panic!("expected ledger");
        };
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            let pos = [4, 64, 5];
            let key = (4, 64, 5);
            assert!(game.run_command("setblock 4 64 5 minecraft:shulker_box"));
            let mut shell = ItemStack::new("minecraft:shulker_box", 1);
            shell
                .data_mut()
                .container
                .push((3, ItemStack::new("minecraft:diamond_sword", 1)));
            game.as_guest(12, |game| {
                game.selected = 0;
                game.inventory[0] = Some(shell);
            })
            .unwrap();
            let shell = game.lan.as_ref().unwrap().hub.guest(12).unwrap().inventory[0]
                .clone()
                .unwrap();
            let self_id = shell.stack_id;
            let child_id = shell.data().unwrap().container[0].1.stack_id;
            assert!(game.run_command("setblock 6 64 5 minecraft:shulker_box"));
            game.as_guest(12, |game| {
                game.creative = true;
                game.apply_placed_item([6, 64, 5], &shell, false);
                game.consume_held();
                assert!(game.held().unwrap().stack_id.same_id(self_id));
                game.creative = false;
            })
            .unwrap();
            assert!(!game.world.block_stack_id((6, 64, 5)).is_tracked());
            assert!(
                !game.world.block_entities.get(&(6, 64, 5)).unwrap().slots()[3]
                    .as_ref()
                    .unwrap()
                    .stack_id
                    .is_tracked()
            );
            assert!(self_id.is_tracked() && child_id.is_tracked());
            game.as_guest(12, |game| {
                game.apply_placed_item(pos, &shell, false);
                game.consume_held_for_transfer();
                game.provenance_place_shulker(
                    pos,
                    Location::PlayerSlot {
                        player: 12,
                        slot: 0,
                    },
                    shell.clone(),
                    Actor::Player {
                        uuid: 12,
                        creative: false,
                        op: 0,
                    },
                );
            })
            .unwrap();
            assert!(game.world.block_stack_id(key).same_id(self_id));
            assert!(
                game.block_entity_nbt(pos)
                    .unwrap()
                    .get(STACK_ID_NBT_KEY)
                    .is_none()
            );
            assert!(chunk_saved(game, key).get(STACK_ID_NBT_KEY).is_none());
            assert!(game.run_command("clone 4 64 5 4 64 5 7 64 5"));
            assert!(!game.world.block_stack_id((7, 64, 5)).is_tracked());
            assert!(
                !game.world.block_entities.get(&(7, 64, 5)).unwrap().slots()[3]
                    .as_ref()
                    .unwrap()
                    .stack_id
                    .same_id(child_id)
            );
            let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Save, &census);
            let resident = game.world.chunks.get(&(0, 0)).unwrap();
            let chunks = game.with_entities([resident]);
            let registry = game.pack.assets.registry;
            let biomes = game.res.biomes();
            game.save.set_provenance(true);
            game.save.save(&chunks, registry, biomes).unwrap();
            let mut loaded = game.save.load(0, 0, registry, biomes).unwrap();
            let extras = loaded.saved.as_ref().unwrap();
            assert!(
                extras
                    .block_stack_ids
                    .iter()
                    .any(|(pos, id)| *pos == key && id.same_id(self_id))
            );
            assert!(
                extras
                    .block_entity_sources
                    .iter()
                    .all(|(_, tag)| tag.get(STACK_ID_NBT_KEY).is_none())
            );
            game.world.install_chunk_block_entities(&mut loaded);
            game.world.chunks.insert((0, 0), Arc::new(loaded));
            let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Load, &census);
            game.destroy_block_dropping(pos).unwrap();
            assert!(!game.world.block_stack_id(key).is_tracked());
            let drop = game
                .dropped
                .iter()
                .find(|item| item.stack.stack_id.same_id(self_id))
                .expect("dropped placed box");
            assert!(
                drop.stack.data().unwrap().container[0]
                    .1
                    .stack_id
                    .same_id(child_id)
            );
            let picked = drop.id;
            let at = [drop.position.x, drop.position.y, drop.position.z];
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| guest.position = at)
                .unwrap();
            game.dropped
                .iter_mut()
                .find(|item| item.id == picked)
                .unwrap()
                .pickup_delay = 0;
            game.guest_pickups(game.guest_index(12).unwrap());
            let picked = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .inventory
                .iter()
                .flatten()
                .find(|stack| stack.stack_id.same_id(self_id))
                .expect("picked up placed box");
            assert!(
                picked.data().unwrap().container[0]
                    .1
                    .stack_id
                    .same_id(child_id)
            );
            let updated = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Save, &updated);
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");
            // The chunk leaves, and comes back from a file that still has the box.
            game.publish_provenance_census(Pass::Unload, &updated);
            game.publish_provenance_census(Pass::Load, &census);
            sink.alerts(&mut alerts);
            assert!(
                alerts.iter().any(|alert| alert.id.same_id(self_id)
                    && matches!(
                        alert.kind,
                        AlertKind::Resurrection | AlertKind::LocationCollision
                    )),
                "{alerts:?}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn actual_container_names_load_place_mutate_and_save_without_raw() {
        with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            // The name round trip needs a resident chunk, not terrain generation.
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            assert!(game.run_command("forceload add 0 0"));
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            assert!(game.world.loaded(4, 4));
            let clock = game.world.game_time;
            let contents = "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h210:1}}},{Slot:26b,id:\"minecraft:apple\",count:5}]";
            let styled =
                "{text:\"Styled\",color:\"aqua\",bold:0b,extra:[{text:\"Box\",italic:1b}]}";
            let translated = "{translate:\"container.chest\",color:\"red\",italic:0b}";
            let changed = "{text:\"Changed\",color:\"gold\",italic:1b}";
            let mut missing = Vec::new();
            for (x, kind, name) in [
                (2, "chest", Some("\"Plain\"")),
                (5, "barrel", Some(styled)),
                (8, "shulker_box", Some(translated)),
                (11, "chest", None),
            ] {
                let extra = name.map_or(String::new(), |n| format!(",CustomName:{n}"));
                assert!(game.run_command(&format!(
                    "setblock {x} 200 4 minecraft:{kind}{{{contents}{extra}}}"
                )));
                assert_eq!(
                    &*game.res.facts().get(game.world.block(x, 200, 4)).name,
                    format!("minecraft:{kind}")
                );
                let want = name.map(parse);
                if x == 2 {
                    assert_eq!(
                        game.block_entity_nbt([x, 200, 4])
                            .unwrap()
                            .get("CustomName"),
                        want.as_ref(),
                        "plain-name admission"
                    );
                }
                game.world.forget_block_entity_source((x, 200, 4));
                assert!(
                    game.world
                        .chunks
                        .get(&(0, 0))
                        .unwrap()
                        .saved
                        .as_ref()
                        .is_none_or(|s| !s
                            .block_entity_sources
                            .iter()
                            .any(|(p, _)| *p == (x, 200, 4)))
                );
                views(game, (x, 200, 4), want.as_ref(), &mut missing);
            }
            // The real source snapshot stays Old while an actual data command changes
            // only the live name. It must not be used as the saved answer.
            assert!(game.run_command(&format!("setblock 5 200 8 barrel{{{contents},CustomName:\"Old\",lock:{{items:\"minecraft:diamond\"}}}}")));
            let stale_pos = (5, 200, 8);
            assert!(game.world.block_lock(stale_pos).is_some());
            assert!(game.run_command(&format!(
                "data merge block 5 200 8 {{CustomName:{changed}}}"
            )));
            let source = game
                .world
                .chunks
                .get(&(0, 0))
                .unwrap()
                .saved
                .as_ref()
                .unwrap()
                .block_entity_sources
                .iter()
                .find(|(p, _)| *p == stale_pos)
                .unwrap();
            assert_eq!(
                source.1.get("CustomName"),
                Some(&parse("\"Old\"")),
                "actual stale source admission"
            );
            let want = parse(changed);
            views(game, stale_pos, Some(&want), &mut missing);
            game.world.forget_block_entity_source(stale_pos);
            views(game, stale_pos, Some(&want), &mut missing);
            if !game.run_command("data remove block 5 200 8 CustomName") {
                missing.push("actual styled-name remove had no modeled source".into());
            }
            views(game, stale_pos, None, &mut missing);
            // The real Game placement helper consumes the source stack components;
            // connected-owner consumption/ACK is independently covered at runtime.
            assert!(game.run_command(&format!("setblock 8 200 11 chest{{{contents}}}")));
            let source = parse(&format!(
                "{{id:\"minecraft:chest\",count:1,components:{{\"minecraft:custom_name\":{styled},\"minecraft:container\":[{{slot:0,item:{{id:\"minecraft:diamond\",count:3,components:{{\"minecraft:custom_data\":{{h210:1}}}}}}}},{{slot:26,item:{{id:\"minecraft:apple\",count:5}}}}]}}}}"
            ));
            let stack = save::item_from_nbt(&source).expect("real item codec source");
            assert_eq!(stack.count, 1);
            assert_eq!(
                stack.data().unwrap().custom_name.as_ref(),
                Some(&parse(styled))
            );
            game.apply_placed_item([8, 200, 11], &stack, false);
            views(game, (8, 200, 11), Some(&parse(styled)), &mut missing);
            assert_eq!(stack.count, 1, "placement-helper source is unchanged");
            assert!(game.run_command("clone 8 200 4 8 200 4 11 200 8 replace"));
            views(game, (11, 200, 8), Some(&parse(translated)), &mut missing);
            assert_eq!(game.world.game_time, clock);
            assert!(
                missing.is_empty(),
                "actual styled-name model/save mismatches: {missing:?}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_eager_save_seals_chunk_before_unload_and_still_flags_inflation() {
        use horizon_client::containers::BlockEntity;
        use horizon_core::provenance::{AlertKind, Loaded, Pass};
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='valuables'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected ledger")
        };
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.world_root = dir.path().to_path_buf();
            game.save.set_provenance(true);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
            chunk.lit = true;
            game.world.chunks.insert((0, 0), Arc::new(chunk));
            let chest_state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            game.world.set(2, 64, 2, chest_state).unwrap();
            game.world
                .block_entities
                .insert((2, 64, 2), BlockEntity::for_block("minecraft:chest").unwrap());
            // Initial save seals the chunk at 0 diamonds.
            let initial = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Save, &initial);

            // Deposit 24 diamonds and let `save_chunks_eagerly` write the chunk and clear `modified`.
            game.world
                .block_entities
                .get_mut(&(2, 64, 2))
                .unwrap()
                .slots_mut()[0] = Some(ItemStack::new("minecraft:diamond", 24));
            game.world.mark_dirty((0, 0));
            game.save_chunks_eagerly();
            assert!(
                !game.world.modified.contains(&(0, 0)),
                "eager save should clear the dirty mark"
            );

            // Unloading an unmodified chunk publishes Pass::Unload without another Pass::Save.
            assert!(game.save_departing_chunk_keys(&[(0, 0)]));
            let mut unloaded = vec![game.world.chunks.remove(&(0, 0)).unwrap()];
            game.persist_unloaded_chunks(&unloaded);

            // Reloading the chunk with its 24 diamonds must raise no false CountInflation.
            game.world.chunks.insert((0, 0), unloaded.pop().unwrap());
            let reloaded = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Load, &reloaded);
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "unexpected alerts: {alerts:?}");

            // Genuine inflation (disk reloads 48 diamonds after sealing 24) must still alert.
            assert!(game.save_departing_chunk_keys(&[(0, 0)]));
            let mut unloaded = vec![game.world.chunks.remove(&(0, 0)).unwrap()];
            game.persist_unloaded_chunks(&unloaded);
            game.world.chunks.insert((0, 0), unloaded.pop().unwrap());
            game.world
                .block_entities
                .get_mut(&(2, 64, 2))
                .unwrap()
                .slots_mut()[0] = Some(ItemStack::new("minecraft:diamond", 48));
            let inflated = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Load, &inflated);
            sink.alerts(&mut alerts);
            assert!(
                alerts
                    .iter()
                    .any(|a| matches!(a.kind, AlertKind::CountInflation) && a.item.as_ref() == "minecraft:diamond"),
                "genuine chunk diamond inflation must still alert: {alerts:?}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_unloaded_chunk_census_preserves_placed_shulker_and_flags_stale_reload() {
        use horizon_core::provenance::{Actor, AlertKind, Loaded, Location, Pass};
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='valuables'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected ledger")
        };
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            let pos = [4, 64, 5];
            assert!(game.run_command("setblock 4 64 5 minecraft:shulker_box"));
            game.as_guest(12, |game| {
                game.selected = 0;
                game.inventory[0] = Some(ItemStack::new("minecraft:shulker_box", 1));
            })
            .unwrap();
            let shell = game.lan.as_ref().unwrap().hub.guest(12).unwrap().inventory[0]
                .clone()
                .unwrap();
            let id = shell.stack_id;
            game.as_guest(12, |game| {
                game.consume_held_for_transfer();
                game.provenance_place_shulker(
                    pos,
                    Location::PlayerSlot {
                        player: 12,
                        slot: 0,
                    },
                    shell,
                    Actor::Player {
                        uuid: 12,
                        creative: false,
                        op: 0,
                    },
                );
            })
            .unwrap();
            assert!(id.is_tracked() && game.world.block_stack_id((4, 64, 5)).same_id(id));

            // Save departing chunks while `(0, 0)` is still resident in `world.chunks`, then
            // remove it as `streaming.complete_commit` does before `persist_unloaded_chunks`.
            game.world.mark_dirty((0, 0));
            assert!(game.save_departing_chunk_keys(&[(0, 0)]));
            let mut unloaded = vec![game.world.chunks.remove(&(0, 0)).unwrap()];
            game.persist_unloaded_chunks(&unloaded);

            // Re-inserting and loading the chunk must see the placed shulker as saved (no Resurrection).
            let chunk = unloaded.pop().unwrap();
            game.world.chunks.insert((0, 0), Arc::clone(&chunk));
            let reloaded = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Load, &reloaded);
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "unexpected alerts: {alerts:?}");

            // Genuine stale reload after the shulker was removed and saved must still raise Resurrection.
            game.world.clear_block_stack_id((4, 64, 5));
            game.world.mark_dirty((0, 0));
            assert!(game.save_departing_chunk_keys(&[(0, 0)]));
            let empty_unload = vec![game.world.chunks.remove(&(0, 0)).unwrap()];
            game.persist_unloaded_chunks(&empty_unload);
            game.world.chunks.insert((0, 0), chunk);
            let stale = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Load, &stale);
            sink.alerts(&mut alerts);
            assert!(
                alerts
                    .iter()
                    .any(|a| matches!(a.kind, AlertKind::Resurrection) && a.id.same_id(id)),
                "stale reload of removed shulker must still raise Resurrection: {alerts:?}"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn provenance_eager_save_defers_seal_until_write_persists_and_skips_failed_write() {
        use horizon_client::save::{
            Backend, BackendChunk, BackendContext, BackendRecord, SaveDir,
        };
        use horizon_core::provenance::{AlertKind, Loaded, Pass};
        use std::sync::{Condvar, Mutex};

        struct GatedSaveBackend {
            started: Mutex<usize>,
            started_cv: Condvar,
            release: Mutex<Option<std::result::Result<(), String>>>,
            release_cv: Condvar,
        }

        impl GatedSaveBackend {
            fn new() -> Self {
                Self {
                    started: Mutex::new(0),
                    started_cv: Condvar::new(),
                    release: Mutex::new(None),
                    release_cv: Condvar::new(),
                }
            }
            fn wait_for_write_start(&self, expected: usize) {
                let mut started = self.started.lock().unwrap();
                while *started < expected {
                    started = self.started_cv.wait(started).unwrap();
                }
            }
            fn release_next(&self, result: std::result::Result<(), String>) {
                let mut release = self.release.lock().unwrap();
                *release = Some(result);
                self.release_cv.notify_all();
            }
        }

        impl Backend for GatedSaveBackend {
            fn load_chunk(
                &self,
                _x: i32,
                _z: i32,
                _context: &BackendContext<'_>,
            ) -> horizon_client::Result<Option<BackendChunk>> {
                Ok(None)
            }
            fn read_tag(
                &self,
                _folder: &str,
                _x: i32,
                _z: i32,
            ) -> horizon_client::Result<Option<horizon_core::nbt::NamedTag>> {
                Ok(None)
            }
            fn write_batch(
                &self,
                folder: &str,
                records: &[((i32, i32), BackendRecord<'_>)],
                _reject: &mut dyn FnMut((i32, i32), &std::io::Error),
            ) -> horizon_client::Result<()> {
                if folder != "region" || records.is_empty() {
                    return Ok(());
                }
                {
                    let mut started = self.started.lock().unwrap();
                    *started += 1;
                    self.started_cv.notify_all();
                }
                let mut release = self.release.lock().unwrap();
                while release.is_none() {
                    release = self.release_cv.wait(release).unwrap();
                }
                match release.take().unwrap() {
                    Ok(()) => Ok(()),
                    Err(msg) => Err(msg.into()),
                }
            }
            fn region_chunks(&self, _rx: i32, _rz: i32) -> horizon_client::Result<Vec<(i32, i32)>> {
                Ok(Vec::new())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\ntrack='valuables'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected ledger")
        };
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let backend = Arc::new(GatedSaveBackend::new());
            let save = Arc::new(SaveDir::with_backend(
                dir.path().to_path_buf(),
                game.save.shape,
                backend.clone(),
            ));
            save.set_provenance(true);
            game.save = save;
            game.world_root = dir.path().to_path_buf();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));

            let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
            chunk.lit = true;
            game.world.chunks.insert((0, 0), Arc::new(chunk));
            let chest_state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            game.world.set(2, 64, 2, chest_state).unwrap();
            game.world
                .block_entities
                .insert((2, 64, 2), BlockEntity::for_block("minecraft:chest").unwrap());

            // Initial save seals the chunk at 48 diamonds.
            game.world
                .block_entities
                .get_mut(&(2, 64, 2))
                .unwrap()
                .slots_mut()[0] = Some(ItemStack::new("minecraft:diamond", 48));
            let initial_48 = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Save, &initial_48);

            // Withdraw 24 diamonds (chest now has 24) and trigger async eager save.
            game.world
                .block_entities
                .get_mut(&(2, 64, 2))
                .unwrap()
                .slots_mut()[0] = Some(ItemStack::new("minecraft:diamond", 24));
            game.world.mark_dirty((0, 0));
            game.save_chunks_eagerly();
            backend.wait_for_write_start(1);

            // While the write is still in flight, the ledger must still be sealed at 48:
            // simulating a crash-reload of the old 48-diamond disk chunk must not alert.
            game.publish_provenance_census(Pass::Load, &initial_48);
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(
                alerts.is_empty(),
                "queued (uncompleted) eager save must not seal lower total prematurely: {alerts:?}"
            );

            // Fail the disk write: the ledger must STILL not seal 24.
            backend.release_next(Err("simulated region write error".into()));
            assert!(game.save.flush().is_err());
            game.publish_provenance_census(Pass::Load, &initial_48);
            sink.alerts(&mut alerts);
            assert!(
                alerts.is_empty(),
                "failed eager save must not publish Pass::Save census: {alerts:?}"
            );

            // Now complete an eager save cleanly with a succeeding backend.
            let ok_backend = Arc::new(GatedSaveBackend::new());
            let ok_save = Arc::new(SaveDir::with_backend(
                dir.path().to_path_buf(),
                game.save.shape,
                ok_backend.clone(),
            ));
            ok_save.set_provenance(true);
            game.save = ok_save;
            game.world.mark_dirty((0, 0));
            game.save_chunks_eagerly();
            ok_backend.wait_for_write_start(1);
            ok_backend.release_next(Ok(()));
            game.save.flush().unwrap();

            // After durable completion, the ledger is sealed at 24: reloading 24 is clean,
            // while reloading 48 raises CountInflation.
            let current_24 = game.collect_chunk_provenance([(0, 0)]).unwrap();
            game.publish_provenance_census(Pass::Load, &current_24);
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "unexpected alerts after completed save: {alerts:?}");

            game.publish_provenance_census(Pass::Load, &initial_48);
            sink.alerts(&mut alerts);
            assert!(
                alerts
                    .iter()
                    .any(|a| matches!(a.kind, AlertKind::CountInflation) && a.item.as_ref() == "minecraft:diamond"),
                "completed eager save must seal 24 so reloading 48 raises CountInflation: {alerts:?}"
            );
        });
    }
}

#[cfg(test)]
#[path = "tests/item_block_state_tests.rs"]
mod item_block_state_tests;
