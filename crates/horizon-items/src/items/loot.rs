use super::*;

/// The tags a `minecraft:custom_data` component matcher may decode to. A
/// data pack may write the component as SNBT text (`CustomData.CODEC` reads
/// NBT) or as JSON; vanilla's JSON-to-NBT decode turns a whole number into the
/// smallest NBT integer, so `{"k":1}` matches saved `1b` as `"{k:1b}"` does.
/// This engine has always decoded a whole JSON number to `Int`, so that tag
/// stays a candidate too: a JSON `{"k":5}` keeps matching saved `Int(5)`.
/// Either tag matches exactly; the SNBT path is parsed as written.
pub(super) fn custom_data_tags(value: &Value) -> Option<Vec<horizon_core::nbt::Tag>> {
    if value.is_string() {
        return horizon_world::loot::nbt_predicate_tag(value).map(|tag| vec![tag]);
    }
    let minimal = horizon_world::loot::nbt_predicate_tag(value)?;
    let int = horizon_client_core::scoreboard::json_to_tag(value);
    Some(if minimal == int {
        vec![minimal]
    } else {
        vec![minimal, int]
    })
}

impl Items {
    /// Whether a loot table (`minecraft:blocks/stone`, ...) exists.
    pub fn has_loot_table(&self, id: &str) -> bool {
        self.loot.contains_key(id)
    }
    /// Whether a command roll might need the target's saved NBT. A named
    /// modifier, a nested table or a global modifier can introduce a copy.
    pub fn loot_may_copy_data(&self, id: &str) -> bool {
        fn may_copy(value: &Value) -> bool {
            match value {
                Value::String(_) => true,
                Value::Array(values) => values.iter().any(may_copy),
                Value::Object(fields) => fields.iter().any(|(key, value)| match key.as_str() {
                    "type" | "function" => value.as_str().is_some_and(|kind| {
                        matches!(
                            &*full(kind),
                            "minecraft:copy_custom_data" | "minecraft:loot_table"
                        )
                    }),
                    "pools" | "entries" | "children" | "modifier" | "functions" | "on_pass"
                    | "on_fail" => may_copy(value),
                    _ => false,
                }),
                _ => false,
            }
        }
        !self.global_loot_modifiers.entries().is_empty() || self.loot.get(id).is_some_and(may_copy)
    }
    /// Every loot table's id: the root's (vanilla's and the content mods')
    /// and the packs' over them, in no order.
    pub fn loot_table_ids(&self) -> impl Iterator<Item = &str> {
        self.loot.ids()
    }
    /// `LootTable.getRandomItems` of an inline table.
    pub fn inline_loot_table<R: RandomSource>(
        &self,
        table: &Value,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.inline_loot_table_with_tool(table, None, random)
    }
    /// `LootCommand.dropFishingLoot`: evaluate an inline table with its TOOL.
    pub fn inline_loot_table_with_tool<R: RandomSource>(
        &self,
        table: &Value,
        held: Option<&ItemStack>,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.inline_loot_table_for_command(table, held, random, false)
    }
    /// `LootCommand.dropFishingLoot`: output-list adapter; replacement keeps emitted empties.
    pub fn inline_loot_table_for_command<R: RandomSource>(
        &self,
        table: &Value,
        held: Option<&ItemStack>,
        random: &mut R,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        let empty = horizon_world::chunk::BlockProperties::new();
        let ctx = LootContext {
            held,
            keep_empty,
            ..LootContext::new(self, "", &empty)
        };
        ctx.evaluate_root(table, random)
    }
    /// The id of the block's loot table (`minecraft:blocks/stone`), when it
    /// has one. `Blocks.wallVariant`: wall signs, banners, heads, fans and
    /// torches use the standing block's table.
    pub fn block_loot_table(
        &self,
        registry: &BlockRegistry,
        state: BlockStateId,
    ) -> Option<String> {
        let block = registry.state(state)?;
        let (namespace, name) = block
            .name
            .split_once(':')
            .unwrap_or(("minecraft", &block.name));
        let own = format!("{namespace}:blocks/{name}");
        if self.loot.contains_key(&own) {
            return Some(own);
        }
        let standing = name.replacen("_wall_", "_", 1);
        let standing = standing.strip_prefix("wall_").unwrap_or(&standing);
        let standing = standing.replacen("wall_", "", 1);
        let standing = format!("{namespace}:blocks/{standing}");
        self.loot.contains_key(&standing).then_some(standing)
    }
    /// Test a location against the level at ORIGIN, which can differ from
    /// a roll's explicitly provided BLOCK_STATE and BLOCK_ENTITY.
    pub fn matches_loot_location(
        &self,
        condition: &Value,
        place: &horizon_world::loot::LootPlace,
    ) -> bool {
        horizon_world::loot::evaluate_location_check(
            condition,
            Some(place),
            None,
            &|registry, value| self.holder_set(registry, value),
        )
    }

    /// `BlockPredicate` state matching shared with block loot conditions.
    pub fn matches_block_state(
        &self,
        c: &Value,
        block: &str,
        properties: &horizon_world::chunk::BlockProperties,
    ) -> bool {
        // MatchBlock.test requires BLOCK_STATE even for an empty predicate.
        if block.is_empty() {
            return false;
        }
        if let Some(nbt) = c.get("nbt") {
            let Some(pattern) = horizon_world::loot::nbt_predicate_tag(nbt) else {
                return false;
            };
            let place = horizon_world::loot::current_native_loot_place();
            let saved = place.as_ref().and_then(|p| p.block_entity.as_ref());
            if !horizon_core::nbt::compare_nbt(&pattern, saved) {
                return false;
            }
        }
        let blocks_ok = match &c["blocks"].as_str().or(c["block"].as_str()) {
            Some(spec) => self.block_matches(spec, block),
            // BlockPredicate.matchesState: an absent set accepts any block,
            // an empty direct set accepts none.
            None => c["blocks"].as_array().is_none_or(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .any(|id| full(id) == block)
            }),
        };
        // `BlockPredicate.components`: each listed component must equal the
        // block entity's collected value exactly (not a subset pattern), as
        // the item side compares a stack's saved components.
        let components_ok = c["components"].as_object().is_none_or(|components| {
            // `BlockPredicate.matchesBlockEntity` skips an empty matcher.
            if components.is_empty() {
                return true;
            }
            let Some(place) = horizon_world::loot::current_native_loot_place() else {
                return false;
            };
            let Some(horizon_core::nbt::Tag::Compound(have)) =
                place.block_entity_components.as_ref()
            else {
                return false;
            };
            components.iter().all(|(id, expected)| {
                let expected = if id == "minecraft:custom_data" {
                    custom_data_tags(expected)
                } else {
                    Some(crate::item_data::component_readings(id, expected))
                };
                // A matcher that does not decode matches nothing, not an
                // absent component.
                let Some(expected) = expected else {
                    return false;
                };
                let Some(actual) = have.get(&horizon_core::nbt::JavaString::from(id.as_str()))
                else {
                    return false;
                };
                expected.iter().any(|tag| tag == actual)
            })
        });
        blocks_ok
            && components_ok
            && c["state"]
                .as_object()
                .into_iter()
                .flatten()
                .chain(c["properties"].as_object().into_iter().flatten())
                .all(|(k, v)| {
                    let have = properties.get(k).map(String::as_str);
                    match v {
                        Value::String(s) => have == Some(s.as_str()),
                        Value::Object(r) => {
                            let have: i64 = have.and_then(|h| h.parse().ok()).unwrap_or(0);
                            r.get("min")
                                .and_then(Value::as_i64)
                                .is_none_or(|m| have >= m)
                                && r.get("max")
                                    .and_then(Value::as_i64)
                                    .is_none_or(|m| have <= m)
                        }
                        _ => true,
                    }
                })
    }
    /// `Block.getDrops`: the block's loot table rolled with `roll`, drawing
    /// from the table's random sequence when it has one (`sequences`: the
    /// world's sequences and seed), else from `random`. The results come
    /// before `LootTable.createStackSplitter`, one per result, so a caller can
    /// copy the block entity's components onto each first; then it splits
    /// them with [`Self::split_stacks`].
    pub fn block_drops(
        &self,
        registry: &BlockRegistry,
        state: BlockStateId,
        roll: BlockLootRoll<'_>,
        random: &mut impl RandomSource,
        sequences: Option<(&mut crate::random_sequences::RandomSequences, i64)>,
    ) -> Vec<ItemStack> {
        self.block_drops_raw(registry, state, roll, random, sequences)
    }
    /// `LootTable.createStackSplitter` over [`Self::block_drops`]' results, in order.
    pub fn split_stacks(&self, stacks: Vec<ItemStack>) -> Vec<ItemStack> {
        let mut out = Vec::with_capacity(stacks.len());
        for stack in stacks {
            split_stack(self, stack, &mut out);
        }
        out
    }

    #[cfg(test)]
    pub(super) fn roll_block_table<R: RandomSource>(
        &self,
        table: &Value,
        block: &str,
        properties: &horizon_world::chunk::BlockProperties,
        roll: BlockLootRoll<'_>,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.roll_block_root(None, table, block, properties, roll, random)
    }
    pub(super) fn roll_block_root<R: RandomSource>(
        &self,
        id: Option<&str>,
        table: &Value,
        block: &str,
        properties: &horizon_world::chunk::BlockProperties,
        roll: BlockLootRoll<'_>,
        random: &mut R,
    ) -> Vec<ItemStack> {
        let ask = |_: &mut R, id: &str, level: u32| roll.levels.map_or(level, |ask| ask(id, level));
        let ctx = LootContext {
            held: roll.held,
            explosion_radius: roll.explosion,
            this_entity: roll.breaker,
            block_levels: roll.levels.map(|_| &ask as &LootLevels<'_, R>),
            location: roll.location,
            keep_empty: roll.keep_empty,
            dynamic: roll.dynamic,
            ..LootContext::new(self, block, properties)
        };
        let mut out = Vec::new();
        let aborted = ctx.evaluate_into(table, random, &mut out);
        ctx.finish_root(id, aborted, random, &mut out);
        out
    }
    /// Evaluate an entity's loot table (`minecraft:entities/<name>`).
    /// Evaluate any loot table by id (e.g. `minecraft:gameplay/chicken_lay`).
    pub fn loot_table<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.loot_table_for_command(id, killed_by_player, held, random, false)
    }
    /// `LootCommand.dropChestLoot`: output-list adapter; replacement keeps emitted empties.
    pub fn loot_table_for_command<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        self.roll_loot_table_with(
            id,
            LootTableRoll {
                killed_by_player,
                held,
                keep_empty,
                ..Default::default()
            },
            random,
        )
        .unwrap_or_default()
    }
    /// `LootTable.getRandomItems` of table `id` with `target` as THIS_ENTITY
    /// (an advancement reward's player, `LootParams` with ORIGIN and
    /// THIS_ENTITY): `entity_properties` on `this` asks `matcher`, as
    /// [`Self::entity_drops_with_target`] does for a death's table. The
    /// stacks come after the stack splitter. Empty when there is no table.
    pub fn loot_table_with_target<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        target: &horizon_world::loot::LootEntity,
        matcher: &dyn Fn(&Value, &horizon_world::loot::LootEntity) -> bool,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.roll_loot_table_with(
            id,
            LootTableRoll {
                killed_by_player,
                held,
                this: Some((target, matcher)),
                ..Default::default()
            },
            random,
        )
        .unwrap_or_default()
    }
    /// `LootTable.getRandomItems` of table `id` under
    /// `LootContextParamSets.ENTITY_INTERACT`
    /// (`LivingEntity.dropFromEntityInteractLootTable`): `target` as
    /// TARGET_ENTITY, `interacting` as INTERACTING_ENTITY (none for a
    /// dispenser), `held` as TOOL; no THIS_ENTITY and no ORIGIN, so
    /// `entity_properties` on `this` fails, on
    /// `target_entity`/`interacting_entity` asks `matcher`, and every
    /// `location_check` fails. The stacks
    /// come after the stack splitter. Empty when there is no table.
    pub fn loot_table_entity_interact<R: RandomSource>(
        &self,
        id: &str,
        held: Option<&ItemStack>,
        target: Option<&horizon_world::loot::LootEntity>,
        interacting: Option<&horizon_world::loot::LootEntity>,
        matcher: &dyn Fn(&Value, &horizon_world::loot::LootEntity) -> bool,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.roll_loot_table_with(
            id,
            LootTableRoll {
                held,
                target: target.map(|entity| (entity, matcher)),
                interacting: interacting.map(|entity| (entity, matcher)),
                // No ORIGIN in ENTITY_INTERACT: `LocationCheck` fails.
                location: Some(&|_| Some(false)),
                ..Default::default()
            },
            random,
        )
        .unwrap_or_default()
    }
    /// `LootTable.getRandomItems(LootParams)` of table `id` with an ORIGIN,
    /// `held` as the TOOL and, when `this_entity`, a THIS_ENTITY: the context
    /// `/loot … fish` gives (`LootContextParamSets.FISHING`). The stacks come
    /// after the stack splitter, each at most its item's stack size, empties
    /// left out. None when there is no such table.
    pub fn roll_loot_table<R: RandomSource>(
        &self,
        id: &str,
        held: Option<&ItemStack>,
        this_entity: bool,
        random: &mut R,
    ) -> Option<Vec<ItemStack>> {
        self.roll_loot_table_with(
            id,
            LootTableRoll {
                held,
                this_entity,
                ..Default::default()
            },
            random,
        )
    }
    /// `LootTable.getRandomItems` of any named table with explicit parameters.
    /// The caller supplies the place and block entity with `with_native_loot_place`.
    pub fn roll_loot_table_with<R: RandomSource>(
        &self,
        id: &str,
        roll: LootTableRoll<'_>,
        random: &mut R,
    ) -> Option<Vec<ItemStack>> {
        let table = self.loot.get(id)?;
        let empty = horizon_world::chunk::BlockProperties::new();
        let (block, properties) = roll.block.map_or(("", &empty), |state| {
            (state.name.as_str(), &state.properties)
        });
        let ctx = LootContext {
            held: roll.held,
            killed_by_player: roll.killed_by_player,
            this_entity: roll.this_entity || roll.this.is_some(),
            target: roll.this,
            interact_target: roll.target,
            interact_actor: roll.interacting,
            location: roll.location,
            keep_empty: roll.keep_empty,
            luck: roll.luck,
            explosion_radius: roll.explosion_radius,
            ..LootContext::new(self, block, properties)
        };
        // LootTable.getRandomItemsRaw visits the table itself first.
        NESTED_ROLLS.with(|v| v.borrow_mut().push(id.to_owned()));
        let mut out = Vec::new();
        let aborted = ctx.roll_into(table, random, &mut out);
        NESTED_ROLLS.with(|v| v.borrow_mut().pop());
        ctx.finish_root(Some(id), aborted, random, &mut out);
        Some(out)
    }
    /// The server random sequence a loot table draws from (`random_sequence`):
    /// vanilla's `LootContext.Builder.create` uses it instead of the level random.
    pub fn loot_sequence(&self, id: &str) -> Option<String> {
        self.loot.get(id)?["random_sequence"]
            .as_str()
            .map(str::to_owned)
    }
    pub(super) fn interact_roll<R: RandomSource>(
        &self,
        id: &str,
        table: &Value,
        block: &str,
        properties: &horizon_world::chunk::BlockProperties,
        random: &mut R,
    ) -> Vec<ItemStack> {
        LootContext::new(self, block, properties).evaluate_named_root(table, random, id)
    }
    /// `loot_table` drawing from any random (a random sequence).
    pub fn loot_table_from(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut impl RandomSource,
    ) -> Vec<ItemStack> {
        let empty = horizon_world::chunk::BlockProperties::new();
        self.loot_table_from_block(id, killed_by_player, held, "", &empty, random)
    }
    /// `loot_table_from` with the clicked block bound, as
    /// `Block.dropFromBlockInteractLootTable` binds it: a
    /// `block_state_property` or `match_block` condition in the table sees
    /// `block` and its `properties`.
    pub fn loot_table_from_block(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        block: &str,
        properties: &horizon_world::chunk::BlockProperties,
        random: &mut impl RandomSource,
    ) -> Vec<ItemStack> {
        let Some(table) = self.loot.get(id) else {
            return vec![];
        };
        let ctx = LootContext {
            held,
            killed_by_player,
            ..LootContext::new(self, block, properties)
        };
        ctx.evaluate_named_root(table, random, id)
    }
    /// `LootTable.getRandomItems` of an entity's table `id`.
    pub fn entity_drops<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
    ) -> Vec<ItemStack> {
        self.entity_drops_with(id, killed_by_player, held, random, None, None, None, false)
    }
    /// Command output retains emitted empty positions when replacing slots.
    pub fn entity_drops_for_command<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        self.entity_drops_with(
            id,
            killed_by_player,
            held,
            random,
            None,
            None,
            None,
            keep_empty,
        )
    }
    /// [`Self::entity_drops`] with `level` asked each time
    /// `enchanted_count_increase` or `random_chance_with_enchanted_bonus`
    /// reads the attacker's level.
    pub fn entity_drops_asked<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
        level: &mut horizon_world::loot::EnchantedLevel<'_, R>,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        let level = std::cell::RefCell::new(level);
        let levels = |random: &mut R, id: &str, read: u32| {
            let read = read.min(i32::MAX as u32) as i32;
            (level.borrow_mut())(random, id, read).max(0) as u32
        };
        self.entity_drops_with(
            id,
            killed_by_player,
            held,
            random,
            Some(&levels),
            None,
            None,
            keep_empty,
        )
    }
    /// Command drops with a live entity predicate context.
    pub fn entity_drops_with_target<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        target: &horizon_world::loot::LootEntity,
        matcher: &dyn Fn(&Value, &horizon_world::loot::LootEntity) -> bool,
        random: &mut R,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        self.entity_drops_with(
            id,
            killed_by_player,
            held,
            random,
            None,
            Some((target, matcher)),
            None,
            keep_empty,
        )
    }
    /// A listener can change the target at an enchanted-level read. Ask
    /// for the target's saved data when each copy actually runs.
    pub fn entity_drops_asked_with_target<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        target: &horizon_world::loot::LootEntity,
        matcher: &dyn Fn(&Value, &horizon_world::loot::LootEntity) -> bool,
        random: &mut R,
        level: &mut horizon_world::loot::EnchantedLevel<'_, R>,
        target_nbt: &dyn Fn() -> Option<horizon_core::nbt::Tag>,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        let level = std::cell::RefCell::new(level);
        let levels = |random: &mut R, id: &str, read: u32| {
            let read = read.min(i32::MAX as u32) as i32;
            (level.borrow_mut())(random, id, read).max(0) as u32
        };
        self.entity_drops_with(
            id,
            killed_by_player,
            held,
            random,
            Some(&levels),
            Some((target, matcher)),
            Some(target_nbt),
            keep_empty,
        )
    }
    fn entity_drops_with<R: RandomSource>(
        &self,
        id: &str,
        killed_by_player: bool,
        held: Option<&ItemStack>,
        random: &mut R,
        levels: Option<&LootLevels<'_, R>>,
        target: Option<EntityTarget<'_>>,
        target_nbt: Option<&dyn Fn() -> Option<horizon_core::nbt::Tag>>,
        keep_empty: bool,
    ) -> Vec<ItemStack> {
        let Some(table) = self.loot.get(id) else {
            return vec![];
        };
        let empty = horizon_world::chunk::BlockProperties::new();
        let ctx = LootContext {
            held,
            killed_by_player,
            entity_levels: levels,
            target,
            target_nbt,
            keep_empty,
            ..LootContext::new(self, "", &empty)
        };
        ctx.evaluate_named_root(table, random, id)
    }
}

/// `LootTable.createStackSplitter` (every item is enabled): a stack below its
/// stack size as it is, else copies of at most the stack size, in order. The
/// size is the stack's own `max_stack_size` (1 when it removes it), else its
/// item's (64 when the item has no facts, `Item.Properties`' default, as
/// `Items::load` and the world's loot facts give it).
pub(super) fn split_stack(items: &Items, stack: ItemStack, out: &mut Vec<ItemStack>) {
    let info = items.get(&stack.item);
    let removed = stack
        .data()
        .is_some_and(|data| data.other("!minecraft:max_stack_size").is_some());
    let max = if removed || stack.carries_component(None, "minecraft:max_stack_size") {
        crate::bundle::max_stack(items, &stack)
    } else {
        info.map_or(64, |info| info.max_stack.max(1))
    };
    if stack.count < max {
        out.push(stack);
        return;
    }
    let mut count = stack.count;
    while count > 0 {
        let mut copy = stack.clone();
        copy.count = max.min(count);
        if count < stack.count {
            loot_functions::share_pending_map(&mut copy);
        }
        count -= copy.count;
        out.push(copy);
    }
}
