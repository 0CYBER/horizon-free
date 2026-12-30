//! Block entities removed by the block behaviour (`LevelChunk.setBlockState`
//! running `BlockEntity.preRemoveSideEffects`) and the resources a destroyed
//! block drops (`Block.dropResources`), drawn from the level random at the
//! moment vanilla draws them. The item entities they make are added to the
//! world as soon as the behaviour returns, within the same tick.
use super::api_values::TryIntoApi;
use super::{Game, GameLevel, commands::terrain_cmds::loot_location_block};
use horizon_client::{
    block_entity_item, block_entity_nbt,
    containers::{Banner, BlockEntity},
    furnace::FurnaceCooking,
    item_data,
    items::{BlockLootRoll, ItemStack, Items},
    save::{self, PendingContainerLoot},
};
use horizon_core::position::BlockPos;
use horizon_core::random::RandomSource;
use mod_api::EntityRef;
use std::collections::HashMap;
use {
    horizon_core::nbt::{Compound, JavaString, Tag},
    horizon_world::{
        level::{LevelEvent, removal, removal::PreRemove},
        registry::BlockStateId,
    },
};

/// What a broken block's entity gives its own dropped item (`copy_components`
/// in the block loot tables): a shulker box's contents, a banner's layers, a
/// container's custom name.
#[derive(Default)]
pub(super) struct Pending {
    pub(super) shulker: HashMap<[i32; 3], Vec<(u8, ItemStack)>>,
    shulker_ids: HashMap<[i32; 3], horizon_core::provenance::StackId>,
    pub(super) banner: HashMap<[i32; 3], Banner>,
    /// The block and the custom name.
    pub(super) names: HashMap<[i32; 3], (String, Tag)>,
    /// A decorated pot's sherds (back, left, right, front).
    pub(super) pot: HashMap<[i32; 3], [Option<ItemStack>; 4]>,
    /// A head's profile, note block sound and name, or a hive's bees: the
    /// block and the component patch its dropped item takes.
    pub(super) copied: HashMap<[i32; 3], (String, Compound)>,
}
impl Pending {
    /// `record` for the block entity at `pos` while it is still in `world`:
    /// its custom name and lock come from there.
    pub(super) fn record_from(
        &mut self,
        world: &horizon_client::world::World,
        pos: [i32; 3],
        entity: &BlockEntity,
        block: &str,
    ) {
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
    pub(super) fn record(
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
        // `copy_components` from the block entity: the head tables copy the
        // profile (player heads), note block sound and name, the hive tables
        // the bees, and shulker tables the external lock and pending loot. This is the
        // supported vanilla class policy, not a selected-table include filter.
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
            // The statue loot tables copy the custom name of the golem it was.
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
    pub(super) fn attach(&mut self, items: &Items, pos: [i32; 3], stack: &mut ItemStack) {
        // By the block the item places: a mod's box item may have another id than its block.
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
        if self
            .copied
            .get(&pos)
            // `Blocks.wallVariant`: a wall head drops the standing item.
            .is_some_and(|(block, _)| {
                is_block_item(items, block, &stack.item)
                    || block.replacen("_wall_", "_", 1) == *stack.item
            })
            && let Some((_, copied)) = self.copied.remove(&pos)
        {
            let contents = stack
                .extra
                .as_mut()
                .map(|data| std::mem::take(&mut std::sync::Arc::make_mut(data).container));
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
            // The pot's block entity always copies its decorations, empty or not.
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
            // The remaining components in the banner loot table's copy_components.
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
    /// `LootTable.createStackSplitter`: what was remembered goes on the first
    /// result that takes it ([`Self::attach`]) and on every piece of that one.
    pub(super) fn attach_and_split(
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
    /// The contents of a mod's box that no drop took (no drop at all, or none
    /// whose item places a shulker box), to spill. A vanilla box keeps
    /// vanilla's answer: they go with its loot table's drop or not at all.
    pub(super) fn take_leftover(&mut self, pos: [i32; 3], block: &str) -> Vec<ItemStack> {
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
    pub(super) fn record_saved(&mut self, pos: [i32; 3], tag: &horizon_core::nbt::Tag) {
        if tag.get("id") != Some(&Tag::String("minecraft:decorated_pot".into())) {
            return;
        }
        let sherds = tag.get("sherds");
        let side = |name: &str| match sherds.and_then(|s| s.get(name)) {
            Some(Tag::String(id)) => Some(ItemStack::new(id.to_string_lossy().as_str(), 1)),
            Some(t) => horizon_client::save::item_from_nbt(t),
            None => None,
        };
        self.pot.insert(
            pos,
            [side("back"), side("left"), side("right"), side("front")],
        );
    }
    /// The block entity's dynamic drops: a decorated pot's sherds, left,
    /// back, front then right (`DecoratedPotBlock.getDrops`), each taken in
    /// against the world's item `prototypes` as a dropped stack is
    /// (`ItemStack.CODEC`'s `applyPatch`). The recorded sherds stay as saved:
    /// an intact pot's `pot_decorations` keeps them as written.
    pub(super) fn dynamic(
        &self,
        pos: [i32; 3],
        prototypes: &horizon_client::item_data::ItemPrototypes,
    ) -> Vec<ItemStack> {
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
        horizon_client::item_data::clean_stacks(sherds.iter_mut(), prototypes);
        sherds
    }
    pub(super) fn clear(&mut self, pos: [i32; 3]) {
        self.pot.remove(&pos);
        self.shulker.remove(&pos);
        self.shulker_ids.remove(&pos);
        self.banner.remove(&pos);
        self.names.remove(&pos);
        self.copied.remove(&pos);
    }
}

/// Constructor random retained while drop hooks edit a not-yet-joined item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ItemRandom {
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
pub(crate) struct DropState {
    pub(crate) thrower: Option<u128>,
    pub(crate) target: Option<u128>,
    pub(crate) no_gravity: bool,
    pub(crate) age: i32,
}

impl DropState {
    /// The state `drop` asks for.
    pub(crate) fn of(drop: &mod_api::ItemDrop) -> Self {
        Self {
            thrower: drop.thrower,
            target: drop.target,
            no_gravity: drop.no_gravity,
            age: drop.age,
        }
    }
    /// `drop` with this state.
    pub(crate) fn to_api(self, drop: mod_api::ItemDrop) -> mod_api::ItemDrop {
        drop.with_thrower(self.thrower)
            .with_target(self.target)
            .with_no_gravity(self.no_gravity)
            .with_age(self.age)
    }
    /// `item` as a fresh item entity with this state (`setThrower`, `setTarget`,
    /// `setNoGravity` and its age).
    pub(crate) fn apply(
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
pub(super) fn prepare_item_random(velocity: Option<[f64; 3]>) -> ItemRandom {
    let mut own = horizon_client::random_source::entity();
    let uuid = horizon_client::save::insecure_uuid(&mut own);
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
pub(super) struct Spawn {
    mint_at: Option<[i32; 3]>,
    pub(super) random: Option<ItemRandom>,
    pub(super) stack: ItemStack,
    pub(super) pos: [f64; 3],
    pub(super) motion: Option<[f64; 3]>,
    pub(super) delay: u32,
}

/// What a broken block spawns (`GameLevel::block_dropped`).
/// Prepared engine item entity; API snapshots exist only while a listener runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BlockItemDrop {
    pub(super) random: Option<ItemRandom>,
    pub(super) stack: ItemStack,
    pub(super) position: [f64; 3],
    pub(super) velocity: [f64; 3],
    pub(super) pickup_delay: u32,
    /// The item-entity state a drop hook set.
    pub(super) state: DropState,
}

impl BlockItemDrop {
    /// The drop as the mods hear and edit it.
    pub(super) fn from_api(drop: &mod_api::ItemDrop, stack: ItemStack) -> Self {
        Self {
            random: None,
            stack,
            position: drop.position,
            velocity: drop.velocity,
            pickup_delay: drop.pickup_delay,
            state: DropState::of(drop),
        }
    }
    /// The constructor random the item entity joins with, carrying the state a hook set. A drop
    /// with no state set keeps its random as it was (none: drawn when it joins).
    pub(super) fn random_with_state(&self) -> Option<ItemRandom> {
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

pub(super) struct BlockDrops {
    /// The item entities to add, as the mods left them.
    pub(super) items: Vec<BlockItemDrop>,
    /// The experience points to award at the block's centre.
    pub(super) experience: u32,
    /// A mod canceled the break's drops: `spawnAfterBreak` doesn't run.
    pub(super) canceled: bool,
}

#[derive(Default)]
pub(super) struct Spill {
    pub(super) piston_positions: Vec<super::piston_carry_state::PositionChange>,
    pub(super) spawns: Vec<Spawn>,
    /// Experience orbs (`ExperienceOrb.award`): where and how much, each
    /// and the merge id it drew from the level random.
    pub(super) orbs: Vec<([f64; 3], u32, i32)>,
    /// Block entities the behaviour removed, for the game's own follow-ups
    /// (open screens, playing songs).
    pub(super) removed: Vec<([i32; 3], BlockEntity)>,
    provenance_removed: Vec<(
        [i32; 3],
        horizon_core::provenance::StackId,
        std::sync::Arc<str>,
    )>,
    /// Runs of `spawns` a player's use popped (a picked berry bush), for the
    /// mods' `native_loot_drops`.
    pub(super) used: Vec<UsedDrops>,
}

/// `spawns[start..end]` came from `table` at the block `pos` in `state`.
pub(super) struct UsedDrops {
    start: usize,
    end: usize,
    pos: [i32; 3],
    state: BlockStateId,
    table: &'static str,
}

impl Spill {
    pub(super) fn is_empty(&self) -> bool {
        self.piston_positions.is_empty()
            && self.spawns.is_empty()
            && self.orbs.is_empty()
            && self.removed.is_empty()
            && self.used.is_empty()
    }
    /// A region's spill after this one's: its runs of `spawns` move on by what this one holds.
    pub(super) fn absorb(&mut self, other: Spill) {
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
impl Pending {
    /// What a region's ticks recorded, with this one's.
    pub(super) fn absorb(&mut self, other: Pending) {
        self.shulker.extend(other.shulker);
        self.banner.extend(other.banner);
        self.names.extend(other.names);
        self.pot.extend(other.pot);
        self.copied.extend(other.copied);
    }
}

/// Lets `say` change each use's run of `spawns`, newest first so the earlier
/// ranges hold. A run's stacks keep their spots, and a stack `say` adds takes
/// the run's last spot, else the block's top.
fn retell_runs(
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
pub(super) fn pop_position(
    random: &mut impl horizon_core::random::RandomSource,
    pos: [i32; 3],
) -> [f64; 3] {
    let mut offset = || -0.25 + random.next_double() * 0.5;
    // EntityTypes.ITEM is 0.25 high.
    let half_height = f64::from(0.25f32) / 2.0;
    [
        f64::from(pos[0]) + 0.5 + offset(),
        f64::from(pos[1]) + 0.5 + offset() - half_height,
        f64::from(pos[2]) + 0.5 + offset(),
    ]
}

/// `Block.popResourceFromFace`'s position and motion: an item on the clicked
/// face, moved off that face and jittered across the other two axes.
pub(super) fn pop_position_from_face(
    random: &mut impl horizon_core::random::RandomSource,
    pos: [i32; 3],
    face: [i32; 3],
) -> ([f64; 3], [f64; 3]) {
    fn jitter<R: horizon_core::random::RandomSource>(random: &mut R, min: f64, max: f64) -> f64 {
        min + random.next_double() * (max - min)
    }
    // EntityTypes.ITEM is 0.25 wide and 0.25 high.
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

/// The block entity at `pos` Horizon keeps as it was loaded, if any
/// (campfires, decorated pots, chiseled bookshelves, shelves).
pub(super) fn saved_entity(
    world: &horizon_client::world::World,
    pos: [i32; 3],
) -> Option<horizon_core::nbt::Tag> {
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

/// Keep `tag` as the block entity at its position Horizon does not model,
/// replacing the one there.
pub(super) fn put_saved_entity(
    world: &mut horizon_client::world::World,
    pos: [i32; 3],
    tag: horizon_core::nbt::Tag,
) {
    world
        .chunks
        .mutate_chunk((pos[0] >> 4, pos[2] >> 4), |chunk| {
            let chunk = std::sync::Arc::make_mut(chunk);
            let saved = std::sync::Arc::make_mut(chunk.saved.get_or_insert_default());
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

/// Puts a saved block entity back as a transaction abort kept it, or removes
/// one a tentative write created where none stood before.
pub(super) fn restore_saved_entity(
    world: &mut horizon_client::world::World,
    pos: [i32; 3],
    tag: Option<horizon_core::nbt::Tag>,
) {
    match tag {
        Some(tag) => put_saved_entity(world, pos, tag),
        None => {
            world
                .chunks
                .mutate_chunk((pos[0] >> 4, pos[2] >> 4), |chunk| {
                    let chunk = std::sync::Arc::make_mut(chunk);
                    let Some(saved) = chunk.saved.as_mut() else {
                        return;
                    };
                    let saved = std::sync::Arc::make_mut(saved);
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
pub(super) fn places_shulker_box(items: &Items, item: &str) -> bool {
    items.get(item).map_or_else(
        || horizon_client::containers::is_vanilla_shulker_box_item(item),
        |info| info.places_shulker_box,
    )
}

/// Whether `item` is `block`'s own (`Block.asItem`), which may have another id.
fn is_block_item(items: &Items, block: &str, item: &str) -> bool {
    block == item || items.block_items.get(block).is_some_and(|own| own == item)
}

impl GameLevel<'_> {
    fn pop_resource(&mut self, pos: [i32; 3], mut stack: ItemStack) {
        self.pending.attach(self.items, pos, &mut stack);
        let at = pop_position(&mut self.world.random, pos);
        // `Block.popResource` draws its three offsets, then its private
        // overload reads `GameRules.BLOCK_DROPS` and pops nothing while it is
        // off: the level random advances either way.
        if self.rules.block_drops {
            self.spill.spawns.push(Spawn {
                mint_at: Some(pos),
                random: None,
                stack,
                pos: at,
                motion: None,
                delay: 10,
            });
        }
    }

    /// `Block.popResource(level, pos, stack)` with the broken block's copied components.
    /// `Block.popResource(level, pos, new ItemStack(block))`.
    pub(super) fn pop_block_item(&mut self, pos: BlockPos, state: BlockStateId) {
        let item = self.facts.get(state).item.clone();
        if &*item != "minecraft:air" {
            self.pop_resource([pos.x, pos.y, pos.z], ItemStack::new(&item, 1));
        }
    }
    /// An item `atLowerCornerWithOffset(pos, 0.5, 1.01, 0.5).offsetRandomXZ(random,
    /// 0.7)` with the default pickup delay (`ComposterBlock.extractProduce`).
    pub(super) fn pop_above(&mut self, pos: BlockPos, item: std::sync::Arc<str>) {
        let at = removal::pop_above_position(&mut self.world.random, pos);
        self.spill.spawns.push(Spawn {
            mint_at: None,
            random: None,
            stack: ItemStack::new(&item, 1),
            pos: at,
            motion: None,
            delay: 10,
        });
    }
    /// `Block.dropFromBlockInteractLootTable` with `Block.popResource` of
    /// every stack.
    pub(super) fn drop_interact_loot(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        table: &'static str,
    ) {
        let place = self.block_loot_place(pos, state);
        let drops = horizon_world::loot::with_native_loot_place(place, || {
            self.items.interact_loot(
                table,
                self.registry,
                state,
                &mut self.world.random,
                self.rand_sequences,
                self.seed,
            )
        });
        let start = self.spill.spawns.len();
        for stack in drops {
            if &*stack.item != "minecraft:air" && stack.count > 0 {
                self.pop_resource([pos.x, pos.y, pos.z], stack);
            }
        }
        self.spill.used.push(UsedDrops {
            start,
            end: self.spill.spawns.len(),
            pos: [pos.x, pos.y, pos.z],
            state,
            table,
        });
    }
    /// Where the block `state` at `pos` rolls its loot (`LootParams.Builder` in
    /// `Block.getDrops`): the block's centre, with the block entity its table may
    /// copy from, as `Game::block_loot_at` gives a player's break.
    /// Unlike there, `structures` and `smokey` stay unset, as the level has
    /// neither to hand: a `location_check` that asks for one is false here.
    fn block_loot_place(
        &self,
        pos: BlockPos,
        state: BlockStateId,
    ) -> horizon_world::loot::LootPlace {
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
        let biome = self
            .world
            .chunks
            .get(&(pos.x >> 4, pos.z >> 4))
            .map(|chunk| {
                let biome = chunk.biome(pos.x & 15, pos.y, pos.z & 15);
                self.biomes.get(biome).name.clone()
            });
        let at = [pos.x, pos.y, pos.z];
        let centre = at.map(|v| f64::from(v) + 0.5);
        // What a mod's block entity adds to the components it collects.
        let implicit = block_entity
            .as_ref()
            .and_then(|_| Game::mod_entity_components_in(self.world, at, || self.api_level));
        let mut place = self.unpack_place(centre, key, Some(state), biome, block_entity);
        crate::game::api_values::add_implicit_components(
            &mut place.block_entity_components,
            implicit,
        );
        place
    }
    /// `Block.dropResources(state, level, pos, blockEntity)`: the block's loot
    /// (from its random sequence, else the level random), with what its block
    /// entity copies into it, popped at once. While a mod's machine breaks
    /// the block (`native_machine_destroy_block`), the loot is rolled with its
    /// `drop_tool` (`dropResources(.., entity, tool)`) and, given `drop_into`,
    /// kept there instead of popped.
    pub(super) fn drop_resources_now(&mut self, pos: BlockPos, state: BlockStateId) {
        let key = (pos.x, pos.y, pos.z);
        let at = [pos.x, pos.y, pos.z];
        // Playerless: the breaker this level knows (`drop_entity`) is a mob,
        // a machine or nobody, never a player. A player's break unpacks a
        // loot shulker with the breaker in `break_block_as_player`, before
        // the block goes, so this roll matches vanilla's `getDrops` with a
        // non-player breaker.
        self.unpack_loot(super::container_loot::LootTarget::Block(key), None);
        if let Some(entity) = self.world.block_entities.get(&key) {
            let entity = entity.clone();
            let block = self.facts.get(state).name.clone();
            self.pending.record_from(self.world, at, &entity, &block);
        } else if let Some(tag) = saved_entity(self.world, [pos.x, pos.y, pos.z]) {
            self.pending.record_saved(at, &tag);
        }
        let dynamic = self.pending.dynamic(at, &self.items.component_defaults);
        let machine = self
            .drop_tool
            .as_ref()
            .is_some_and(|(target, _)| *target == key);
        let tool = self
            .drop_tool
            .as_ref()
            .filter(|_| machine)
            .and_then(|(_, tool)| tool.clone());
        let roll = horizon_client::items::BlockLootRoll {
            held: tool.as_ref(),
            dynamic: &dynamic,
            breaker: self.drop_breaker_at == Some(pos),
            ..Default::default()
        };
        let entity = self
            .drop_entity
            .filter(|_| self.drop_breaker_at == Some(pos));
        let place = self.block_loot_place(pos, state);
        let drops = horizon_world::loot::with_native_loot_place(place, || {
            self.roll_block_loot(pos, state, entity, roll)
        });
        let dropped = self.block_dropped(pos, state, None, tool.as_ref(), drops, None);
        for item in dropped.items {
            if let Some(kept) = self.drop_into.as_mut().filter(|_| machine) {
                kept.push(item.stack);
            } else {
                self.spill.spawns.push(Spawn {
                    mint_at: Some(at),
                    random: item.random_with_state(),
                    stack: item.stack,
                    pos: item.position,
                    motion: Some(item.velocity),
                    delay: item.pickup_delay,
                });
            }
        }
        self.pending.clear(at);
        if dropped.experience > 0 {
            let centre = [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ];
            self.award_orbs(centre, dropped.experience);
        }
    }
    /// `Block.getDrops(state, level, pos, blockEntity, entity, tool)` for the block still
    /// standing: `drop_resources_now`'s roll, with what the block entity copies into the drops,
    /// drawn from the same random, but nothing popped, no `block_drops` event and no
    /// experience. A scratch record keeps a break in progress at `pos` as it was.
    pub(super) fn block_drops_of(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        tool: Option<&ItemStack>,
        entity: Option<EntityRef>,
    ) -> Vec<ItemStack> {
        let key = (pos.x, pos.y, pos.z);
        let at = [pos.x, pos.y, pos.z];
        let mut copied = Pending::default();
        if let Some(block_entity) = self.world.block_entities.get(&key) {
            let name = self.world.block_name(key).cloned();
            copied.record(
                at,
                block_entity,
                &self.facts.get(state).name,
                name,
                self.world.block_lock(key),
                self.world.pending_loot(key),
            );
        } else if let Some(tag) = saved_entity(self.world, at) {
            copied.record_saved(at, &tag);
        }
        let dynamic = copied.dynamic(at, &self.items.component_defaults);
        let roll = horizon_client::items::BlockLootRoll {
            held: tool,
            dynamic: &dynamic,
            breaker: entity.is_some(),
            ..Default::default()
        };
        let place = self.block_loot_place(pos, state);
        let mut drops = horizon_world::loot::with_native_loot_place(place, || {
            self.roll_block_loot(pos, state, entity, roll)
        });
        drops.retain(|stack| &*stack.item != "minecraft:air" && stack.count > 0);
        copied.attach_and_split(self.items, at, drops)
    }
    /// What `Block.dropResources` does with the loot it rolled for the block
    /// `state` at `pos`: `Block.popResource` builds an item entity for each
    /// stack (its position drawn from the level random, its motion from the
    /// item's own), then `spawnAfterBreak` samples the block's experience,
    /// in that order. The mods then see the list (`block_drops`, NeoForge's
    /// `BlockDropsEvent`). Nothing is spawned here: the caller adds the
    /// entities and orbs, and a canceled break leaves both empty. The random
    /// draws happen with or without a listener, in vanilla's order.
    pub(super) fn block_dropped(
        &mut self,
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
        let name = self.facts.get(state).name.clone();
        let mut stacks = self.pending.attach_and_split(self.items, at, stacks);
        stacks.extend(self.pending.take_leftover(at, &name));
        let items = stacks
            .into_iter()
            .map(|stack| self.block_drop_item(at, stack))
            .collect();
        // `tryDropExperience` samples before the silk touch effect zeroes the
        // part/vanilla starting amount before the global break_block event; a
        // spawner ignores the tool. An explicit global override is applied as given.
        let kind = self.facts.experience(&name);
        // The spawner's own `spawnAfterBreak` ignores the tool; so does a block copying it.
        let spawner = kind == Some(removal::BreakExperience::Spawner);
        let silk = tool.is_some_and(|tool| tool.enchantment_level("minecraft:silk_touch") > 0);
        let experience = exp_to_drop
            .or_else(|| self.part_break_experience(pos, state, breaker, tool))
            .unwrap_or_else(|| {
                removal::break_experience(&mut self.world.random, kind)
                    .filter(|_| !silk || spawner)
                    .unwrap_or(0)
            });
        let experience = if exp_to_drop.is_none() && silk && !spawner {
            0
        } else {
            experience
        };
        self.block_drops_ready(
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
    /// Build item entities only after vanilla has finished merging stacks. `stack`
    /// already carries what the block entity copies ([`Pending::attach_and_split`] in
    /// `block_dropped`, the explosion's own pass): attaching again would find the record
    /// gone, and a pot would lose its decorations.
    pub(super) fn block_drop_item(&mut self, at: [i32; 3], stack: ItemStack) -> BlockItemDrop {
        let position = pop_position(&mut self.world.random, at);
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
    /// The one event/filter boundary for prepared block item entities and XP.
    /// Explosions supply their merged entities, keeping that caller's zero
    /// initial experience; the event may still award it.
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
    /// `ExperienceOrb.award`: orbs of the largest sizes, each drawing the id
    /// `tryMergeToExisting` compares from the level random.
    pub(super) fn award_orbs(&mut self, at: [f64; 3], mut amount: u32) {
        while amount > 0 {
            let value = removal::orb_value(amount);
            amount -= value;
            let merge_id = self.world.random.next_int_bound(40).unwrap_or(0);
            self.spill.orbs.push((at, value, merge_id));
        }
    }
    /// `BlockEntity.preRemoveSideEffects` and `removeBlockEntity` for the block
    /// entity of `old` at `pos`. A block entity Horizon never created reads as
    /// vanilla's fresh one: an empty container still draws a spot per slot.
    pub(crate) fn remove_entity(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        side_effects: bool,
    ) -> u8 {
        let key = (pos.x, pos.y, pos.z);
        // Playerless: `preRemoveSideEffects` reads a container's items with
        // no player. A shulker a player broke was already unpacked with the
        // breaker by the break that drops it; a bare removal discards a
        // shulker's contents either way.
        self.unpack_loot(super::container_loot::LootTarget::Block(key), None);
        // A replacement is a new block entity, even at the same position.
        // Headless servers cannot rely on renderer visibility to discard this state.
        if &*self.facts.get(old).name == "minecraft:end_gateway" {
            self.positions.gateways.remove(&[pos.x, pos.y, pos.z]);
        }
        if self.remove_saved_entity(pos, old, side_effects) {
            self.positions
                .hoppers
                .remove(&self.world.block_entities.stored(key));
            return 0;
        }
        // Sculk blocks and creaking hearts notice their removal on their own tick.
        if matches!(
            self.world.block_entities.get(&key),
            Some(BlockEntity::Sculk(_) | BlockEntity::CreakingHeart(_))
        ) {
            return 0;
        }
        // A mod's block entity answers its parts in place (its slot, so its
        // attachments, stay until `put`), as vanilla's override runs on `this`.
        // One out for its own tick or menu button, which an empty id stands in
        // for, isn't here to answer: its part isn't asked.
        let mut part_drops = Vec::new();
        if side_effects
            && matches!(
                self.world.block_entities.get(&key),
                Some(BlockEntity::Mod(m)) if !m.id().is_empty()
            )
            && let Some((lease, BlockEntity::Mod(entity))) = self.world.block_entities.take(&key)
        {
            self.api_pre_remove_side_effects(pos, old, &entity, &mut part_drops);
            self.world
                .block_entities
                .put(lease, BlockEntity::Mod(entity));
        }
        let entity = self.world.block_entities.remove(&key);
        self.positions
            .hoppers
            .remove(&self.world.block_entities.stored(key));
        self.world.set_block_name(key, None);
        let id = self.world.take_block_entity_source_stack_id(key);
        if id.is_tracked() {
            let item = self.facts.get(old).item.clone();
            let at = [pos.x, pos.y, pos.z];
            self.spill.provenance_removed.push((at, id, item));
            if side_effects && self.drop_breaker_at == Some(pos) {
                self.pending.shulker_ids.insert(at, id);
            }
        }
        let name = self.facts.get(old).name.clone();
        let kind = match &entity {
            // BaseContainerBlockEntity.preRemoveSideEffects: Containers.dropContents, unless the
            // mod keeps them (a block entity that isn't a `Container`: its drop carries them).
            Some(BlockEntity::Mod(m))
                if !m.items.is_empty()
                    && self.world.block_entities.mod_container(old.0).is_some()
                    && !mod_api::__private::parts_installation::block_container_keeps_contents(
                        &name,
                    ) =>
            {
                PreRemove::Contents {
                    slots: m.items.len(),
                    furnace: false,
                }
            }
            _ => removal::pre_remove(self.behaviours, old),
        };
        let mut neighbour_updates = 0;
        if side_effects {
            match kind {
                PreRemove::Contents { slots, furnace } => {
                    let items = entity.as_ref().map_or(&[][..], BlockEntity::slots);
                    for slot in 0..slots {
                        let stack = items.get(slot).cloned().flatten();
                        self.drop_item_stack(pos, stack);
                    }
                    // AbstractFurnaceBlockEntity.preRemoveSideEffects: then the
                    // experience of what it made, at the block's centre.
                    if furnace && let Some(BlockEntity::Furnace(f)) = &entity {
                        let at = [
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y) + 0.5,
                            f64::from(pos.z) + 0.5,
                        ];
                        for (_, count, experience) in f.recipe_experience(self.recipes) {
                            let xp = horizon_client::containers::create_experience(
                                count,
                                experience,
                                &mut self.world.random,
                            );
                            self.award_orbs(at, xp);
                        }
                    }
                }
                PreRemove::Campfire => {
                    let items = match &entity {
                        Some(BlockEntity::Campfire(c)) => c.items.clone(),
                        _ => Default::default(),
                    };
                    for stack in items {
                        self.drop_item_stack(pos, stack);
                    }
                }
                PreRemove::Jukebox => {
                    // popOutTheItem: removeTheItem stops a playing song (its
                    // events and a neighbour update), the record pops, and
                    // onSongChanged updates the neighbours again.
                    if let Some(BlockEntity::Jukebox(j)) = &entity
                        && let Some(record) = j.record().cloned()
                    {
                        if j.playing {
                            self.jukebox_stopped(pos, old);
                            neighbour_updates += 1;
                        }
                        let playlist = self.behaviours.jukebox_is_in_playlist_mode(&*self, pos);
                        let at =
                            removal::jukebox_pop_position(&mut self.world.random, pos, playlist);
                        self.spill.spawns.push(Spawn {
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
                    let props = self.registry.state(old).map(|s| &s.properties);
                    let has_book = props
                        .and_then(|p| p.get("has_book"))
                        .is_some_and(|v| v == "true");
                    let step = match props.and_then(|p| p.get("facing")).map(String::as_str) {
                        Some("north") => [0, -1],
                        Some("south") => [0, 1],
                        Some("west") => [-1, 0],
                        _ => [1, 0],
                    };
                    if has_book
                        && let Some(BlockEntity::Lectern(l)) = &entity
                        && let Some(book) = l.book.clone()
                    {
                        self.spill.spawns.push(Spawn {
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
                self.drop_item_stack(pos, Some(stack));
            }
        }
        // BlockEntity.setRemoved: a jukebox always reports its song stopping,
        // a beacon plays its deactivation.
        match kind {
            PreRemove::Jukebox => self.jukebox_stopped(pos, old),
            PreRemove::Beacon => self.events.push(LevelEvent::Sound {
                pos,
                sound: "minecraft:block.beacon.deactivate".into(),
                volume: 1.0,
                pitch: 1.0,
            }),
            _ => {}
        }
        if let Some(entity) = entity {
            self.spill.removed.push(([pos.x, pos.y, pos.z], entity));
        }
        neighbour_updates
    }
    /// The jukebox's `JUKEBOX_STOP_PLAY` game event and level event 1011.
    fn jukebox_stopped(&mut self, pos: BlockPos, state: BlockStateId) {
        self.events.push(LevelEvent::GameEvent {
            pos,
            event: "minecraft:jukebox_stop_play",
            state: Some(state),
            sourceless: true,
        });
        self.events.push(LevelEvent::LevelEvent {
            id: 1011,
            pos,
            data: 0,
            source: None,
        });
    }
    /// A block entity Horizon keeps as it was loaded (campfires, decorated
    /// pots, chiseled bookshelves, shelves): its items spill as vanilla's do.
    fn remove_saved_entity(
        &mut self,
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
        let Some(index) = self
            .world
            .chunks
            .get(&chunk_key)
            .and_then(|chunk| chunk.saved.as_ref())
            .and_then(|saved| saved.block_entities.iter().position(at))
        else {
            return false;
        };
        let Some(tag) = self
            .world
            .chunks
            .mutate_chunk(chunk_key, |chunk| {
                let chunk = std::sync::Arc::make_mut(chunk);
                let saved = chunk.saved.as_mut()?;
                Some(std::sync::Arc::make_mut(saved).block_entities.remove(index))
            })
            .flatten()
        else {
            return false;
        };
        if !side_effects {
            return true;
        }
        let name = self.facts.get(old).name.clone();
        let items = match removal::pre_remove(self.behaviours, old) {
            PreRemove::Contents { slots, .. } if &*name == "minecraft:decorated_pot" => {
                // Containers.dropContents reads getTheItem, which unpacks the loot table.
                let mut tag = tag;
                let mint = &self.provenance_mint;
                let items = self.items;
                super::decorated_pot::unpack_loot(
                    &mut tag,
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
                let mut items = vec![None; slots];
                items[0] =
                    horizon_client::lan::provenance::maybe_disk_codec(mint.is_some(), || {
                        tag.get("item")
                            .and_then(horizon_client::save::item_from_nbt)
                    });
                items
            }
            PreRemove::Contents { slots, .. } => {
                horizon_client::save::decode_items(tag.get("Items"), slots)
            }
            PreRemove::Campfire => horizon_client::save::decode_items(tag.get("Items"), 4),
            _ => return true,
        };
        // Read from the saved tag: taken in against this world's item prototypes.
        let mut items = items;
        horizon_client::item_data::clean_stacks(
            items.iter_mut().flatten(),
            &self.items.component_defaults,
        );
        for stack in items {
            self.drop_item_stack(pos, stack);
        }
        true
    }
    /// `Containers.dropContents` for a mod block entity that left the world
    /// during its own tick (the block broke itself): what it held spills as
    /// vanilla's `preRemoveSideEffects` would, instead of vanishing with it.
    pub(super) fn drop_lost_contents(&mut self, pos: BlockPos, items: Vec<Option<ItemStack>>) {
        for stack in items {
            self.drop_item_stack(pos, stack);
        }
    }
    /// `Containers.dropItemStack` of one slot (an empty one still draws its spot).
    fn drop_item_stack(&mut self, pos: BlockPos, stack: Option<ItemStack>) {
        let count = stack.as_ref().map_or(0, |s| s.count);
        for piece in removal::drop_item_stack(&mut self.world.random, pos, count) {
            let Some(stack) = &stack else { break };
            self.spill.spawns.push(Spawn {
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
}

impl Game<'_> {
    /// [`GameLevel::roll_block_loot`] for a roll outside a level write:
    /// `entity` is `THIS_ENTITY`'s id. With no listener it builds no level.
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
    /// The handle of `LootContextParams.THIS_ENTITY`, by its id.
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

    /// Snapshot the entity IDs currently in `self.dropped` so provenance observations find newly
    /// spawned item entities without assuming monotonic entity IDs across regions (regions
    /// allocate disjoint ID blocks, so pre-existing items from another region can have IDs above
    /// `self.next_entity`).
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

    /// Apply the shared block-drop event's item entities and experience unchanged.
    pub(super) fn spawn_block_drops(&mut self, pos: [i32; 3], dropped: BlockDrops) {
        for item in dropped.items {
            self.add_item_drop(item, Some(pos));
        }
        if dropped.experience > 0 {
            self.spawn_orbs(pos.map(|v| f64::from(v) + 0.5), dropped.experience);
        }
    }
    /// Adds a drop's item entity, with the state a drop hook set.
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
    /// Add the item entities the block behaviour spawned and follow up on the
    /// block entities it removed.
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
        retell_runs(&mut spill.spawns, &used, |used, origin, drops| {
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
            // A broken block's ORIGIN, while its drops are still together.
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
    use std::sync::Arc;

    #[test]
    fn contents_no_drop_took_spill_from_a_mods_box_only() {
        let pos = [0, 64, 0];
        let diamond = ItemStack::new("minecraft:diamond", 5);
        for (block, spilled) in [
            ("test:box", vec![diamond.clone()]),
            // A vanilla box loses them with its drop, as vanilla does.
            ("minecraft:shulker_box", Vec::new()),
        ] {
            let mut pending = Pending::default();
            pending.shulker.insert(pos, vec![(3, diamond.clone())]);
            assert_eq!(pending.take_leftover(pos, block), spilled, "{block}");
        }
    }

    #[test]
    fn provenance_clearing_pending_drops_discards_the_shulker_shell_identity() {
        use horizon_core::provenance::StackId;
        let pos = [0, 64, 0];
        let mut pending = Pending::default();
        pending.shulker_ids.insert(pos, StackId::from_raw(17));
        pending.clear(pos);
        let mut next = ItemStack::new("minecraft:shulker_box", 1);
        pending.attach(&Items::empty(), pos, &mut next);
        assert!(!next.stack_id.is_tracked());
    }

    #[test]
    fn provenance_shulker_break_preserves_typed_contents_when_copying_the_lock() {
        let pos = [0, 64, 0];
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        sword.stack_id = horizon_core::provenance::StackId::new(17, 9);
        let mut pending = Pending::default();
        pending.record(
            pos,
            &BlockEntity::Chest(vec![Some(sword.clone())]),
            "minecraft:shulker_box",
            None,
            Some(&Tag::compound([(
                "items",
                Tag::String("minecraft:tripwire_hook".into()),
            )])),
            None,
        );
        assert!(pending.copied.contains_key(&pos));
        let mut shell = ItemStack::new("minecraft:shulker_box", 1);
        pending.attach(&Items::empty(), pos, &mut shell);
        let contents = &shell.data().unwrap().container;
        assert_eq!(contents.len(), 1);
        assert!(contents[0].1.stack_id.same_id(sword.stack_id));
    }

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

    /// `Block.dropResources` builds its item entities (and samples the experience) before
    /// `BlockDropsEvent`, so the level random ends where it does without a listener; a mod that
    /// cancels gets no entities and no experience but the draws still happened; a mod that
    /// edits the amount changes only the amount.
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

    /// A mod block entity's part answers its removal as vanilla's `preRemoveSideEffects`
    /// override does: found by the entity's type, not its block, reading its attachments in
    /// place, its stacks scattered after the block entity's own; skipped under flag 256, and
    /// drawing nothing when it gives nothing back.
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
            // Each case: the entity's type, its hoard, side effects; the gold that comes out.
            let asked = HOARD_ASKED.load(Ordering::Relaxed);
            for (id, hoard, side_effects, gold) in [
                ("doubler:hoard", 5, true, 5),
                ("doubler:hoard", 5, false, 0),
                ("doubler:hoard", 0, true, 0),
                // A different declared type's removal doesn't reach `Hoard`.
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
                    // The game's own draws for what came out, from the random as it was.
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
            // Only the two `doubler:hoard` removals with side effects asked it.
            assert_eq!(HOARD_ASKED.load(Ordering::Relaxed) - asked, 2);
        });
    }

    /// `block_container_keeps_contents`: removing a kept block's mod container scatters none of
    /// its stacks (its mod carries them in `block_drops`), while a container on a block the mod
    /// didn't mark scatters them as `Containers.dropContents` does.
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

    /// A mod block entity that replaces its own block during its tick is out of the level for
    /// the call, so its removal doesn't reach its part: the part isn't asked, its attachments
    /// go with the block entity, and only its container slots come back out.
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
            // Data `[1]` makes the hoard's tick set its own block to granite.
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
    /// A block entity on a block that keeps its container's stacks replaces its own block during
    /// its tick: a replacing write, which drops nothing, as for any kept block's removal that
    /// drops nothing.
    #[test]
    #[ignore = "daily"]
    fn a_kept_block_replaced_in_its_own_tick_drops_nothing() {
        use mod_api::HostBlockStates;
        /// With data `[1]`, it replaces its own block with granite.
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

    use horizon_client::mobs::raider;

    #[test]
    fn a_used_run_is_retold_in_place() {
        let spawn = |item: &str, x: f64| Spawn {
            mint_at: None,
            random: None,
            stack: ItemStack::new(item, 1),
            pos: [x, 0.0, 0.0],
            motion: None,
            delay: 10,
        };
        let mut spawns = vec![
            spawn("minecraft:stone", 0.0),
            spawn("minecraft:sweet_berries", 1.0),
            spawn("minecraft:sweet_berries", 2.0),
            spawn("minecraft:dirt", 3.0),
        ];
        let used = [UsedDrops {
            start: 1,
            end: 3,
            pos: [4, 64, 4],
            state: BlockStateId(0),
            table: "minecraft:harvest/sweet_berry_bush",
        }];
        retell_runs(&mut spawns, &used, |used, origin, drops| {
            assert_eq!(used.table, "minecraft:harvest/sweet_berry_bush");
            assert_eq!(origin, [4.5, 64.5, 4.5]);
            assert_eq!(drops.len(), 2);
            drops.remove(0);
            drops.push(ItemStack::new("minecraft:diamond", 1));
        });
        let items: Vec<(&str, f64)> = spawns.iter().map(|s| (&*s.stack.item, s.pos[0])).collect();
        assert_eq!(
            items,
            [
                ("minecraft:stone", 0.0),
                ("minecraft:sweet_berries", 1.0),
                ("minecraft:diamond", 2.0),
                ("minecraft:dirt", 3.0),
            ]
        );
    }

    #[test]
    fn ominous_banner_survives_placement_save_and_drop() {
        let original = raider::ominous_banner();
        let Tag::Compound(components) = item_data::encode_components(&original).unwrap() else {
            panic!("banner components");
        };
        for block in ["minecraft:white_banner", "minecraft:white_wall_banner"] {
            let pos = (1, 64, 2);
            let fresh = BlockEntity::for_block(block).unwrap();
            let fresh = save::block_entity_encode::encode(pos, &fresh, block);
            let placed = block_entity_item::place(&fresh, &components, false);
            let (_, placed) = save::decode_block_entity(&placed).unwrap();
            let saved = save::block_entity_encode::encode(pos, &placed, block);
            let (_, loaded) = save::decode_block_entity(&saved).unwrap();
            let BlockEntity::Banner(banner) = &loaded else {
                panic!("placed banner");
            };
            assert_eq!(banner.layers.len(), item_data::OMINOUS_LAYERS.len());
            let mut pending = Pending::default();
            pending.record([pos.0, pos.1, pos.2], &loaded, block, None, None, None);
            let mut dropped = ItemStack::new("minecraft:white_banner", 1);
            pending.attach(&Items::empty(), [pos.0, pos.1, pos.2], &mut dropped);
            assert!(dropped.data().unwrap().ominous_banner);
            assert!(horizon_client::banner::tooltip_layers(&dropped).is_empty());
            assert_eq!(
                horizon_client::item_tooltip::name_line(&dropped, &|_| None),
                "Ominous Banner"
            );
            assert_eq!(
                horizon_client::item_tooltip::rarity(&dropped, "common"),
                "uncommon"
            );
            assert_eq!(
                item_data::encode_components(&dropped),
                Some(Tag::Compound(components.clone()))
            );
        }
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
            // Positive name-copy and unnamed controls precede the assigned case.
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
mod split_drop_copy_tests {
    use super::*;

    fn named(name: &str) -> Compound {
        let mut patch = Compound::new();
        patch.insert("minecraft:custom_name".into(), Tag::String(name.into()));
        patch
    }
    fn names(stacks: &[ItemStack]) -> Vec<(u32, Option<String>)> {
        stacks
            .iter()
            .map(|s| {
                let name = s.data().and_then(|d| d.custom_name.as_ref());
                (s.count, name.map(|t| format!("{t:?}")))
            })
            .collect()
    }

    /// A table giving 65 player heads copies the head's components onto that
    /// one result before `LootTable.createStackSplitter` cuts it into 64 + 1,
    /// so both pieces carry them.
    #[test]
    fn every_piece_of_a_split_drop_carries_the_copied_components() {
        let at = [1, 2, 3];
        let items = Items::empty();
        let mut pending = Pending::default();
        pending.copied.insert(
            at,
            ("minecraft:player_head".to_owned(), named("Steve's head")),
        );
        let raw = vec![ItemStack::new("minecraft:player_head", 65)];
        let dropped = pending.attach_and_split(&items, at, raw);
        let got = names(&dropped);
        assert_eq!(got.iter().map(|(c, _)| *c).collect::<Vec<_>>(), [64, 1]);
        assert!(got.iter().all(|(_, n)| n.is_some()), "{got:?}");
    }

    /// `DecoratedPotBlock`'s table copies the pot's decorations onto its one
    /// result, and only once: a pot with sherds drops with all four.
    #[test]
    fn a_broken_pot_drops_with_its_four_decorations() {
        let at = [1, 2, 3];
        let items = Items::empty();
        let mut pending = Pending::default();
        let sherd = |id: &str| Some(ItemStack::new(id, 1));
        let sides = [
            sherd("minecraft:angler_pottery_sherd"),
            sherd("minecraft:brick"),
            sherd("minecraft:skull_pottery_sherd"),
            sherd("minecraft:heart_pottery_sherd"),
        ];
        pending.pot.insert(at, sides.clone());
        let raw = vec![ItemStack::new("minecraft:decorated_pot", 1)];
        let dropped = pending.attach_and_split(&items, at, raw);
        assert_eq!(dropped.len(), 1);
        let kept = dropped[0]
            .data()
            .and_then(|d| d.pot_decorations.as_deref())
            .expect("the pot's decorations");
        assert_eq!(kept, &sides);
    }

    /// A shulker box's contents go on the first box of the roll and no other.
    #[test]
    fn a_shulker_box_s_contents_arrive_once() {
        let at = [1, 2, 3];
        let items = Items::empty();
        let mut pending = Pending::default();
        let contents = vec![(0, ItemStack::new("minecraft:diamond", 3))];
        pending.shulker.insert(at, contents.clone());
        let raw = vec![
            ItemStack::new("minecraft:shulker_box", 1),
            ItemStack::new("minecraft:shulker_box", 1),
        ];
        let dropped = pending.attach_and_split(&items, at, raw);
        let held: Vec<_> = dropped
            .iter()
            .map(|s| s.data().map_or(0, |d| d.container.len()))
            .collect();
        assert_eq!(held, [1, 0]);
        assert_eq!(dropped[0].data().unwrap().container, contents);
    }

    /// Two separate results of the same item in one roll: as on main, the copy
    /// goes on the first only, and the second keeps its own components.
    #[test]
    fn a_second_result_of_the_same_item_keeps_its_own_components() {
        let at = [1, 2, 3];
        let items = Items::empty();
        let mut pending = Pending::default();
        pending.copied.insert(
            at,
            ("minecraft:player_head".to_owned(), named("Steve's head")),
        );
        let mut fixed = ItemStack::new("minecraft:player_head", 1);
        fixed.data_mut().custom_name = Some(Tag::String("Alex's head".into()));
        let expected_fixed = names(std::slice::from_ref(&fixed));
        let raw = vec![ItemStack::new("minecraft:player_head", 1), fixed];
        let dropped = pending.attach_and_split(&items, at, raw);
        assert_eq!(dropped.len(), 2);
        assert!(names(&dropped[..1])[0].1.is_some());
        assert_ne!(names(&dropped[..1]), expected_fixed);
        assert_eq!(names(&dropped[1..]), expected_fixed);
    }
}

#[cfg(test)]
mod saved_sherd_tests {
    use super::Pending;
    use crate::game::game_tests::tests::server_game;
    use horizon_client::items::ItemStack;

    /// A saved pot's sherd template is taken in against the world's item
    /// prototypes when it drops as a sherd, so it stacks with the sherds in
    /// play; the saved block entity and an intact pot's decorations keep the
    /// template as written.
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
