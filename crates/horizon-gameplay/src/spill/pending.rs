//! Pending block-entity drop copies, prepared item drops, and saved-entity chunk helpers.
use horizon_client::{
    block_entity_item, block_entity_nbt,
    containers::{Banner, BlockEntity},
    item_data,
    items::{ItemStack, Items},
    save::{self, PendingContainerLoot},
    world::World,
};
use horizon_core::{
    nbt::{Compound, JavaString, Tag},
    provenance::StackId,
    random::RandomSource,
};
use horizon_world::registry::BlockStateId;
use std::collections::HashMap;
use std::sync::Arc;

/// What a broken block's entity gives its own dropped item (`copy_components`
/// in the block loot tables): a shulker box's contents, a banner's layers, a
/// container's custom name.
#[derive(Default)]
pub struct Pending {
    pub shulker: HashMap<[i32; 3], Vec<(u8, ItemStack)>>,
    pub shulker_ids: HashMap<[i32; 3], StackId>,
    pub banner: HashMap<[i32; 3], Banner>,
    /// The block and the custom name.
    pub names: HashMap<[i32; 3], (String, Tag)>,
    /// A decorated pot's sherds (back, left, right, front).
    pub pot: HashMap<[i32; 3], [Option<ItemStack>; 4]>,
    /// A head's profile, note block sound and name, or a hive's bees: the
    /// block and the component patch its dropped item takes.
    pub copied: HashMap<[i32; 3], (String, Compound)>,
}

impl Pending {
    /// `record` for the block entity at `pos` while it is still in `world`:
    /// its custom name and lock come from there.
    pub fn record_from(&mut self, world: &World, pos: [i32; 3], entity: &BlockEntity, block: &str) {
        let key = (pos[0], pos[1], pos[2]);
        let name = world.block_name(key).cloned();
        let loot = world.pending_loot(key);
        self.record(pos, entity, block, name, world.block_lock(key), loot);
        if horizon_client::containers::is_shulker_box_block(block) {
            let id = world.block_stack_id(key);
            if id.is_tracked() {
                self.shulker_ids.insert(pos, id);
            } else {
                self.shulker_ids.remove(&pos);
            }
        }
    }

    /// Remember what the block entity at `pos` copies into its own drop.
    /// Name and lock live outside the model: snapshot the actual lock before
    /// removal forgets its source. Only the supported shulker copy policy takes it.
    pub fn record(
        &mut self,
        pos: [i32; 3],
        entity: &BlockEntity,
        block: &str,
        name: Option<Tag>,
        lock: Option<&Tag>,
        loot: Option<&PendingContainerLoot>,
    ) {
        if let BlockEntity::Banner(banner) = entity {
            self.banner.insert(pos, banner.clone());
            return;
        }
        // The vanilla crafter loot table does not copy the block entity's name.
        if let Some(name) = name
            && !matches!(entity, BlockEntity::Crafter(_))
        {
            self.names.insert(pos, (block.to_owned(), name));
        }
        let include: &[&str] = match entity {
            BlockEntity::Chest(_) if horizon_client::containers::is_shulker_box_block(block) => {
                &["minecraft:lock", "minecraft:container_loot"]
            }
            BlockEntity::Skull(_) if block.starts_with("minecraft:player_") => &[
                "minecraft:profile",
                "minecraft:note_block_sound",
                "minecraft:custom_name",
            ],
            BlockEntity::Beehive(_) => &["minecraft:bees"],
            BlockEntity::Skull(_) | BlockEntity::CopperGolemStatue(_) => &["minecraft:custom_name"],
            _ => &[],
        };
        if !include.is_empty() {
            let mut saved =
                save::block_entity_encode::encode((pos[0], pos[1], pos[2]), entity, block);
            if horizon_client::containers::is_shulker_box_block(block)
                && let Tag::Compound(tag) = &mut saved
            {
                tag.extend(lock.map(|lock| ("lock".into(), lock.clone())));
                if let Some(loot) = loot {
                    loot.write_beside_items(tag);
                }
            }
            let mut patch = block_entity_nbt::canonical(&saved)
                .map(|saved| block_entity_item::pick(&saved))
                .unwrap_or_default();
            patch.retain(|k, _| include.contains(&k.to_string_lossy().as_str()));
            if !patch.is_empty() {
                self.copied.insert(pos, (block.to_owned(), patch));
            }
        }
        if horizon_client::containers::is_shulker_box_block(block)
            && let BlockEntity::Chest(items) = entity
        {
            let kept = items
                .iter()
                .enumerate()
                .filter_map(|(i, s)| Some((i as u8, s.clone()?)))
                .collect();
            self.shulker.insert(pos, kept);
        }
    }

    /// Copy what was remembered for `pos` into a drop of the block.
    pub fn attach(&mut self, items: &Items, pos: [i32; 3], stack: &mut ItemStack) {
        let shulker = places_shulker_box(items, &stack.item);
        if shulker && let Some(id) = self.shulker_ids.remove(&pos) {
            stack.stack_id = id;
        }
        if shulker
            && let Some(contents) = self.shulker.remove(&pos)
            && !contents.is_empty()
        {
            stack.data_mut().container = contents;
        }
        if self
            .names
            .get(&pos)
            .is_some_and(|(block, _)| is_block_item(items, block, &stack.item))
            && let Some((_, name)) = self.names.remove(&pos)
        {
            stack.data_mut().custom_name = Some(name);
        }
        if self.copied.get(&pos).is_some_and(|(block, _)| {
            is_block_item(items, block, &stack.item)
                || block.replacen("_wall_", "_", 1) == *stack.item
        }) && let Some((_, copied)) = self.copied.remove(&pos)
        {
            let contents = stack
                .extra
                .as_mut()
                .map(|data| std::mem::take(&mut Arc::make_mut(data).container));
            let mut patch = match item_data::encode_components(stack) {
                Some(Tag::Compound(c)) => c,
                _ => Default::default(),
            };
            patch.extend(copied);
            (stack.damage, stack.extra) = item_data::decode_components(Some(&Tag::Compound(patch)));
            if let Some(contents) = contents.filter(|contents| !contents.is_empty()) {
                stack.data_mut().container = contents;
            }
        }
        if &*stack.item == "minecraft:decorated_pot" {
            let sides = self.pot.remove(&pos).unwrap_or_default();
            stack.data_mut().pot_decorations = Some(Box::new(sides));
        }
        if stack.item.ends_with("_banner")
            && let Some(Banner {
                layers,
                name,
                components,
            }) = self.banner.remove(&pos)
        {
            let mut patch = match item_data::encode_components(stack) {
                Some(Tag::Compound(c)) => c,
                _ => Default::default(),
            };
            for key in [
                "minecraft:item_name",
                "minecraft:rarity",
                "minecraft:tooltip_display",
            ] {
                if let Some(value) = components.get(&JavaString::from(key)) {
                    patch.insert(key.into(), value.clone());
                }
            }
            patch.insert(
                "minecraft:banner_patterns".into(),
                horizon_client::banner::layers_to_nbt(&layers),
            );
            if let Some(name) = name {
                patch.insert("minecraft:custom_name".into(), name);
            }
            (stack.damage, stack.extra) = item_data::decode_components(Some(&Tag::Compound(patch)));
        }
    }

    /// `copy_components` on each loot result of the block at `pos`, then
    /// `LootTable.createStackSplitter`.
    pub fn attach_and_split(
        &mut self,
        items: &Items,
        pos: [i32; 3],
        mut stacks: Vec<ItemStack>,
    ) -> Vec<ItemStack> {
        for stack in &mut stacks {
            self.attach(items, pos, stack);
        }
        items.split_stacks(stacks)
    }

    /// The contents of a mod's box that no drop took, to spill.
    pub fn take_leftover(&mut self, pos: [i32; 3], block: &str) -> Vec<ItemStack> {
        if block.starts_with("minecraft:") {
            return Vec::new();
        }
        self.shulker
            .remove(&pos)
            .into_iter()
            .flatten()
            .map(|(_, stack)| stack)
            .collect()
    }

    /// Remember a decorated pot's sherds from its saved block entity.
    pub fn record_saved(&mut self, pos: [i32; 3], tag: &Tag) {
        if tag.get("id") != Some(&Tag::String("minecraft:decorated_pot".into())) {
            return;
        }
        let sherds = tag.get("sherds");
        let side = |name: &str| match sherds.and_then(|s| s.get(name)) {
            Some(Tag::String(id)) => Some(ItemStack::new(id.to_string_lossy().as_str(), 1)),
            Some(t) => save::item_from_nbt(t),
            None => None,
        };
        self.pot.insert(
            pos,
            [side("back"), side("left"), side("right"), side("front")],
        );
    }

    /// The block entity's dynamic drops: a decorated pot's sherds, left,
    /// back, front then right (`DecoratedPotBlock.getDrops`).
    pub fn dynamic(&self, pos: [i32; 3], prototypes: &item_data::ItemPrototypes) -> Vec<ItemStack> {
        let mut sherds: Vec<ItemStack> =
            self.pot
                .get(&pos)
                .map_or_else(Vec::new, |[back, left, right, front]| {
                    [left, back, front, right]
                        .into_iter()
                        .flatten()
                        .cloned()
                        .collect()
                });
        item_data::clean_stacks(sherds.iter_mut(), prototypes);
        sherds
    }

    pub fn clear(&mut self, pos: [i32; 3]) {
        self.pot.remove(&pos);
        self.shulker.remove(&pos);
        self.shulker_ids.remove(&pos);
        self.banner.remove(&pos);
        self.names.remove(&pos);
        self.copied.remove(&pos);
    }

    /// What a region's ticks recorded, with this one's.
    pub fn absorb(&mut self, other: Pending) {
        self.shulker.extend(other.shulker);
        self.banner.extend(other.banner);
        self.names.extend(other.names);
        self.pot.extend(other.pot);
        self.copied.extend(other.copied);
    }
}

/// Constructor random retained while drop hooks edit a not-yet-joined item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemRandom {
    pub own: (u64, Option<f64>),
    pub uuid: [i32; 4],
    pub bob: f32,
    pub yaw: f32,
    pub velocity: [f64; 3],
    /// The state a drop hook gave the item entity; the default is a fresh one's.
    pub state: DropState,
}

/// Item-entity state a drop hook can set (`ItemDrop`'s `thrower`, `target`, `no_gravity` and
/// `age`). The default is what `new ItemEntity` starts with.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DropState {
    pub thrower: Option<u128>,
    pub target: Option<u128>,
    pub no_gravity: bool,
    pub age: i32,
}

impl DropState {
    pub fn of(drop: &mod_api::ItemDrop) -> Self {
        Self {
            thrower: drop.thrower,
            target: drop.target,
            no_gravity: drop.no_gravity,
            age: drop.age,
        }
    }

    pub fn to_api(self, drop: mod_api::ItemDrop) -> mod_api::ItemDrop {
        drop.with_thrower(self.thrower)
            .with_target(self.target)
            .with_no_gravity(self.no_gravity)
            .with_age(self.age)
    }

    pub fn apply(
        self,
        item: horizon_client::entities::ItemEntity,
    ) -> horizon_client::entities::ItemEntity {
        let uuid = horizon_client::lan::playerdata::uuid_ints;
        horizon_client::entities::ItemEntity {
            thrower: self.thrower.map(uuid),
            target: self.target.map(uuid),
            no_gravity: self.no_gravity,
            age: self.age,
            ..item
        }
    }
}

/// The one ItemEntity constructor random sequence, shared by immediate and
/// deferred spawning: UUID, bob offset, yaw, then optional default motion.
pub fn prepare_item_random(velocity: Option<[f64; 3]>) -> ItemRandom {
    let mut own = horizon_client::random_source::entity();
    let uuid = save::insecure_uuid(&mut own);
    let bob = own.next_float() * std::f32::consts::PI * 2.0;
    let yaw = own.next_float() * 360.0;
    let velocity = velocity.unwrap_or_else(|| {
        let x = own.next_double() * 0.2 - 0.1;
        [x, 0.2, own.next_double() * 0.2 - 0.1]
    });
    ItemRandom {
        own: (&own).into(),
        uuid,
        bob,
        yaw,
        velocity,
        state: DropState::default(),
    }
}

/// An item entity to add: where, its motion (None: `new ItemEntity`'s own
/// random motion) and its pickup delay.
pub struct Spawn {
    pub mint_at: Option<[i32; 3]>,
    pub random: Option<ItemRandom>,
    pub stack: ItemStack,
    pub pos: [f64; 3],
    pub motion: Option<[f64; 3]>,
    pub delay: u32,
}

/// What a broken block spawns (`GameLevel::block_dropped`).
#[derive(Clone, Debug, PartialEq)]
pub struct BlockItemDrop {
    pub random: Option<ItemRandom>,
    pub stack: ItemStack,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub pickup_delay: u32,
    pub state: DropState,
}

impl BlockItemDrop {
    pub fn from_api(drop: &mod_api::ItemDrop, stack: ItemStack) -> Self {
        Self {
            random: None,
            stack,
            position: drop.position,
            velocity: drop.velocity,
            pickup_delay: drop.pickup_delay,
            state: DropState::of(drop),
        }
    }

    pub fn random_with_state(&self) -> Option<ItemRandom> {
        if self.state == DropState::default() {
            return self.random;
        }
        let mut random = self
            .random
            .unwrap_or_else(|| prepare_item_random(Some(self.velocity)));
        random.state = self.state;
        Some(random)
    }
}

impl crate::api_values::TryIntoApi for BlockItemDrop {
    type Api = mod_api::ItemDrop;
    type Error = crate::api_values::StackReadError;
    fn try_into_api(&self) -> Result<Self::Api, Self::Error> {
        Ok(self.state.to_api(mod_api::ItemDrop::new(
            self.stack.try_into_api()?,
            self.position,
            self.velocity,
            self.pickup_delay,
        )))
    }
}

pub struct BlockDrops {
    pub items: Vec<BlockItemDrop>,
    pub experience: u32,
    pub canceled: bool,
}

/// Pending block-behaviour side effects accumulated during a level write.
pub struct Spill<P> {
    pub piston_positions: Vec<P>,
    pub spawns: Vec<Spawn>,
    /// Experience orbs (`ExperienceOrb.award`): where, value, and merge id.
    pub orbs: Vec<([f64; 3], u32, i32)>,
    /// Block entities the behaviour removed, for follow-ups (open screens, playing songs).
    pub removed: Vec<([i32; 3], BlockEntity)>,
    pub provenance_removed: Vec<([i32; 3], StackId, Arc<str>)>,
    /// Runs of `spawns` a player's use popped, for the mods' `native_loot_drops`.
    pub used: Vec<UsedDrops>,
}

impl<P> Default for Spill<P> {
    fn default() -> Self {
        Self {
            piston_positions: Vec::new(),
            spawns: Vec::new(),
            orbs: Vec::new(),
            removed: Vec::new(),
            provenance_removed: Vec::new(),
            used: Vec::new(),
        }
    }
}

/// `spawns[start..end]` came from `table` at the block `pos` in `state`.
pub struct UsedDrops {
    pub start: usize,
    pub end: usize,
    pub pos: [i32; 3],
    pub state: BlockStateId,
    pub table: &'static str,
}

impl<P> Spill<P> {
    pub fn is_empty(&self) -> bool {
        self.piston_positions.is_empty()
            && self.spawns.is_empty()
            && self.orbs.is_empty()
            && self.removed.is_empty()
            && self.used.is_empty()
    }

    /// A region's spill after this one's: its runs of `spawns` move on by what this one holds.
    pub fn absorb(&mut self, other: Spill<P>) {
        let base = self.spawns.len();
        self.used.extend(other.used.into_iter().map(|mut u| {
            u.start += base;
            u.end += base;
            u
        }));
        self.spawns.extend(other.spawns);
        self.orbs.extend(other.orbs);
        self.removed.extend(other.removed);
    }
}

/// Lets `say` change each use's run of `spawns`, newest first so the earlier ranges hold.
pub fn retell_runs(
    spawns: &mut Vec<Spawn>,
    used: &[UsedDrops],
    mut say: impl FnMut(&UsedDrops, [f64; 3], &mut Vec<ItemStack>),
) {
    for used in used.iter().rev() {
        let run: Vec<Spawn> = spawns.drain(used.start..used.end).collect();
        let mut drops: Vec<ItemStack> = run.iter().map(|s| s.stack.clone()).collect();
        let origin = used.pos.map(|c| f64::from(c) + 0.5);
        say(used, origin, &mut drops);
        let top = [origin[0], origin[1] + 0.5, origin[2]];
        let kept: Vec<Spawn> = drops
            .into_iter()
            .enumerate()
            .map(|(i, stack)| Spawn {
                mint_at: Some(used.pos),
                random: run.get(i).and_then(|s| s.random),
                stack,
                pos: run.get(i).or(run.last()).map_or(top, |s| s.pos),
                motion: run.get(i).and_then(|s| s.motion),
                delay: run.get(i).map_or(10, |s| s.delay),
            })
            .collect();
        spawns.splice(used.start..used.start, kept);
    }
}

/// `Block.popResource`: a spot around the block's centre from the level random.
pub fn pop_position(random: &mut impl RandomSource, pos: [i32; 3]) -> [f64; 3] {
    let mut offset = || -0.25 + random.next_double() * 0.5;
    let half_height = f64::from(0.25f32) / 2.0;
    [
        f64::from(pos[0]) + 0.5 + offset(),
        f64::from(pos[1]) + 0.5 + offset() - half_height,
        f64::from(pos[2]) + 0.5 + offset(),
    ]
}

/// `Block.popResourceFromFace`'s position and motion.
pub fn pop_position_from_face(
    random: &mut impl RandomSource,
    pos: [i32; 3],
    face: [i32; 3],
) -> ([f64; 3], [f64; 3]) {
    fn jitter<R: RandomSource>(random: &mut R, min: f64, max: f64) -> f64 {
        min + random.next_double() * (max - min)
    }
    let (half_width, half_height) = (0.125, 0.125);
    let x = f64::from(pos[0])
        + 0.5
        + if face[0] == 0 {
            jitter(random, -0.25, 0.25)
        } else {
            f64::from(face[0]) * (0.5 + half_width)
        };
    let y = f64::from(pos[1])
        + 0.5
        + if face[1] == 0 {
            jitter(random, -0.25, 0.25)
        } else {
            f64::from(face[1]) * (0.5 + half_height)
        }
        - half_height;
    let z = f64::from(pos[2])
        + 0.5
        + if face[2] == 0 {
            jitter(random, -0.25, 0.25)
        } else {
            f64::from(face[2]) * (0.5 + half_width)
        };
    let dx = if face[0] == 0 {
        jitter(random, -0.1, 0.1)
    } else {
        f64::from(face[0]) * 0.1
    };
    let dy = if face[1] == 0 {
        jitter(random, 0.0, 0.1)
    } else {
        f64::from(face[1]) * 0.1 + 0.1
    };
    let dz = if face[2] == 0 {
        jitter(random, -0.1, 0.1)
    } else {
        f64::from(face[2]) * 0.1
    };
    ([x, y, z], [dx, dy, dz])
}

/// The block entity at `pos` Horizon keeps as it was loaded, if any.
pub fn saved_entity(world: &World, pos: [i32; 3]) -> Option<Tag> {
    let saved = world
        .chunks
        .get(&(pos[0] >> 4, pos[2] >> 4))?
        .saved
        .as_ref()?;
    saved
        .block_entities
        .iter()
        .find(|t| {
            t.get("x") == Some(&Tag::Int(pos[0]))
                && t.get("y") == Some(&Tag::Int(pos[1]))
                && t.get("z") == Some(&Tag::Int(pos[2]))
        })
        .cloned()
}

/// Keep `tag` as the block entity at its position Horizon does not model, replacing the one there.
pub fn put_saved_entity(world: &mut World, pos: [i32; 3], tag: Tag) {
    world
        .chunks
        .mutate_chunk((pos[0] >> 4, pos[2] >> 4), |chunk| {
            let chunk = Arc::make_mut(chunk);
            let saved = Arc::make_mut(chunk.saved.get_or_insert_default());
            let at = |t: &Tag| {
                t.get("x") == Some(&Tag::Int(pos[0]))
                    && t.get("y") == Some(&Tag::Int(pos[1]))
                    && t.get("z") == Some(&Tag::Int(pos[2]))
            };
            match saved.block_entities.iter_mut().find(|t| at(t)) {
                Some(old) => *old = tag,
                None => saved.block_entities.push(tag),
            }
        });
}

/// Puts a saved block entity back as a transaction abort kept it, or removes one a tentative write created.
pub fn restore_saved_entity(world: &mut World, pos: [i32; 3], tag: Option<Tag>) {
    match tag {
        Some(tag) => put_saved_entity(world, pos, tag),
        None => {
            world
                .chunks
                .mutate_chunk((pos[0] >> 4, pos[2] >> 4), |chunk| {
                    let chunk = Arc::make_mut(chunk);
                    let Some(saved) = chunk.saved.as_mut() else {
                        return;
                    };
                    let saved = Arc::make_mut(saved);
                    saved.block_entities.retain(|t| {
                        t.get("x") != Some(&Tag::Int(pos[0]))
                            || t.get("y") != Some(&Tag::Int(pos[1]))
                            || t.get("z") != Some(&Tag::Int(pos[2]))
                    });
                });
        }
    }
}

/// Java's `Block.byItem(item) instanceof ShulkerBoxBlock`.
pub fn places_shulker_box(items: &Items, item: &str) -> bool {
    items.get(item).map_or_else(
        || horizon_client::containers::is_vanilla_shulker_box_item(item),
        |info| info.places_shulker_box,
    )
}

/// Whether `item` is `block`'s own (`Block.asItem`), which may have another id.
pub fn is_block_item(items: &Items, block: &str, item: &str) -> bool {
    block == item || items.block_items.get(block).is_some_and(|own| own == item)
}
