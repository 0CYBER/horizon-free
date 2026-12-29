//! First-access loot shared by blocks and chest vehicles.
use super::Game;
use horizon_client::{containers::BlockEntity, save::PendingContainerLoot};
use horizon_core::{
    nbt::Tag,
    random::{LegacyRandom, RandomSource},
};

#[derive(Clone, Copy)]
pub(super) enum LootTarget {
    Block((i32, i32, i32)),
    Cart(u32),
    Boat(u32),
}
impl Game<'_> {
    pub(in crate::game) fn mod_container_slots_at(&self, key: (i32, i32, i32)) -> Option<usize> {
        let state = self.world.block(key.0, key.1, key.2);
        if let Some(c) = self.world.block_entities.mod_container(state.0) {
            return (c.slots > 0).then_some(c.slots);
        }
        let name = &self.res.facts().get(state).name;
        horizon_client::save::mod_container_slots(name)
    }
    /// Install a command's table without rolling. Raw NBT reads keep it pending.
    pub(in crate::game) fn take_loot_table(
        &mut self,
        key: (i32, i32, i32),
        tag: &Tag,
        entity: &mut BlockEntity,
    ) -> bool {
        let randomizable = match entity {
            BlockEntity::Chest(_) => true,
            BlockEntity::Mod(m) if !m.id().is_empty() => self.mod_container_slots_at(key).is_some(),
            _ => false,
        };
        let pending = randomizable
            .then(|| PendingContainerLoot::from_tag(tag))
            .flatten();
        if randomizable && let BlockEntity::Mod(m) = entity {
            PendingContainerLoot::clear_tags(&mut m.nbt);
        }
        let mut changed = false;
        let key = self.world.block_entities.stored(key);
        self.world.with_chunk_extras(key, |extras| {
            changed = extras.pending_loot.get(&key) != pending.as_ref();
            extras.pending_loot.remove(&key);
            extras.pending_loot.extend(pending.map(|p| (key, p)));
        });
        changed
    }
    /// Raw NBT inspection overlays metadata without unpacking the inventory.
    pub(in crate::game) fn write_pending_loot(
        world: &horizon_client::world::World,
        key: (i32, i32, i32),
        block: &str,
        tag: &mut Tag,
    ) {
        // Pending loot is kept at the stored position (`take_loot_table`).
        let key = world.block_entities.stored(key);
        let randomizable = world.block_entities.get(&key).is_some_and(|e| {
            horizon_client::save::randomizable_container(e, block)
                || (matches!(e, BlockEntity::Mod(m) if !m.id().is_empty())
                    && world
                        .block_entities
                        .mod_container(world.block(key.0, key.1, key.2).0)
                        .is_some_and(|c| c.slots > 0))
        });
        if !randomizable {
            return;
        }
        if let Tag::Compound(map) = tag {
            PendingContainerLoot::clear_tags(map);
            if let Some(pending) = world
                .chunks
                .get(&(key.0 >> 4, key.2 >> 4))
                .and_then(|c| c.saved.as_ref())
                .and_then(|s| s.pending_loot.get(&key))
            {
                let holds_items = (world.block_entities.get(&key))
                    .is_some_and(|e| e.slots().iter().any(Option::is_some));
                if holds_items {
                    pending.write_beside_items(map);
                } else {
                    pending.write_tags(map);
                }
            }
        }
    }
    pub(super) fn loot_inventory_item(
        &mut self,
        key: (i32, i32, i32),
        index: usize,
    ) -> Option<horizon_client::items::ItemStack> {
        self.unpack_loot(LootTarget::Block(key), None);
        self.world
            .block_entities
            .get(&key)?
            .slots()
            .get(index)?
            .clone()
    }
    /// A hopper cart's tick owns its metadata while its resident row is lent out.
    /// Publish only a pending inventory for this access, then recover the result.
    pub(super) fn unpack_ticked_cart_loot(
        &mut self,
        cart: &mut super::minecarts::Minecart,
    ) -> bool {
        if cart.loot.is_none() {
            return true;
        }
        let Some(i) = self
            .carts
            .iter()
            .position(|c| c.id == cart.id && c.join == cart.join)
        else {
            return false;
        };
        self.carts.update(i, |owner| {
            owner.loot = cart.loot.take();
            owner.items.clone_from(&cart.items);
            owner.position = cart.position;
        });
        self.unpack_loot(LootTarget::Cart(cart.id), None);
        let Some(i) = self
            .carts
            .iter()
            .position(|c| c.id == cart.id && c.join == cart.join)
        else {
            return false;
        };
        self.carts.update(i, |owner| {
            cart.loot = owner.loot.take();
            cart.items.clone_from(&owner.items);
        });
        true
    }
    /// The player `self.player` breaks as: the acting guest while their
    /// turn runs, else the host serving this game. None when no player is
    /// acting, so a bystander break keeps the playerless roll.
    pub(super) fn breaking_player(&mut self) -> Option<mod_api::PlayerRef> {
        self.player.as_ref()?;
        if let Some(player) = self.native_acting_player() {
            return Some(player);
        }
        let id = self.native_acting_id();
        self.player(id)
    }
    /// `ContainerEntity.unpackChestVehicleLootTable` for carts and boats, shared
    /// with block containers. Only player access supplies luck, the opener and
    /// the loot criterion. Consume metadata before callbacks to prevent a second roll.
    pub(super) fn unpack_loot(&mut self, target: LootTarget, player: Option<mod_api::PlayerRef>) {
        if let LootTarget::Block(key) = target {
            let stored = self.world.block_entities.stored(key);
            if !self
                .world
                .chunks
                .get(&(stored.0 >> 4, stored.2 >> 4))
                .and_then(|c| c.saved.as_ref())
                .is_some_and(|s| s.pending_loot.contains_key(&stored))
            {
                return;
            }
        }
        // Without loot data nothing can roll: the metadata stays for a later access.
        let Some(loot) = self.server_loot.get() else {
            return;
        };
        // A table that is not loaded yet must not consume the pending entry:
        // the roll cannot start, so a later retry may still succeed.
        let pending = match target {
            LootTarget::Block(key) => self.world.block_entity_extras(key).pending_loot,
            LootTarget::Cart(id) => {
                (self.carts.iter().find(|c| c.id == id)).and_then(|cart| cart.loot.clone())
            }
            LootTarget::Boat(id) => {
                (self.persist.raw.get(&id)).and_then(PendingContainerLoot::from_tag)
            }
        };
        if pending.is_some_and(|pending| !loot.has_table(&pending.table_id())) {
            return;
        }
        let (pending, pos, vehicle_join) = match target {
            LootTarget::Block(key) => {
                let Some(pending) = take_block_pending(&mut self.world, key) else {
                    return;
                };
                (pending, key, None)
            }
            LootTarget::Cart(id) => {
                let Some(i) = self.carts.iter().position(|c| c.id == id) else {
                    return;
                };
                let Some(pending) = self.carts.update(i, |c| c.loot.take()) else {
                    return;
                };
                self.store_cart_items((i32::MAX - 15, super::minecarts::CART_KEY_Y, id as i32));
                let c = &self.carts[i];
                (
                    pending,
                    (
                        c.position.x.floor() as i32,
                        c.position.y.floor() as i32,
                        c.position.z.floor() as i32,
                    ),
                    Some(c.join),
                )
            }
            LootTarget::Boat(id) => {
                let Some(i) = self.boats.iter().position(|b| b.id == id) else {
                    return;
                };
                let Some(pending) = self
                    .persist
                    .raw
                    .get(&id)
                    .and_then(PendingContainerLoot::from_tag)
                else {
                    return;
                };
                if let Some(Tag::Compound(map)) = self.persist.raw.get_mut(&id) {
                    PendingContainerLoot::clear_tags(map);
                }
                self.store_cart_items((i32::MAX - 15, super::minecarts::CART_KEY_Y, id as i32));
                let b = &self.boats[i];
                (
                    pending,
                    (
                        b.position.x.floor() as i32,
                        b.position.y.floor() as i32,
                        b.position.z.floor() as i32,
                    ),
                    Some(b.join),
                )
            }
        };
        let table = pending.table_id();
        if player.is_some() {
            self.trigger_loot_table(&table);
        }
        let biome = self
            .biome_name_at(super::Vec3::new(pos.0 as f64, pos.1 as f64, pos.2 as f64))
            .unwrap_or_default();
        let entity = player.map(|_| self.killer_loot_entity(None));
        let luck = if player.is_some() {
            self.player
                .as_mut()
                .and_then(|p| p.attribute("minecraft:luck").ok())
                .unwrap_or(0.0) as f32
        } else {
            0.0
        };
        let origin = match target {
            LootTarget::Block(_) => [pos.0 as f64 + 0.5, pos.1 as f64 + 0.5, pos.2 as f64 + 0.5],
            LootTarget::Cart(id) => {
                // Advancement rewards can remove a vehicle before the fill.
                let Some(cart) = self
                    .carts
                    .iter()
                    .find(|c| c.id == id && Some(c.join) == vehicle_join)
                else {
                    return;
                };
                if player.is_some() && self.target_removed(&super::commands::Target::Cart(id)) {
                    return;
                }
                let p = cart.position;
                [p.x, p.y, p.z]
            }
            LootTarget::Boat(id) => {
                let Some(boat) = self
                    .boats
                    .iter()
                    .find(|b| b.id == id && Some(b.join) == vehicle_join)
                else {
                    return;
                };
                if player.is_some() && self.target_removed(&super::commands::Target::Boat(id)) {
                    return;
                }
                let p = boat.position;
                [p.x, p.y, p.z]
            }
        };
        // Vanilla's CHEST set: ORIGIN always (the block's centre, the
        // vehicle's position), and what its `location_check`s read there.
        let block_entity = match target {
            LootTarget::Block(key) => self.world.block_entities.get(&key).map(|entity| {
                let state = self.world.block(key.0, key.1, key.2);
                let name = self.res.facts().get(state).name.to_string();
                crate::save::full_block_entity_data(key, entity, &name, None, None, None)
            }),
            _ => None,
        };
        let place = self.loot_place_at(origin, block_entity);
        let context = horizon_world::loot::ContainerLootContext {
            biome: Some(&biome),
            luck,
            entity: entity.as_ref(),
            place: Some(&place),
        };
        let Some(mut slots) = (match target {
            LootTarget::Block(key) => {
                let mod_slots = self.mod_container_slots_at(key);
                self.world
                    .block_entities
                    .get(&key)
                    .map(|e| loot_slots(e, mod_slots))
            }
            LootTarget::Cart(id) => self
                .carts
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.items.clone()),
            LootTarget::Boat(id) => self
                .boats
                .iter()
                .find(|b| b.id == id)
                .map(|b| b.items.clone()),
        }) else {
            return;
        };
        let mut random = self.world.random.clone();
        let mut sequences = std::mem::take(&mut self.rand_sequences);
        fill_with_random(
            &pending,
            &mut slots,
            &loot,
            &mut random,
            &mut sequences,
            self.level.seed,
            context,
            |items| self.container_fill_hook(&table, target, origin, player, items),
        );
        self.world.random = random;
        self.rand_sequences = sequences;
        if let Some(mint) = super::provenance_mint::MintHost::new(self.lan.as_ref(), self.dim) {
            let actor = self.provenance_player_actor(player.map(|player| player.uuid()));
            mint.loot_slots(world_items!(self), &mut slots, actor, [pos.0, pos.1, pos.2]);
        }
        match target {
            LootTarget::Block(key) => {
                if let Some(e) = self.world.block_entities.get_mut(&key) {
                    store_loot_slots(e, slots);
                }
            }
            LootTarget::Cart(id) => {
                if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                    self.carts.update(i, |c| c.items = slots);
                }
            }
            LootTarget::Boat(id) => {
                if let Some(i) = self.boats.iter().position(|b| b.id == id) {
                    self.boats.update(i, |b| b.items = slots);
                }
            }
        }
        let id = match target {
            LootTarget::Cart(id) | LootTarget::Boat(id) => Some(id),
            _ => None,
        };
        if let Some(id) = id {
            let items = match target {
                LootTarget::Cart(_) => self
                    .carts
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| c.items.clone()),
                _ => self
                    .boats
                    .iter()
                    .find(|b| b.id == id)
                    .map(|b| b.items.clone()),
            };
            if let (Some(items), Some(BlockEntity::Chest(open))) = (
                items,
                self.world.block_entities.get_mut(&(
                    i32::MAX - 15,
                    super::minecarts::CART_KEY_Y,
                    id as i32,
                )),
            ) {
                *open = items;
            }
        }
    }
}

// Mod inventories can have saved slots beyond the current declaration. Never
// expose them to the fill or overwrite them when committing the result.
fn loot_slots(
    entity: &BlockEntity,
    declared: Option<usize>,
) -> Vec<Option<horizon_client::items::ItemStack>> {
    let saved = entity.slots();
    if matches!(entity, BlockEntity::Mod(_))
        && let Some(n) = declared
    {
        let mut slots = Vec::with_capacity(n);
        slots.extend_from_slice(&saved[..saved.len().min(n)]);
        slots.resize(n, None);
        return slots;
    }
    saved.to_vec()
}

fn store_loot_slots(
    entity: &mut BlockEntity,
    mut slots: Vec<Option<horizon_client::items::ItemStack>>,
) {
    if let BlockEntity::Mod(m) = entity
        && m.items.len() <= slots.len()
    {
        m.items = slots;
        return;
    }
    entity.slots_mut()[..slots.len()].swap_with_slice(&mut slots);
}

/// Consume the sole block-owned marker before any callback or inventory mutation.
pub(super) fn take_block_pending(
    world: &mut horizon_client::world::World,
    key: (i32, i32, i32),
) -> Option<PendingContainerLoot> {
    // Pending loot is kept at the stored position: a chest opened at any alias rolls it once.
    let key = world.block_entities.stored(key);
    if !world.block_entities.contains_key(&key)
        || !world
            .chunks
            .get(&(key.0 >> 4, key.2 >> 4))
            .and_then(|c| c.saved.as_ref())
            .is_some_and(|s| s.pending_loot.contains_key(&key))
    {
        return None;
    }
    let mut pending = None;
    world.with_chunk_extras(key, |extras| pending = extras.pending_loot.remove(&key));
    world.mark_dirty((key.0 >> 4, key.2 >> 4));
    pending
}

/// Vanilla LootContext.Builder: explicit seed, named sequence, then level random.
fn fill_with_random(
    pending: &PendingContainerLoot,
    slots: &mut [Option<horizon_client::items::ItemStack>],
    loot: &horizon_world::loot::LootData,
    level_random: &mut LegacyRandom,
    sequences: &mut horizon_client::random_sequences::RandomSequences,
    world_seed: i64,
    context: horizon_world::loot::ContainerLootContext<'_>,
    mut hook: impl FnMut(&mut Vec<horizon_world::loot::LootStack>),
) {
    if let Some(seed) = pending.seed_value().filter(|seed| *seed != 0) {
        unpack_slots(
            pending,
            slots,
            loot,
            &mut LegacyRandom::new(seed),
            context,
            &mut hook,
        );
    } else if let Some(id) = loot.random_sequence(&pending.table_id()) {
        unpack_slots(
            pending,
            slots,
            loot,
            sequences.get(id, world_seed),
            context,
            &mut hook,
        );
    } else {
        unpack_slots(pending, slots, loot, level_random, context, &mut hook);
    }
}

/// The single roll/placement implementation used by Game and its mutable level adapter.
fn unpack_slots<R: RandomSource + Clone>(
    pending: &PendingContainerLoot,
    slots: &mut [Option<horizon_client::items::ItemStack>],
    loot: &horizon_world::loot::LootData,
    random: &mut R,
    context: horizon_world::loot::ContainerLootContext<'_>,
    mut hook: impl FnMut(&mut Vec<horizon_world::loot::LootStack>),
) {
    // `LootTable.fill` (`getAvailableSlots`): what the player's advancement rewards added, or
    // was put in while the table was missing, keeps its slot, and the roll fills the free ones.
    let Some(mut items) = loot.roll_container_with(&pending.table_id(), random, context) else {
        return;
    };
    hook(&mut items);
    let mut placed = vec![None; slots.len()];
    let free = slots
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.is_none().then_some(i))
        .collect();
    loot.place_container_loot(items, &mut placed, free, random);
    for (slot, stack) in slots.iter_mut().zip(placed) {
        if let Some(stack) = stack {
            *slot = Some(horizon_client::structure_blocks::loot_item_with_components(
                &stack,
            ));
        }
    }
}

impl super::GameLevel<'_> {
    /// The roll's place for a null-player unpack through this level: vanilla's
    /// `LootParams.Builder(level)` reads the block, light, fluid and level
    /// facts at `ORIGIN` for its `location_check`s, so capture them here as
    /// `Game::loot_place_at` does for a player's open. Structures and the
    /// smokey fact stay uncaptured: this level carries neither.
    /// `at_state` is the state of a block whose own loot rolls, as it may be
    /// gone from the level by then.
    pub(super) fn unpack_place(
        &self,
        origin: [f64; 3],
        at: (i32, i32, i32),
        at_state: Option<horizon_world::registry::BlockStateId>,
        biome: Option<String>,
        block_entity: Option<Tag>,
    ) -> horizon_world::loot::LootPlace {
        let loaded = self.world.is_loaded_at(at.0, at.1, at.2);
        let state = at_state.or_else(|| loaded.then(|| self.world.block(at.0, at.1, at.2)));
        let fluid = state.map(|state| match self.facts.get(state).fluid {
            crate::blocks::Fluid::Water => "minecraft:water".to_owned(),
            crate::blocks::Fluid::Lava => "minecraft:lava".to_owned(),
            _ => "minecraft:empty".to_owned(),
        });
        let packed = loaded.then(|| self.world.light(at.0, at.1, at.2));
        horizon_world::loot::LootPlace {
            origin: Some(origin),
            block_entity_components: block_entity
                .as_ref()
                .map(|tag| Tag::Compound(crate::block_entity_item::collected_components(tag))),
            block_entity,
            level: Some(horizon_world::loot::LootLevel {
                dimension: self.dimension.key().id().to_owned(),
                game_time: self.world.game_time,
                day_time: self.world.day_time,
                raining: self.raining,
                thundering: self.thundering,
                clocks: self
                    .clock_times
                    .iter()
                    .map(|&(clock, total)| (clock.to_owned(), total))
                    .collect(),
                int_providers: self.int_providers.clone(),
            }),
            biome,
            block: state.map(|state| horizon_world::loot::LootBlockState {
                name: self.facts.get(state).name.to_string(),
                properties: self
                    .registry
                    .state(state)
                    .map(|definition| definition.properties.clone())
                    .unwrap_or_default(),
            }),
            light: packed
                .map(|packed| i32::from(packed & 15).max(i32::from(packed >> 4) - self.darken)),
            can_see_sky: packed.map(|packed| packed >> 4 >= 15),
            fluid,
            fluid_captured: state.is_some(),
            ..Default::default()
        }
    }
    /// Null-player accesses inside world behavior (comparator, destruction).
    pub(super) fn unpack_loot(&mut self, target: LootTarget, player: Option<mod_api::PlayerRef>) {
        debug_assert!(player.is_none());
        if let LootTarget::Cart(id) = target {
            let Some(i) = self.carts.iter().position(|c| c.id == id) else {
                return;
            };
            // As for a block below: without the table nothing can roll, and the metadata stays.
            let table = (self.carts[i].loot.as_ref()).map(|pending| pending.table_id());
            let Some(loot) = self
                .loot
                .as_ref()
                .filter(|loot| table.is_some_and(|table| loot.has_table(&table)))
            else {
                return;
            };
            let Some(pending) = self.carts.update(i, |c| c.loot.take()) else {
                return;
            };
            let p = self.carts[i].position;
            let pos = (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
            let biome = self.world.chunks.get(&(pos.0 >> 4, pos.2 >> 4)).map(|c| {
                self.biomes
                    .get(c.biome(pos.0 & 15, pos.1, pos.2 & 15))
                    .name
                    .clone()
            });
            let key = (i32::MAX - 15, super::minecarts::CART_KEY_Y, id as i32);
            let mut slots = self.carts[i].items.clone();
            if let Some(BlockEntity::Chest(open)) = self.world.block_entities.get(&key) {
                slots.clone_from(open);
            }
            let loot = loot.clone();
            let mut random = self.world.random.clone();
            let mut sequences = std::mem::take(self.rand_sequences);
            // The null-player access still rolls with vanilla's ORIGIN (the
            // vehicle's position); only the entity and luck are absent.
            let place = self.unpack_place([p.x, p.y, p.z], pos, None, biome.clone(), None);
            fill_with_random(
                &pending,
                &mut slots,
                &loot,
                &mut random,
                &mut sequences,
                self.seed,
                horizon_world::loot::ContainerLootContext {
                    biome: biome.as_deref(),
                    place: Some(&place),
                    ..Default::default()
                },
                |items| {
                    self.container_fill_hook(
                        &pending.table_id(),
                        target,
                        [p.x, p.y, p.z],
                        player,
                        items,
                    )
                },
            );
            self.world.random = random;
            *self.rand_sequences = sequences;
            self.provenance_loot_slots(&mut slots, [pos.0, pos.1, pos.2]);
            self.carts.update(i, |cart| cart.items = slots);
            if let Some(BlockEntity::Chest(open)) = self.world.block_entities.get_mut(&key) {
                open.clone_from(&self.carts[i].items);
            }
            return;
        }
        let LootTarget::Block(key) = target else {
            unreachable!("level inventory access")
        };
        // Without loot data nothing can roll: the metadata stays for a later access.
        let Some(loot) = self.loot.as_ref() else {
            return;
        };
        // As in `Game::unpack_loot`: an unloaded table cannot start a roll,
        // so leave the pending entry for a later retry.
        if let Some(pending) = self.world.block_entity_extras(key).pending_loot
            && !loot.has_table(&pending.table_id())
        {
            return;
        }
        let Some(pending) = take_block_pending(self.world, key) else {
            return;
        };
        let biome = self.world.chunks.get(&(key.0 >> 4, key.2 >> 4)).map(|c| {
            self.biomes
                .get(c.biome(key.0 & 15, key.1, key.2 & 15))
                .name
                .clone()
        });
        let Some(entity) = self.world.block_entities.get(&key) else {
            return;
        };
        let is_mod = matches!(entity, BlockEntity::Mod(_));
        let declared = if is_mod {
            let state = self.world.block(key.0, key.1, key.2);
            let mod_slots = self
                .world
                .block_entities
                .mod_container(state.0)
                .filter(|c| c.slots > 0)
                .map(|c| c.slots)
                .or_else(|| {
                    self.registry
                        .state(state)
                        .and_then(|s| horizon_client::save::mod_container_slots(&s.name))
                });
            let Some(n) = mod_slots else {
                return;
            };
            Some(n)
        } else {
            None
        };
        let mut slots = loot_slots(entity, declared);
        let loot = loot.clone();
        let mut random = self.world.random.clone();
        let mut sequences = std::mem::take(self.rand_sequences);
        // The null-player access still rolls with vanilla's ORIGIN (the
        // block's centre); only the entity and luck are absent.
        let state = self.world.block(key.0, key.1, key.2);
        let name = self.facts.get(state).name.to_string();
        let block_entity =
            crate::save::full_block_entity_data(key, entity, &name, None, None, None);
        let place = self.unpack_place(
            [key.0 as f64 + 0.5, key.1 as f64 + 0.5, key.2 as f64 + 0.5],
            key,
            None,
            biome.clone(),
            Some(block_entity),
        );
        fill_with_random(
            &pending,
            &mut slots,
            &loot,
            &mut random,
            &mut sequences,
            self.seed,
            horizon_world::loot::ContainerLootContext {
                biome: biome.as_deref(),
                place: Some(&place),
                ..Default::default()
            },
            |items| {
                self.container_fill_hook(
                    &pending.table_id(),
                    target,
                    [key.0 as f64 + 0.5, key.1 as f64 + 0.5, key.2 as f64 + 0.5],
                    player,
                    items,
                )
            },
        );
        self.world.random = random;
        *self.rand_sequences = sequences;
        self.provenance_loot_slots(&mut slots, [key.0, key.1, key.2]);
        if let Some(entity) = self.world.block_entities.get_mut(&key) {
            store_loot_slots(entity, slots);
        }
    }
}

#[cfg(test)]
#[path = "container_loot/tests.rs"]
mod tests;

impl super::GameLevel<'_> {
    /// The other lists stay shared while carts can be mutated by inventory reads.
    pub(super) fn entities(&self) -> super::entity::EntityLists<'_> {
        super::entity::EntityLists {
            carts: &*self.carts,
            ..self.other_entities
        }
    }
    /// Detector rails prioritize command carts, then read the first container.
    pub(super) fn detector_rail_signal(
        &mut self,
        pos: horizon_core::position::BlockPos,
        powered: bool,
    ) -> i32 {
        use horizon_core::geometry::{Aabb, Vec3};
        if !powered {
            return 0;
        }
        let (x, y, z) = (pos.x as f64, pos.y as f64, pos.z as f64);
        let area = Aabb::new(
            Vec3::new(x + 0.2, y, z + 0.2),
            Vec3::new(x + 0.8, y + 0.8, z + 0.8),
        );
        let mut container = None;
        for (i, ((lo, hi), cart)) in self.cart_boxes.iter().zip(self.carts.iter()).enumerate() {
            if !area.intersects(Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )) {
                continue;
            }
            match cart.kind {
                super::minecarts::CartKind::CommandBlock => return cart.command.success_count,
                super::minecarts::CartKind::Chest | super::minecarts::CartKind::Hopper
                    if container.is_none() =>
                {
                    container = Some(i)
                }
                _ => {}
            }
        }
        let Some(i) = container else { return 0 };
        self.unpack_loot(LootTarget::Cart(self.carts[i].id), None);
        let cart = &self.carts[i];
        let key = (i32::MAX - 15, super::minecarts::CART_KEY_Y, cart.id as i32);
        let slots = match self.world.block_entities.get(&key) {
            Some(BlockEntity::Chest(open)) => open,
            _ => &cart.items,
        };
        super::minecarts::Minecart::container_signal(slots, self.items)
    }
}
