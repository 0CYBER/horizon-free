//! Block entities removed by the block behaviour (`BlockEntity.preRemoveSideEffects`)
//! and broken-block resource drops (`Block.dropResources`): thin host wrapper over
//! [`horizon_gameplay::spill`].
use super::api_values::TryIntoApi;
use super::{Game, GameLevel, commands::terrain_cmds::loot_location_block};
use horizon_client::{
    containers::{BlockEntity, ModBlockEntity},
    items::{BlockLootRoll, ItemStack, Items},
    world::World,
};
use horizon_core::{nbt::Tag, position::BlockPos, provenance::StackId};
use horizon_gameplay::spill::{self as gp, SpillLevel};
use horizon_items::blocks::BlockFacts;
use horizon_world::{
    level::{Behaviours, LevelEvent},
    loot::LootPlace,
    registry::{BlockRegistry, BlockStateId},
};
use mod_api::EntityRef;
use std::sync::Arc;

pub(super) use horizon_gameplay::spill::{
    BlockDrops, BlockItemDrop, DropState, ItemRandom, Pending, Spawn, UsedDrops,
    places_shulker_box, pop_position, pop_position_from_face, prepare_item_random,
    put_saved_entity, restore_saved_entity, saved_entity,
};

pub(super) type Spill = gp::Spill<super::piston_carry_state::PositionChange>;

impl SpillLevel for GameLevel<'_> {
    fn world(&self) -> &World {
        self.world
    }
    fn world_mut(&mut self) -> &mut World {
        self.world
    }
    fn items(&self) -> &Items {
        self.items
    }
    fn facts(&self) -> &BlockFacts {
        self.facts
    }
    fn registry(&self) -> &BlockRegistry {
        self.registry
    }
    fn behaviours(&self) -> &Behaviours {
        self.behaviours
    }
    fn recipes(&self) -> &horizon_client::crafting::Recipes {
        self.recipes
    }
    fn block_drops_rule(&self) -> bool {
        self.rules.block_drops
    }
    fn pending_mut(&mut self) -> &mut Pending {
        self.pending
    }
    fn push_spawn(&mut self, spawn: Spawn) {
        self.spill.spawns.push(spawn);
    }
    fn spawns_len(&self) -> usize {
        self.spill.spawns.len()
    }
    fn push_used_drops(&mut self, used: UsedDrops) {
        self.spill.used.push(used);
    }
    fn push_orb(&mut self, at: [f64; 3], value: u32, merge_id: i32) {
        self.spill.orbs.push((at, value, merge_id));
    }
    fn push_removed_entity(&mut self, pos: [i32; 3], entity: BlockEntity) {
        self.spill.removed.push((pos, entity));
    }
    fn push_provenance_removed(&mut self, pos: [i32; 3], id: StackId, item: Arc<str>) {
        self.spill.provenance_removed.push((pos, id, item));
    }
    fn push_event(&mut self, event: LevelEvent) {
        self.events.push(event);
    }
    fn block_loot_place(&self, pos: BlockPos, state: BlockStateId) -> LootPlace {
        GameLevel::block_loot_place(self, pos, state)
    }
    fn interact_loot(&mut self, table: &'static str, state: BlockStateId) -> Vec<ItemStack> {
        self.items.interact_loot(
            table,
            self.registry,
            state,
            &mut self.world.random,
            self.rand_sequences,
            self.seed,
        )
    }
    fn unpack_block_loot(&mut self, key: (i32, i32, i32)) {
        self.unpack_loot(super::container_loot::LootTarget::Block(key), None);
    }
    fn drop_tool_for(&self, key: (i32, i32, i32)) -> (bool, Option<ItemStack>) {
        let machine = self
            .drop_tool
            .as_ref()
            .is_some_and(|(target, _)| *target == key);
        let tool = self
            .drop_tool
            .as_ref()
            .filter(|_| machine)
            .and_then(|(_, tool)| tool.clone());
        (machine, tool)
    }
    fn try_push_drop_into(&mut self, stack: ItemStack) -> Option<ItemStack> {
        if let Some(kept) = self.drop_into.as_mut() {
            kept.push(stack);
            None
        } else {
            Some(stack)
        }
    }
    fn attach_pending_to(&mut self, pos: [i32; 3], stack: &mut ItemStack) {
        self.pending.attach(self.items, pos, stack);
    }
    fn attach_and_split_pending(
        &mut self,
        pos: [i32; 3],
        stacks: Vec<ItemStack>,
    ) -> Vec<ItemStack> {
        self.pending.attach_and_split(self.items, pos, stacks)
    }
    fn record_pending_from(&mut self, pos: [i32; 3], entity: &BlockEntity, block: &str) {
        self.pending.record_from(self.world, pos, entity, block);
    }
    fn dynamic_pending(&self, pos: [i32; 3]) -> Vec<ItemStack> {
        self.pending.dynamic(pos, &self.items.component_defaults)
    }
    fn drop_breaker_matches(&self, pos: BlockPos) -> bool {
        self.drop_breaker_at == Some(pos)
    }
    fn drop_entity_at(&self, pos: BlockPos) -> Option<EntityRef> {
        self.drop_entity
            .filter(|_| self.drop_breaker_at == Some(pos))
    }
    fn roll_block_loot(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        entity: Option<EntityRef>,
        roll: BlockLootRoll<'_>,
    ) -> Vec<ItemStack> {
        GameLevel::roll_block_loot(self, pos, state, entity, roll)
    }
    fn part_break_experience(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        breaker: Option<u128>,
        tool: Option<&ItemStack>,
    ) -> Option<u32> {
        GameLevel::part_break_experience(self, pos, state, breaker, tool)
    }
    fn block_drops_ready(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        breaker: Option<u128>,
        tool: Option<&ItemStack>,
        dropped: BlockDrops,
    ) -> BlockDrops {
        GameLevel::block_drops_ready(self, pos, state, breaker, tool, dropped)
    }
    fn remove_gateway(&mut self, pos: [i32; 3]) {
        self.positions.gateways.remove(&pos);
    }
    fn remove_hopper(&mut self, pos: (i32, i32, i32)) {
        self.positions.hoppers.remove(&pos);
    }
    fn api_pre_remove_side_effects(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        entity: &ModBlockEntity,
        drops: &mut Vec<ItemStack>,
    ) {
        GameLevel::api_pre_remove_side_effects(self, pos, old, entity, drops);
    }
    fn jukebox_is_in_playlist_mode(&self, pos: BlockPos) -> bool {
        self.behaviours.jukebox_is_in_playlist_mode(self, pos)
    }
    fn unpack_decorated_pot_tag(&mut self, pos: BlockPos, tag: &mut Tag) -> Option<ItemStack> {
        let mint = &self.provenance_mint;
        let items = self.items;
        super::decorated_pot::unpack_loot(
            tag,
            self.loot.as_deref(),
            &mut self.world.random,
            self.rand_sequences,
            self.seed,
            |stack| {
                if let Some(mint) = mint.as_ref() {
                    mint.loot_stack(
                        items,
                        stack,
                        horizon_core::provenance::Actor::Server,
                        [pos.x, pos.y, pos.z],
                        0,
                    );
                }
            },
        );
        horizon_client::lan::provenance::maybe_disk_codec(mint.is_some(), || {
            tag.get("item")
                .and_then(horizon_client::save::item_from_nbt)
        })
    }
    fn pop_resource(&mut self, pos: [i32; 3], stack: ItemStack) {
        GameLevel::pop_resource(self, pos, stack);
    }
    fn block_dropped(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        breaker: Option<u128>,
        tool: Option<&ItemStack>,
        stacks: Vec<ItemStack>,
        exp_to_drop: Option<u32>,
    ) -> BlockDrops {
        GameLevel::block_dropped(self, pos, state, breaker, tool, stacks, exp_to_drop)
    }
    fn block_drop_item(&mut self, at: [i32; 3], stack: ItemStack) -> BlockItemDrop {
        GameLevel::block_drop_item(self, at, stack)
    }
    fn award_orbs(&mut self, at: [f64; 3], amount: u32) {
        GameLevel::award_orbs(self, at, amount);
    }
    fn jukebox_stopped(&mut self, pos: BlockPos, state: BlockStateId) {
        GameLevel::jukebox_stopped(self, pos, state);
    }
    fn remove_saved_entity(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        side_effects: bool,
    ) -> bool {
        GameLevel::remove_saved_entity(self, pos, old, side_effects)
    }
    fn drop_item_stack(&mut self, pos: BlockPos, stack: Option<ItemStack>) {
        GameLevel::drop_item_stack(self, pos, stack);
    }
}

impl GameLevel<'_> {
    fn pop_resource(&mut self, pos: [i32; 3], stack: ItemStack) {
        gp::level::pop_resource(self, pos, stack);
    }

    pub(super) fn pop_block_item(&mut self, pos: BlockPos, state: BlockStateId) {
        gp::level::pop_block_item(self, pos, state);
    }

    pub(super) fn pop_above(&mut self, pos: BlockPos, item: Arc<str>) {
        gp::level::pop_above(self, pos, item);
    }

    pub(super) fn drop_interact_loot(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        table: &'static str,
    ) {
        gp::level::drop_interact_loot(self, pos, state, table);
    }

    fn block_loot_place(&self, pos: BlockPos, state: BlockStateId) -> LootPlace {
        let key = (pos.x, pos.y, pos.z);
        let block_entity = match self.world.block_entities.get(&key) {
            Some(entity) => Some(horizon_client::save::full_block_entity_data(
                key,
                entity,
                &self.facts.get(state).name,
                self.world.block_entity_source(key),
                self.world.block_name(key),
                self.world.block_lock(key),
            )),
            None => saved_entity(self.world, [pos.x, pos.y, pos.z]),
        };
        let at = [pos.x, pos.y, pos.z];
        let centre = at.map(|v| f64::from(v) + 0.5);
        let implicit = block_entity
            .as_ref()
            .and_then(|_| Game::mod_entity_components_in(self.world, at, || self.api_level));
        let mut place = self.unpack_place(centre, key, Some(state), block_entity);
        crate::game::api_values::add_implicit_components(
            &mut place.block_entity_components,
            implicit,
        );
        place
    }

    pub(super) fn drop_resources_now(&mut self, pos: BlockPos, state: BlockStateId) {
        gp::level::drop_resources_now(self, pos, state);
    }

    pub(super) fn block_drops_of(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        tool: Option<&ItemStack>,
        entity: Option<EntityRef>,
    ) -> Vec<ItemStack> {
        gp::level::block_drops_of(self, pos, state, tool, entity)
    }

    pub(super) fn block_dropped(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        breaker: Option<u128>,
        tool: Option<&ItemStack>,
        stacks: Vec<ItemStack>,
        exp_to_drop: Option<u32>,
    ) -> BlockDrops {
        gp::level::block_dropped(self, pos, state, breaker, tool, stacks, exp_to_drop)
    }

    pub(super) fn block_drop_item(&mut self, at: [i32; 3], stack: ItemStack) -> BlockItemDrop {
        gp::level::block_drop_item(self, at, stack)
    }

    pub(super) fn block_drops_ready(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        breaker: Option<u128>,
        tool: Option<&ItemStack>,
        dropped: BlockDrops,
    ) -> BlockDrops {
        let BlockDrops {
            mut items,
            mut experience,
            mut canceled,
        } = dropped;
        if self.native_authoritative
            && mod_api::__private::listened(mod_api::HookId::BlockDrops)
            && let Ok(mut snapshots) = items.try_into_api()
        {
            let (block_entity, breaker_entity) = self.drop_event_refs(pos, breaker);
            let mut next_experience = experience;
            let mut next_canceled = canceled;
            self.native_block_drops(crate::game::native_hooks::BlockDropsCall {
                dimension: self.dimension,
                pos,
                state,
                breaker,
                breaker_entity,
                block_entity,
                tool,
                drops: &mut snapshots,
                experience: &mut next_experience,
                cancel: &mut next_canceled,
            });
            if let Ok(mut next_items) =
                super::api_values::item_drops_into_engine(&snapshots, self.items)
            {
                for (next, original) in next_items.iter_mut().zip(&items) {
                    next.random = original.random;
                }
                items = next_items;
                experience = next_experience;
                canceled = next_canceled;
            }
        }
        if canceled || !self.rules.block_drops {
            items.clear();
            experience = 0;
        }
        BlockDrops {
            items,
            experience,
            canceled,
        }
    }

    pub(super) fn award_orbs(&mut self, at: [f64; 3], amount: u32) {
        gp::level::award_orbs(self, at, amount);
    }

    pub(crate) fn remove_entity(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        side_effects: bool,
    ) -> u8 {
        gp::level::remove_entity(self, pos, old, side_effects)
    }

    fn jukebox_stopped(&mut self, pos: BlockPos, state: BlockStateId) {
        gp::level::jukebox_stopped(self, pos, state);
    }

    fn remove_saved_entity(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        side_effects: bool,
    ) -> bool {
        gp::level::remove_saved_entity(self, pos, old, side_effects)
    }

    pub(super) fn drop_lost_contents(&mut self, pos: BlockPos, items: Vec<Option<ItemStack>>) {
        gp::level::drop_lost_contents(self, pos, items);
    }

    fn drop_item_stack(&mut self, pos: BlockPos, stack: Option<ItemStack>) {
        gp::level::drop_item_stack(self, pos, stack);
    }
}

impl Game<'_> {
    pub(in crate::game) fn roll_block_loot(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        entity: Option<u32>,
        roll: BlockLootRoll<'_>,
    ) -> Vec<ItemStack> {
        let origin = Some(pos.map(|v| f64::from(v) + 0.5));
        let keep_empty = roll.keep_empty;
        if mod_api::__private::listened(mod_api::HookId::EnchantedBlockLoot) {
            let at = BlockPos::new(pos[0], pos[1], pos[2]);
            let entity = self.loot_entity_ref(entity);
            let mut drops =
                self.with_level(|_, level, _| level.roll_block_loot(at, state, entity, roll));
            self.search_drop_maps(&mut drops, origin, keep_empty);
            return drops;
        }
        let (items, registry) = (world_items!(self), &self.pack.assets.registry);
        let chunks = &self.world.chunks;
        let location = |condition: &serde_json::Value| {
            loot_location_block(condition, pos, chunks, registry, items)
        };
        let roll = BlockLootRoll {
            location: Some(&location),
            ..roll
        };
        let mut drops = items.block_drops(
            registry,
            state,
            roll,
            &mut self.world.random,
            Some((&mut self.rand_sequences, self.level.seed)),
        );
        self.search_drop_maps(&mut drops, origin, keep_empty);
        drops
    }

    pub(in crate::game) fn loot_entity_ref(&self, id: Option<u32>) -> Option<EntityRef> {
        let epoch = self.native_lifecycle.epoch()?;
        Some(EntityRef::new(epoch, id.filter(|id| *id != 0)?))
    }

    pub(in crate::game) fn provenance_block_departure(
        &self,
        pos: [i32; 3],
    ) -> Option<Vec<horizon_core::provenance::Held>> {
        let observer = self.lan.as_ref()?.hub.provenance_host()?;
        let entity = self.world.block_entities.get(&(pos[0], pos[1], pos[2]))?;
        let mut slots = entity.slots().to_vec();
        let dim = horizon_client::lan::provenance::dimension_id(self.dim.id());
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let mut view = observer.snapshot(&max);
        for (slot, stack) in slots.iter_mut().enumerate() {
            view.slot(
                horizon_core::provenance::Location::Block {
                    dim,
                    pos,
                    slot: slot as u16,
                },
                stack,
            );
        }
        let mut held = view.finish();
        let id = self.world.block_stack_id((pos[0], pos[1], pos[2]));
        if id.is_tracked() {
            let state = self.world.block(pos[0], pos[1], pos[2]);
            held.push(super::saving::placed_shulker(
                dim,
                pos,
                id,
                self.res.facts().get(state).item.clone(),
            ));
        }
        (!held.is_empty()).then_some(held)
    }

    pub(in crate::game) fn provenance_dropped_snapshot(
        &self,
    ) -> horizon_client::fast_hash::FxHashSet<u32> {
        self.dropped.iter().map(|item| item.id).collect()
    }

    pub(super) fn record_provenance_block_departure(
        &mut self,
        existing_dropped: &horizon_client::fast_hash::FxHashSet<u32>,
        before: &[horizon_core::provenance::Held],
    ) {
        self.record_provenance_departure(
            existing_dropped,
            before,
            &[],
            horizon_core::provenance::Cause::Drop,
        );
    }

    pub(in crate::game) fn record_provenance_departure(
        &mut self,
        existing_dropped: &horizon_client::fast_hash::FxHashSet<u32>,
        before: &[horizon_core::provenance::Held],
        destroyed: &[horizon_core::provenance::Held],
        cause: horizon_core::provenance::Cause,
    ) {
        use horizon_core::provenance::{Actor, Cause, Location, Transaction};
        let entities: Vec<_> = self
            .dropped
            .iter()
            .filter(|item| !existing_dropped.contains(&item.id))
            .map(|item| item.id)
            .collect();
        let entities: std::collections::HashMap<_, _> = entities
            .into_iter()
            .map(|id| (id, self.provenance_entity_uuid(id)))
            .collect();
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let tick = host.hub.ticks;
        let Some(mut observer) = host.hub.provenance_host_mut() else {
            return;
        };
        let mut view = observer.hygiene_and_collect(&max);
        for item in self.dropped.iter_mut() {
            if let Some(&uuid) = entities.get(&item.id)
                && (!matches!(cause, Cause::Destroy(_))
                    || !item.stack.stack_id.is_tracked()
                    || before
                        .iter()
                        .any(|held| held.id.same_id(item.stack.stack_id)))
            {
                view.stack(Location::Entity { uuid, slot: 0 }, &mut item.stack);
            }
        }
        let after = view.finish();
        observer.transaction(
            &Transaction::new(tick, Actor::Server, cause)
                .before(before)
                .after(&after)
                .destroyed(destroyed),
        );
    }

    pub(super) fn spawn_block_drops(&mut self, pos: [i32; 3], dropped: BlockDrops) {
        for item in dropped.items {
            self.add_item_drop(item, Some(pos));
        }
        if dropped.experience > 0 {
            self.spawn_orbs(pos.map(|v| f64::from(v) + 0.5), dropped.experience);
        }
    }

    pub(super) fn add_item_drop(&mut self, mut drop: BlockItemDrop, origin: Option<[i32; 3]>) {
        if self.provenance_on() {
            let actor = self.block_drop_actor();
            let pos = origin.unwrap_or_else(|| drop.position.map(|v| v.floor() as i32));
            self.provenance_minted(
                [&mut drop.stack],
                horizon_core::provenance::MintSource::BlockBreak,
                actor,
                pos,
            );
        }
        self.spawn_prepared_drop(drop);
    }

    fn block_drop_actor(&self) -> horizon_core::provenance::Actor {
        self.provenance_player_actor(self.lan_break_pos.and(self.lan_acting_uuid))
    }

    pub(super) fn spawn_prepared_drop(&mut self, drop: BlockItemDrop) {
        let random = drop.random_with_state();
        let velocity = Some(drop.velocity);
        self.add_item_entity_prepared(
            drop.stack,
            drop.position,
            velocity,
            drop.pickup_delay,
            random,
        );
    }

    pub(super) fn flush_spill(&mut self) {
        if self.spill.is_empty() {
            return;
        }
        let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
        let mut spill = std::mem::take(&mut self.spill);
        self.finish_piston_position_changes(std::mem::take(&mut spill.piston_positions));
        let used = std::mem::take(&mut spill.used);
        let tool = self.held().cloned();
        let player = Some(self.native_acting_id());
        gp::retell_runs(&mut spill.spawns, &used, |used, origin, drops| {
            let block = Some((used.pos, used.state));
            self.native_use_drops(
                used.table,
                origin,
                block,
                None,
                player,
                tool.as_ref(),
                drops,
            );
        });
        let before = self.lan.as_ref().and_then(|host| {
            let observer = host.hub.provenance_host()?;
            let dim = horizon_client::lan::provenance::dimension_id(self.dim.id());
            let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
            let mut view = observer.snapshot(&max);
            for (pos, entity) in &spill.removed {
                for (slot, stack) in entity.slots().iter().enumerate() {
                    if let Some(mut stack) = stack.clone() {
                        view.stack(
                            horizon_core::provenance::Location::Block {
                                dim,
                                pos: *pos,
                                slot: slot as u16,
                            },
                            &mut stack,
                        );
                    }
                }
            }
            let mut held = view.finish();
            held.extend(spill.provenance_removed.iter().map(|(pos, id, item)| {
                super::saving::placed_shulker(dim, *pos, *id, item.clone())
            }));
            (!held.is_empty()).then_some(held)
        });
        let existing_dropped = before.as_ref().map(|_| self.provenance_dropped_snapshot());
        let actor = self.provenance_on().then(|| self.block_drop_actor());
        let mut searched = None;
        for mut s in spill.spawns {
            if let Some(pos) = s.mint_at {
                let origin = Some(pos.map(|v| f64::from(v) + 0.5));
                if !self.search_map_piece(&mut s.stack, origin, &mut searched) {
                    continue;
                }
            }
            if let (Some(actor), Some(pos)) = (actor, s.mint_at) {
                self.provenance_minted(
                    [&mut s.stack],
                    horizon_core::provenance::MintSource::BlockBreak,
                    actor,
                    pos,
                );
            }
            self.add_item_entity_prepared(s.stack, s.pos, s.motion, s.delay, s.random);
        }
        if let (Some(before), Some(existing_dropped)) = (before, existing_dropped) {
            self.record_provenance_block_departure(&existing_dropped, &before);
        }
        for (at, value, merge_id) in spill.orbs {
            self.award_orb(at, value, merge_id);
        }
        for (pos, entity) in spill.removed {
            let key = (pos[0], pos[1], pos[2]);
            if matches!(entity, BlockEntity::Jukebox(_)) {
                self.jukebox_removed(pos);
            }
            self.container_block_removed(key, entity);
        }
    }
}

#[cfg(test)]
#[path = "tests/mod_shulker_break_tests.rs"]
mod mod_shulker_break_tests;

#[cfg(test)]
#[path = "tests/double_plant_drop_tests.rs"]
mod double_plant_drop_tests;

#[cfg(test)]
#[path = "tests/level_break_loot_tests.rs"]
mod level_break_loot_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::{
        chunk::Chunk,
        containers::{ModBlockEntity, ModBlockEntityFields, ModContainer},
    };
    use horizon_core::random::RandomSource;
    use horizon_world::level::removal;
    use std::sync::Arc;

    /// Listens to `block_drops`: takes any break of dirt, adds 2 points to the rest.
    struct DropsMod;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for DropsMod {
        fn block_drops(
            &self,
            _: &dyn mod_api::LevelHost,
            event: &mut mod_api::BlockDropsEvent<'_>,
        ) -> mod_api::Flow {
            if event.drops.iter().any(|d| {
                mod_api::__private::item_key_id(d.stack.item()).unwrap() == "minecraft:dirt"
            }) {
                return mod_api::Flow::Cancel;
            }
            event.experience += 2;
            mod_api::Flow::Continue
        }
    }

    #[test]
    #[ignore = "daily"]
    fn block_drops_draws_before_the_event_and_cancel_empties_the_break() {
        use horizon_core::random::LegacyRandom;
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let dirt = registry.default_state("minecraft:dirt").unwrap();
            let ore = registry.default_state("minecraft:diamond_ore").unwrap();
            let pos = BlockPos::new(1, 64, 2);
            let break_of = |game: &mut Game<'_>, state, item, exp_to_drop| {
                game.world.random =
                    horizon_core::random::LevelRandom::for_level(LegacyRandom::new(7));
                let dropped = game.with_level(|_, level, _| {
                    level.block_dropped(
                        pos,
                        state,
                        None,
                        None,
                        vec![ItemStack::new(item, 1)],
                        exp_to_drop,
                    )
                });
                (dropped, game.world.random.next_int())
            };
            let (plain_ore, ore_after) = break_of(game, ore, "minecraft:diamond", None);
            let (plain_dirt, dirt_after) = break_of(game, dirt, "minecraft:dirt", None);
            let (overridden, _) = break_of(game, ore, "minecraft:diamond", Some(17));
            assert_eq!(overridden.experience, 17);
            assert_eq!(plain_dirt.items.len(), 1);
            let mods: mod_api::Mods =
                vec![mod_api::ModEntry::new("block-drops", Box::new(DropsMod))].into();
            mod_platform::testing::with_mods(mods, || {
                let (heard, after) = break_of(game, ore, "minecraft:diamond", None);
                assert_eq!(after, ore_after);
                assert_eq!(heard.items.len(), 1);
                assert_eq!(heard.items[0].position, plain_ore.items[0].position);
                assert_eq!(heard.experience, plain_ore.experience + 2);
                assert!(!heard.canceled);
                let (overridden, _) = break_of(game, ore, "minecraft:diamond", Some(17));
                assert_eq!(overridden.experience, 19);
                let (taken, after) = break_of(game, dirt, "minecraft:dirt", None);
                assert_eq!(after, dirt_after);
                assert!(taken.canceled && taken.items.is_empty() && taken.experience == 0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_block_entity_part_gives_back_what_it_held_when_removed() {
        use mod_api::Holder;
        use mod_platform::__private::part_tests::{HOARD, HOARD_ASKED, game_thread};
        use std::sync::atomic::Ordering;
        crate::game::native_entity_refs::tests::with_game(|game| {
            let _mods = game_thread();
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let asked = HOARD_ASKED.load(Ordering::Relaxed);
            for (id, hoard, side_effects, gold) in [
                ("doubler:hoard", 5, true, 5),
                ("doubler:hoard", 5, false, 0),
                ("doubler:hoard", 0, true, 0),
                ("doubler:press_entity", 5, true, 0),
            ] {
                let pos = BlockPos::new(1, 64, 2);
                let key = (pos.x, pos.y, pos.z);
                let entity = BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    id.into(),
                    ModBlockEntityFields::default(),
                )));
                game.world.block_entities.insert(key, entity);
                let holder = Holder::BlockEntity([pos.x, pos.y, pos.z]);
                let host: &mut dyn mod_api::Host = game;
                HOARD.set(host, holder, hoard).unwrap();
                let (spawns, random) = game.with_level(|_, level, _| {
                    let mut scatter = level.world.random.clone();
                    level.remove_entity(pos, stone, side_effects);
                    let count = level.spill.spawns.iter().map(|s| s.stack.count).sum();
                    if count > 0 {
                        removal::drop_item_stack(&mut scatter, pos, count);
                    }
                    let spawns: Vec<_> = level
                        .spill
                        .spawns
                        .iter()
                        .map(|s| (s.stack.item.to_string(), s.stack.count))
                        .collect();
                    (spawns, scatter.next_int() == level.world.random.next_int())
                });
                let total: u32 = spawns.iter().map(|(_, count)| count).sum();
                assert!(
                    spawns
                        .iter()
                        .all(|(item, _)| item == "minecraft:gold_ingot")
                );
                assert_eq!(
                    total, gold,
                    "{id} holding {hoard}, side effects {side_effects}"
                );
                assert!(random, "{id}: the random drew only the scatter");
                assert!(game.world.block_entities.get(&key).is_none());
            }
            assert_eq!(HOARD_ASKED.load(Ordering::Relaxed) - asked, 2);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_kept_container_keeps_its_stacks_on_removal_and_an_unmarked_one_scatters() {
        struct Keeper;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Keeper {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                let press = r.block_key("test:press");
                r.block_container_keeps_contents(&press);
            }
        }
        let Some(root) = crate::game::native_entity_refs::tests::declared_part_root(
            "game::spill::tests::a_kept_container_keeps_its_stacks_on_removal_and_an_unmarked_one_scatters",
        ) else {
            return;
        };
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("keeper", Box::new(Keeper))].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game_at(root, |game| {
                game.options.dedicated = Some(Vec::new());
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = &game.pack.assets.registry;
                let press = registry.default_state("test:press").unwrap();
                let bin = registry.default_state("test:void_bin").unwrap();
                let container = Arc::new(ModContainer {
                    slots: 1,
                    ..Default::default()
                });
                game.world.block_entities.set_mod_containers(
                    [(press.0, container.clone()), (bin.0, container)]
                        .into_iter()
                        .collect(),
                );
                for (block, scattered) in [(press, 0), (bin, 3)] {
                    let pos = BlockPos::new(1, 64, 2);
                    let fields = ModBlockEntityFields {
                        items: vec![Some(ItemStack::new("minecraft:diamond", 3))],
                        ..Default::default()
                    };
                    game.world.block_entities.insert(
                        (pos.x, pos.y, pos.z),
                        BlockEntity::Mod(Box::new(ModBlockEntity::new(
                            "keeper:box".into(),
                            fields,
                        ))),
                    );
                    let count: u32 = game.with_level(|_, level, _| {
                        level.spill.spawns.clear();
                        level.remove_entity(pos, block, true);
                        level.spill.spawns.iter().map(|s| s.stack.count).sum()
                    });
                    assert_eq!(count, scattered, "{block:?}");
                }
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_block_entity_removing_itself_in_its_tick_is_not_asked() {
        use mod_api::Holder;
        use mod_platform::__private::part_tests::{HOARD, HOARD_ASKED};
        use std::sync::atomic::Ordering;
        let Some(root) = crate::game::native_entity_refs::tests::declared_part_root(
            "game::spill::tests::a_block_entity_removing_itself_in_its_tick_is_not_asked",
        ) else {
            return;
        };
        crate::game::native_entity_refs::tests::with_game_at(root, |game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let granite = registry.default_state("minecraft:granite").unwrap();
            let pos = BlockPos::new(1, 64, 2);
            let key = (pos.x, pos.y, pos.z);
            game.world.set(pos.x, pos.y, pos.z, stone).unwrap();
            game.world.block_entities.set_mod_containers(
                [(
                    stone.0,
                    Arc::new(ModContainer {
                        slots: 1,
                        ..Default::default()
                    }),
                )]
                .into_iter()
                .collect(),
            );
            let fields = ModBlockEntityFields {
                items: vec![Some(ItemStack::new("minecraft:diamond", 3))],
                data: vec![1],
                ..Default::default()
            };
            game.world.block_entities.insert(
                key,
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    "doubler:hoard".into(),
                    fields,
                ))),
            );
            let holder = Holder::BlockEntity([pos.x, pos.y, pos.z]);
            let host: &mut dyn mod_api::Host = game;
            HOARD.set(host, holder, 5).unwrap();
            let asked = HOARD_ASKED.load(Ordering::Relaxed);
            let dropped = game.dropped.len();
            game.tick_mod_block_entity(key);
            assert_eq!(game.world.block(pos.x, pos.y, pos.z), granite);
            assert_eq!(HOARD_ASKED.load(Ordering::Relaxed), asked);
            assert!(game.world.block_entities.attachments(key).is_none());
            let out: Vec<_> = game.dropped[dropped..]
                .iter()
                .map(|d| (d.stack.item.to_string(), d.stack.count))
                .collect();
            assert_eq!(out, [("minecraft:diamond".to_owned(), 3)]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_kept_block_replaced_in_its_own_tick_drops_nothing() {
        use mod_api::HostBlockStates;
        struct Replacer(mod_api::BlockKey);
        #[mod_api::horizon_part]
        impl mod_api::BlockPart for Replacer {}
        #[mod_api::horizon_part]
        impl mod_api::BlockEntityPart for Replacer {
            fn block_entity_tick(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::BlockEntityTickEvent<'_>,
            ) {
                if event.entity.data == [1] {
                    let level = host.level("minecraft:overworld").unwrap();
                    let state = mod_api::BlockState::of(&host.block_states(), self.0, &[]).unwrap();
                    let _ = level.set_block(
                        host,
                        event.pos,
                        state,
                        mod_api::BlockUpdateFlags::KNOWN_SHAPE,
                    );
                }
            }
        }
        struct Keeper;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Keeper {
            fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
                let press = r.block_key("test:press");
                r.block_container_keeps_contents(&press);
                let granite = r.block_key("minecraft:granite");
                let kind = r
                    .block_entity_type("replacer")
                    .blocks(&["test:press"])
                    .build();
                r.block_entity_part(&kind, Replacer(granite)).unwrap();
            }
        }
        let Some(root) = crate::game::native_entity_refs::tests::declared_part_root(
            "game::spill::tests::a_kept_block_replaced_in_its_own_tick_drops_nothing",
        ) else {
            return;
        };
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("keeper", Box::new(Keeper))].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game_at(root, |game| {
                game.options.dedicated = Some(Vec::new());
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let registry = &game.pack.assets.registry;
                let press = registry.default_state("test:press").unwrap();
                let granite = registry.default_state("minecraft:granite").unwrap();
                let pos = BlockPos::new(1, 64, 2);
                let key = (pos.x, pos.y, pos.z);
                game.world.set(pos.x, pos.y, pos.z, press).unwrap();
                game.world.block_entities.set_mod_containers(
                    [(
                        press.0,
                        Arc::new(ModContainer {
                            slots: 1,
                            ..Default::default()
                        }),
                    )]
                    .into_iter()
                    .collect(),
                );
                game.world.block_entities.insert(
                    key,
                    BlockEntity::Mod(Box::new(ModBlockEntity::new(
                        "keeper:replacer".into(),
                        ModBlockEntityFields {
                            items: vec![Some(ItemStack::new("minecraft:diamond", 3))],
                            data: vec![1],
                            ..Default::default()
                        },
                    ))),
                );
                let dropped = game.dropped.len();
                game.tick_mod_block_entity(key);
                assert_eq!(game.world.block(pos.x, pos.y, pos.z), granite);
                assert_eq!(
                    game.dropped.len(),
                    dropped,
                    "the kept stacks didn't scatter"
                );
            });
        });
    }
}

#[cfg(test)]
mod crafter_drop_name_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn actual_crafter_destruction_keeps_source_name_off_the_dropped_item() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            assert!(game.run_command("forceload add 0 0"));
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            assert!(
                game.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS)
            );
            let clock = game.world.game_time;
            let mut unexpected = Vec::new();
            for (x, z, kind, name) in [
                (3, 11, "chest", Some("Box")),
                (11, 11, "shulker_box", Some("Box")),
                (11, 3, "crafter", None),
                (3, 3, "crafter", Some("Rig")),
            ] {
                let extra = name.map_or(String::new(), |n| format!(",CustomName:\"{n}\""));
                assert!(game.run_command(&format!(
                "setblock {x} 200 {z} minecraft:{kind}{{Items:[{{Slot:0b,id:\"minecraft:diamond\",count:3,components:{{\"minecraft:custom_data\":{{h212:1}}}}}}]{extra}}} strict"
            )));
                let key = (x, 200, z);
                let item_id = format!("minecraft:{kind}");
                assert_eq!(
                    &*game.res.facts().get(game.world.block(x, 200, z)).name,
                    item_id
                );
                assert_eq!(
                    &*game.res.facts().get(game.world.block(x, 199, z)).name,
                    "minecraft:stone"
                );
                assert_eq!(
                    game.world.block_name(key),
                    name.map(|n| Tag::String(n.into())).as_ref()
                );
                let entity = game
                    .world
                    .block_entities
                    .get(&key)
                    .expect("actual source block entity");
                assert_eq!(matches!(entity, BlockEntity::Crafter(_)), kind == "crafter");
                let diamond = entity.slots()[0].as_ref().expect("actual loaded inventory");
                assert_eq!((&*diamond.item, diamond.count), ("minecraft:diamond", 3));
                assert_eq!(
                    diamond
                        .data()
                        .and_then(|d| d.other("minecraft:custom_data"))
                        .and_then(|t| t.get("h212")),
                    Some(&Tag::Int(1))
                );
                assert!(game.world.loaded(x, z), "actual destruction-level chunk");
                assert!(game.run_command(&format!(
                "execute if data block {x} 200 {z} {{id:\"minecraft:{kind}\",x:{x},y:200,z:{z}}}"
            )));
                if let Some(n) = name {
                    assert!(game.run_command(&format!(
                        "execute if data block {x} 200 {z} {{CustomName:\"{n}\"}}"
                    )));
                } else {
                    assert!(
                        game.run_command(&format!(
                            "execute unless data block {x} 200 {z} CustomName"
                        ))
                    );
                }
                let start = game.dropped.len();
                assert!(game.run_command(&format!("setblock {x} 200 {z} air destroy")));
                game.flush_spill();
                assert!(game.res.facts().is_air(game.world.block(x, 200, z)));
                assert!(!game.world.block_entities.contains_key(&key));
                assert!(!game.world.block_names.contains_key(&key));
                let emitted = &game.dropped[start..];
                let matching: Vec<_> = emitted
                    .iter()
                    .filter(|d| *d.stack.item == item_id)
                    .collect();
                assert_eq!(matching.len(), 1, "one actual block item: {kind}");
                let drop = matching[0];
                assert_eq!(drop.stack.count, 1);
                assert_eq!((drop.age, drop.pickup_delay), (0, 10));
                let actual = drop.stack.data().and_then(|d| d.custom_name.as_ref());
                if kind == "crafter" {
                    if actual.is_some() {
                        unexpected.push((name, actual.cloned()));
                    }
                } else {
                    assert_eq!(
                        actual,
                        Some(&Tag::String("Box".into())),
                        "positive ordinary name-copy control"
                    );
                }
                if kind == "shulker_box" {
                    let contents = &drop.stack.data().unwrap().container;
                    assert_eq!(contents.len(), 1);
                    let kept = &contents[0].1;
                    assert_eq!((&*kept.item, kept.count), ("minecraft:diamond", 3));
                    assert_eq!(
                        kept.data()
                            .and_then(|d| d.other("minecraft:custom_data"))
                            .and_then(|t| t.get("h212")),
                        Some(&Tag::Int(1))
                    );
                    assert_eq!(emitted.len(), 1);
                } else {
                    let contents: Vec<_> = emitted
                        .iter()
                        .filter(|d| &*d.stack.item == "minecraft:diamond")
                        .collect();
                    assert_eq!(contents.len(), 1);
                    assert_eq!(contents[0].stack.count, 3);
                    assert_eq!(
                        contents[0]
                            .stack
                            .data()
                            .and_then(|d| d.other("minecraft:custom_data"))
                            .and_then(|t| t.get("h212")),
                        Some(&Tag::Int(1))
                    );
                    assert_eq!(emitted.len(), 2);
                }
                assert_eq!(game.world.game_time, clock, "zero observation ticks");
            }
            assert!(
                unexpected.is_empty(),
                "actual vanilla crafter drop retained source name: {unexpected:?}"
            );
        });
    }
}

#[cfg(test)]
mod saved_sherd_tests {
    use super::Pending;
    use crate::game::game_tests::tests::server_game;
    use horizon_client::items::ItemStack;

    #[test]
    #[ignore = "daily"]
    fn a_saved_pots_sherds_drop_as_the_worlds_stacks() {
        let mut resources = None;
        let game = server_game(&mut resources);
        let tag = horizon_core::nbt::parse_snbt(
            r#"{id:"minecraft:decorated_pot",sherds:{back:"minecraft:brick",front:{id:"minecraft:angler_pottery_sherd",count:1,components:{"minecraft:max_stack_size":64}}}}"#,
        )
        .unwrap()
        .0;
        let saved = tag.clone();
        let template = horizon_client::save::item_from_nbt(
            tag.get("sherds").and_then(|s| s.get("front")).unwrap(),
        );
        assert_ne!(
            template,
            Some(ItemStack::new("minecraft:angler_pottery_sherd", 1))
        );
        let mut pending = Pending::default();
        pending.record_saved([0, 0, 0], &tag);
        assert_eq!(
            pending.dynamic([0, 0, 0], &game.items().component_defaults),
            vec![
                ItemStack::new("minecraft:brick", 1),
                ItemStack::new("minecraft:angler_pottery_sherd", 1),
            ]
        );
        assert!(tag == saved, "the saved template is left as written");
        let mut pot = ItemStack::new("minecraft:decorated_pot", 1);
        pending.attach(game.items(), [0, 0, 0], &mut pot);
        let sides = pot
            .extra
            .and_then(|d| std::sync::Arc::unwrap_or_clone(d).pot_decorations)
            .expect("pot decorations");
        assert_eq!(sides[3], template, "an intact pot keeps the sherd as saved");
    }
}
