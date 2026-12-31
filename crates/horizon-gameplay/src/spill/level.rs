//! Level-side block-drop and `BlockEntity.preRemoveSideEffects` logic.
use super::pending::{
    BlockDrops, BlockItemDrop, DropState, Pending, Spawn, UsedDrops, pop_position,
    prepare_item_random, saved_entity,
};
use horizon_client::{
    containers::{BlockEntity, ModBlockEntity},
    furnace::FurnaceCooking,
    item_data,
    items::{BlockLootRoll, ItemStack, Items},
    save,
    world::World,
};
use horizon_core::{nbt::Tag, position::BlockPos, provenance::StackId, random::RandomSource};
use horizon_items::blocks::BlockFacts;
use horizon_world::{
    level::{
        Behaviours, LevelEvent,
        removal::{self, PreRemove},
    },
    loot::LootPlace,
    registry::{BlockRegistry, BlockStateId},
};
use mod_api::EntityRef;
use std::sync::Arc;

/// Host surface required by block-drop and block-entity removal side effects.
pub trait SpillLevel {
    fn world(&self) -> &World;
    fn world_mut(&mut self) -> &mut World;
    fn items(&self) -> &Items;
    fn facts(&self) -> &BlockFacts;
    fn registry(&self) -> &BlockRegistry;
    fn behaviours(&self) -> &Behaviours;
    fn recipes(&self) -> &horizon_client::crafting::Recipes;
    fn block_drops_rule(&self) -> bool;
    fn pending_mut(&mut self) -> &mut Pending;
    fn push_spawn(&mut self, spawn: Spawn);
    fn spawns_len(&self) -> usize;
    fn push_used_drops(&mut self, used: UsedDrops);
    fn push_orb(&mut self, at: [f64; 3], value: u32, merge_id: i32);
    fn push_removed_entity(&mut self, pos: [i32; 3], entity: BlockEntity);
    fn push_provenance_removed(&mut self, pos: [i32; 3], id: StackId, item: Arc<str>);
    fn push_event(&mut self, event: LevelEvent);
    fn block_loot_place(&self, pos: BlockPos, state: BlockStateId) -> LootPlace;
    fn interact_loot(&mut self, table: &'static str, state: BlockStateId) -> Vec<ItemStack>;
    fn unpack_block_loot(&mut self, key: (i32, i32, i32));
    fn drop_tool_for(&self, key: (i32, i32, i32)) -> (bool, Option<ItemStack>);
    fn try_push_drop_into(&mut self, stack: ItemStack) -> Option<ItemStack>;
    fn attach_pending_to(&mut self, pos: [i32; 3], stack: &mut ItemStack);
    fn attach_and_split_pending(&mut self, pos: [i32; 3], stacks: Vec<ItemStack>)
    -> Vec<ItemStack>;
    fn record_pending_from(&mut self, pos: [i32; 3], entity: &BlockEntity, block: &str);
    fn dynamic_pending(&self, pos: [i32; 3]) -> Vec<ItemStack>;
    fn drop_breaker_matches(&self, pos: BlockPos) -> bool;
    fn drop_entity_at(&self, pos: BlockPos) -> Option<EntityRef>;
    fn roll_block_loot(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        entity: Option<EntityRef>,
        roll: BlockLootRoll<'_>,
    ) -> Vec<ItemStack>;
    fn part_break_experience(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        breaker: Option<u128>,
        tool: Option<&ItemStack>,
    ) -> Option<u32>;
    fn block_drops_ready(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        breaker: Option<u128>,
        tool: Option<&ItemStack>,
        dropped: BlockDrops,
    ) -> BlockDrops;
    fn remove_gateway(&mut self, pos: [i32; 3]);
    fn remove_hopper(&mut self, pos: (i32, i32, i32));
    fn api_pre_remove_side_effects(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        entity: &ModBlockEntity,
        drops: &mut Vec<ItemStack>,
    );
    fn jukebox_is_in_playlist_mode(&self, pos: BlockPos) -> bool;
    fn unpack_decorated_pot_tag(&mut self, pos: BlockPos, tag: &mut Tag) -> Option<ItemStack>;
    fn pop_resource(&mut self, pos: [i32; 3], stack: ItemStack);
    fn block_dropped(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        breaker: Option<u128>,
        tool: Option<&ItemStack>,
        stacks: Vec<ItemStack>,
        exp_to_drop: Option<u32>,
    ) -> BlockDrops;
    fn block_drop_item(&mut self, at: [i32; 3], stack: ItemStack) -> BlockItemDrop;
    fn award_orbs(&mut self, at: [f64; 3], amount: u32);
    fn jukebox_stopped(&mut self, pos: BlockPos, state: BlockStateId);
    fn remove_saved_entity(&mut self, pos: BlockPos, old: BlockStateId, side_effects: bool)
    -> bool;
    fn drop_item_stack(&mut self, pos: BlockPos, stack: Option<ItemStack>);
}

pub fn pop_resource<L: SpillLevel + ?Sized>(level: &mut L, pos: [i32; 3], mut stack: ItemStack) {
    level.attach_pending_to(pos, &mut stack);
    let at = pop_position(&mut level.world_mut().random, pos);
    // `Block.popResource` draws its three offsets, then its private overload reads
    // `GameRules.BLOCK_DROPS` and pops nothing while it is off: the level random advances either way.
    if level.block_drops_rule() {
        level.push_spawn(Spawn {
            mint_at: Some(pos),
            random: None,
            stack,
            pos: at,
            motion: None,
            delay: 10,
        });
    }
}

/// `Block.popResource(level, pos, new ItemStack(block))`.
pub fn pop_block_item<L: SpillLevel + ?Sized>(level: &mut L, pos: BlockPos, state: BlockStateId) {
    let item = level.facts().get(state).item.clone();
    if &*item != "minecraft:air" {
        level.pop_resource([pos.x, pos.y, pos.z], ItemStack::new(&item, 1));
    }
}

/// An item `atLowerCornerWithOffset(pos, 0.5, 1.01, 0.5).offsetRandomXZ(random, 0.7)`
/// with the default pickup delay (`ComposterBlock.extractProduce`).
pub fn pop_above<L: SpillLevel + ?Sized>(level: &mut L, pos: BlockPos, item: Arc<str>) {
    let at = removal::pop_above_position(&mut level.world_mut().random, pos);
    level.push_spawn(Spawn {
        mint_at: None,
        random: None,
        stack: ItemStack::new(&item, 1),
        pos: at,
        motion: None,
        delay: 10,
    });
}

/// `Block.dropFromBlockInteractLootTable` with `Block.popResource` of every stack.
pub fn drop_interact_loot<L: SpillLevel + ?Sized>(
    level: &mut L,
    pos: BlockPos,
    state: BlockStateId,
    table: &'static str,
) {
    let place = level.block_loot_place(pos, state);
    let drops =
        horizon_world::loot::with_native_loot_place(place, || level.interact_loot(table, state));
    let start = level.spawns_len();
    for stack in drops {
        if &*stack.item != "minecraft:air" && stack.count > 0 {
            level.pop_resource([pos.x, pos.y, pos.z], stack);
        }
    }
    let end = level.spawns_len();
    level.push_used_drops(UsedDrops {
        start,
        end,
        pos: [pos.x, pos.y, pos.z],
        state,
        table,
    });
}

/// `Block.dropResources(state, level, pos, blockEntity)`.
pub fn drop_resources_now<L: SpillLevel + ?Sized>(
    level: &mut L,
    pos: BlockPos,
    state: BlockStateId,
) {
    let key = (pos.x, pos.y, pos.z);
    let at = [pos.x, pos.y, pos.z];
    level.unpack_block_loot(key);
    if let Some(entity) = level.world().block_entities.get(&key).cloned() {
        let block = level.facts().get(state).name.clone();
        level.record_pending_from(at, &entity, &block);
    } else if let Some(tag) = saved_entity(level.world(), at) {
        level.pending_mut().record_saved(at, &tag);
    }
    let dynamic = level.dynamic_pending(at);
    let (machine, tool) = level.drop_tool_for(key);
    let roll = BlockLootRoll {
        held: tool.as_ref(),
        dynamic: &dynamic,
        breaker: level.drop_breaker_matches(pos),
        ..Default::default()
    };
    let entity = level.drop_entity_at(pos);
    let place = level.block_loot_place(pos, state);
    let drops = horizon_world::loot::with_native_loot_place(place, || {
        level.roll_block_loot(pos, state, entity, roll)
    });
    let dropped = level.block_dropped(pos, state, None, tool.as_ref(), drops, None);
    for mut item in dropped.items {
        if machine {
            match level.try_push_drop_into(item.stack) {
                Some(stack) => item.stack = stack,
                None => continue,
            }
        }
        let random = item.random_with_state();
        level.push_spawn(Spawn {
            mint_at: Some(at),
            random,
            stack: item.stack,
            pos: item.position,
            motion: Some(item.velocity),
            delay: item.pickup_delay,
        });
    }
    level.pending_mut().clear(at);
    if dropped.experience > 0 {
        let centre = [
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        ];
        level.award_orbs(centre, dropped.experience);
    }
}

/// `Block.getDrops(state, level, pos, blockEntity, entity, tool)` for the block still standing.
pub fn block_drops_of<L: SpillLevel + ?Sized>(
    level: &mut L,
    pos: BlockPos,
    state: BlockStateId,
    tool: Option<&ItemStack>,
    entity: Option<EntityRef>,
) -> Vec<ItemStack> {
    let key = (pos.x, pos.y, pos.z);
    let at = [pos.x, pos.y, pos.z];
    let mut copied = Pending::default();
    if let Some(block_entity) = level.world().block_entities.get(&key) {
        let name = level.world().block_name(key).cloned();
        copied.record(
            at,
            block_entity,
            &level.facts().get(state).name,
            name,
            level.world().block_lock(key),
            level.world().pending_loot(key),
        );
    } else if let Some(tag) = saved_entity(level.world(), at) {
        copied.record_saved(at, &tag);
    }
    let dynamic = copied.dynamic(at, &level.items().component_defaults);
    let roll = BlockLootRoll {
        held: tool,
        dynamic: &dynamic,
        breaker: entity.is_some(),
        ..Default::default()
    };
    let place = level.block_loot_place(pos, state);
    let mut drops = horizon_world::loot::with_native_loot_place(place, || {
        level.roll_block_loot(pos, state, entity, roll)
    });
    drops.retain(|stack| &*stack.item != "minecraft:air" && stack.count > 0);
    copied.attach_and_split(level.items(), at, drops)
}

/// What `Block.dropResources` does with the loot it rolled for the block `state` at `pos`.
pub fn block_dropped<L: SpillLevel + ?Sized>(
    level: &mut L,
    pos: BlockPos,
    state: BlockStateId,
    breaker: Option<u128>,
    tool: Option<&ItemStack>,
    stacks: Vec<ItemStack>,
    exp_to_drop: Option<u32>,
) -> BlockDrops {
    let at = [pos.x, pos.y, pos.z];
    let stacks = stacks
        .into_iter()
        .filter(|stack| &*stack.item != "minecraft:air" && stack.count > 0)
        .collect();
    let name = level.facts().get(state).name.clone();
    let mut stacks = level.attach_and_split_pending(at, stacks);
    stacks.extend(level.pending_mut().take_leftover(at, &name));
    let items = stacks
        .into_iter()
        .map(|stack| level.block_drop_item(at, stack))
        .collect();
    let kind = level.facts().experience(&name);
    let spawner = kind == Some(removal::BreakExperience::Spawner);
    let silk = tool.is_some_and(|tool| tool.enchantment_level("minecraft:silk_touch") > 0);
    let experience = exp_to_drop
        .or_else(|| level.part_break_experience(pos, state, breaker, tool))
        .unwrap_or_else(|| {
            removal::break_experience(&mut level.world_mut().random, kind)
                .filter(|_| !silk || spawner)
                .unwrap_or(0)
        });
    let experience = if exp_to_drop.is_none() && silk && !spawner {
        0
    } else {
        experience
    };
    level.block_drops_ready(
        pos,
        state,
        breaker,
        tool,
        BlockDrops {
            items,
            experience,
            canceled: false,
        },
    )
}

/// Build an item entity drop after vanilla has finished merging stacks.
pub fn block_drop_item<L: SpillLevel + ?Sized>(
    level: &mut L,
    at: [i32; 3],
    stack: ItemStack,
) -> BlockItemDrop {
    let position = pop_position(&mut level.world_mut().random, at);
    let random = prepare_item_random(None);
    BlockItemDrop {
        random: Some(random),
        stack,
        position,
        velocity: random.velocity,
        pickup_delay: 10,
        state: DropState::default(),
    }
}

/// `ExperienceOrb.award`: orbs of the largest sizes, each drawing a merge id from level random.
pub fn award_orbs<L: SpillLevel + ?Sized>(level: &mut L, at: [f64; 3], mut amount: u32) {
    while amount > 0 {
        let value = removal::orb_value(amount);
        amount -= value;
        let merge_id = level.world_mut().random.next_int_bound(40).unwrap_or(0);
        level.push_orb(at, value, merge_id);
    }
}

/// `BlockEntity.preRemoveSideEffects` and `removeBlockEntity` for the block entity of `old` at `pos`.
pub fn remove_entity<L: SpillLevel + ?Sized>(
    level: &mut L,
    pos: BlockPos,
    old: BlockStateId,
    side_effects: bool,
) -> u8 {
    let key = (pos.x, pos.y, pos.z);
    level.unpack_block_loot(key);
    if &*level.facts().get(old).name == "minecraft:end_gateway" {
        level.remove_gateway([pos.x, pos.y, pos.z]);
    }
    if level.remove_saved_entity(pos, old, side_effects) {
        let stored = level.world().block_entities.stored(key);
        level.remove_hopper(stored);
        return 0;
    }
    if matches!(
        level.world().block_entities.get(&key),
        Some(BlockEntity::Sculk(_) | BlockEntity::CreakingHeart(_))
    ) {
        return 0;
    }
    let mut part_drops = Vec::new();
    if side_effects
        && matches!(
            level.world().block_entities.get(&key),
            Some(BlockEntity::Mod(m)) if !m.id().is_empty()
        )
        && let Some((lease, BlockEntity::Mod(entity))) = level.world_mut().block_entities.take(&key)
    {
        level.api_pre_remove_side_effects(pos, old, &entity, &mut part_drops);
        level
            .world_mut()
            .block_entities
            .put(lease, BlockEntity::Mod(entity));
    }
    let entity = level.world_mut().block_entities.remove(&key);
    let stored = level.world().block_entities.stored(key);
    level.remove_hopper(stored);
    level.world_mut().set_block_name(key, None);
    let id = level.world_mut().take_block_entity_source_stack_id(key);
    if id.is_tracked() {
        let item = level.facts().get(old).item.clone();
        let at = [pos.x, pos.y, pos.z];
        level.push_provenance_removed(at, id, item);
        if side_effects && level.drop_breaker_matches(pos) {
            level.pending_mut().shulker_ids.insert(at, id);
        }
    }
    let name = level.facts().get(old).name.clone();
    let kind = match &entity {
        Some(BlockEntity::Mod(m))
            if !m.items.is_empty()
                && level.world().block_entities.mod_container(old.0).is_some()
                && !mod_api::__private::parts_installation::block_container_keeps_contents(
                    &name,
                ) =>
        {
            PreRemove::Contents {
                slots: m.items.len(),
                furnace: false,
            }
        }
        _ => removal::pre_remove(level.behaviours(), old),
    };
    let mut neighbour_updates = 0;
    if side_effects {
        match kind {
            PreRemove::Contents { slots, furnace } => {
                let items = entity.as_ref().map_or(&[][..], BlockEntity::slots);
                for slot in 0..slots {
                    let stack = items.get(slot).cloned().flatten();
                    level.drop_item_stack(pos, stack);
                }
                if furnace && let Some(BlockEntity::Furnace(f)) = &entity {
                    let at = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    let xp_rows: Vec<(u32, f32)> = f
                        .recipe_experience(level.recipes())
                        .into_iter()
                        .map(|(_, count, experience)| (count, experience))
                        .collect();
                    for (count, experience) in xp_rows {
                        let xp = horizon_client::containers::create_experience(
                            count,
                            experience,
                            &mut level.world_mut().random,
                        );
                        level.award_orbs(at, xp);
                    }
                }
            }
            PreRemove::Campfire => {
                let items = match &entity {
                    Some(BlockEntity::Campfire(c)) => c.items.clone(),
                    _ => Default::default(),
                };
                for stack in items {
                    level.drop_item_stack(pos, stack);
                }
            }
            PreRemove::Jukebox => {
                if let Some(BlockEntity::Jukebox(j)) = &entity
                    && let Some(record) = j.record().cloned()
                {
                    if j.playing {
                        level.jukebox_stopped(pos, old);
                        neighbour_updates += 1;
                    }
                    let playlist = level.jukebox_is_in_playlist_mode(pos);
                    let at =
                        removal::jukebox_pop_position(&mut level.world_mut().random, pos, playlist);
                    level.push_spawn(Spawn {
                        mint_at: None,
                        random: None,
                        stack: record,
                        pos: at,
                        motion: None,
                        delay: 10,
                    });
                    neighbour_updates += 1;
                }
            }
            PreRemove::Lectern => {
                let (has_book, step) = {
                    let props = level.registry().state(old).map(|s| &s.properties);
                    let has_book = props
                        .and_then(|p| p.get("has_book"))
                        .is_some_and(|v| v == "true");
                    let step = match props.and_then(|p| p.get("facing")).map(String::as_str) {
                        Some("north") => [0, -1],
                        Some("south") => [0, 1],
                        Some("west") => [-1, 0],
                        _ => [1, 0],
                    };
                    (has_book, step)
                };
                if has_book
                    && let Some(BlockEntity::Lectern(l)) = &entity
                    && let Some(book) = l.book.clone()
                {
                    level.push_spawn(Spawn {
                        mint_at: None,
                        random: None,
                        stack: book,
                        pos: removal::lectern_book_position(pos, step),
                        motion: None,
                        delay: 10,
                    });
                }
            }
            PreRemove::ShulkerBox
            | PreRemove::SculkShrieker
            | PreRemove::CreakingHeart
            | PreRemove::Beacon
            | PreRemove::Nothing => {}
        }
        for stack in part_drops {
            level.drop_item_stack(pos, Some(stack));
        }
    }
    match kind {
        PreRemove::Jukebox => level.jukebox_stopped(pos, old),
        PreRemove::Beacon => level.push_event(LevelEvent::Sound {
            pos,
            sound: "minecraft:block.beacon.deactivate".into(),
            volume: 1.0,
            pitch: 1.0,
        }),
        _ => {}
    }
    if let Some(entity) = entity {
        level.push_removed_entity([pos.x, pos.y, pos.z], entity);
    }
    neighbour_updates
}

/// The jukebox's `JUKEBOX_STOP_PLAY` game event and level event 1011.
pub fn jukebox_stopped<L: SpillLevel + ?Sized>(level: &mut L, pos: BlockPos, state: BlockStateId) {
    level.push_event(LevelEvent::GameEvent {
        pos,
        event: "minecraft:jukebox_stop_play",
        state: Some(state),
        sourceless: true,
    });
    level.push_event(LevelEvent::LevelEvent {
        id: 1011,
        pos,
        data: 0,
        source: None,
    });
}

/// A block entity Horizon keeps as it was loaded (campfires, decorated pots, bookshelves, shelves).
pub fn remove_saved_entity<L: SpillLevel + ?Sized>(
    level: &mut L,
    pos: BlockPos,
    old: BlockStateId,
    side_effects: bool,
) -> bool {
    let chunk_key = (pos.x >> 4, pos.z >> 4);
    let at = |t: &Tag| {
        let int = |k: &str| match t.get(k) {
            Some(Tag::Int(v)) => Some(*v),
            _ => None,
        };
        int("x") == Some(pos.x) && int("y") == Some(pos.y) && int("z") == Some(pos.z)
    };
    let Some(index) = level
        .world()
        .chunks
        .get(&chunk_key)
        .and_then(|chunk| chunk.saved.as_ref())
        .and_then(|saved| saved.block_entities.iter().position(at))
    else {
        return false;
    };
    let Some(mut tag) = level
        .world_mut()
        .chunks
        .mutate_chunk(chunk_key, |chunk| {
            let chunk = Arc::make_mut(chunk);
            let saved = chunk.saved.as_mut()?;
            Some(Arc::make_mut(saved).block_entities.remove(index))
        })
        .flatten()
    else {
        return false;
    };
    if !side_effects {
        return true;
    }
    let name = level.facts().get(old).name.clone();
    let mut items = match removal::pre_remove(level.behaviours(), old) {
        PreRemove::Contents { slots, .. } if &*name == "minecraft:decorated_pot" => {
            let item = level.unpack_decorated_pot_tag(pos, &mut tag);
            let mut items = vec![None; slots];
            items[0] = item;
            items
        }
        PreRemove::Contents { slots, .. } => save::decode_items(tag.get("Items"), slots),
        PreRemove::Campfire => save::decode_items(tag.get("Items"), 4),
        _ => return true,
    };
    item_data::clean_stacks(
        items.iter_mut().flatten(),
        &level.items().component_defaults,
    );
    for stack in items {
        level.drop_item_stack(pos, stack);
    }
    true
}

/// `Containers.dropContents` for a mod block entity that left the world during its own tick.
pub fn drop_lost_contents<L: SpillLevel + ?Sized>(
    level: &mut L,
    pos: BlockPos,
    items: Vec<Option<ItemStack>>,
) {
    for stack in items {
        level.drop_item_stack(pos, stack);
    }
}

/// `Containers.dropItemStack` of one slot (an empty one still draws its spot).
pub fn drop_item_stack<L: SpillLevel + ?Sized>(
    level: &mut L,
    pos: BlockPos,
    stack: Option<ItemStack>,
) {
    let count = stack.as_ref().map_or(0, |s| s.count);
    for piece in removal::drop_item_stack(&mut level.world_mut().random, pos, count) {
        let Some(stack) = &stack else { break };
        level.push_spawn(Spawn {
            mint_at: None,
            random: None,
            stack: ItemStack {
                count: piece.count,
                ..stack.clone()
            },
            pos: piece.pos,
            motion: Some(piece.motion),
            delay: 0,
        });
    }
}
