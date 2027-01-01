//! Item-moving blocks: `HopperBlockEntity` (push, pull, item entities,
//! transfer cooldowns), `DispenserBlock` / `DropperBlock.dispenseFrom` with
//! the vanilla dispense behaviours Horizon has entities for, and container
//! comparator signals (`AbstractContainerMenu.getRedstoneSignalFromContainer`).
mod loot_access;
use super::{Game, composter::is_composter, spill};
use crate::game::block_entity_ticks::write_in_place;
use horizon_core::nbt::Tag;
use mod_api::__private::game::*;

pub(in crate::game) mod cauldron_contents;
mod crafter;
pub(in crate::game) mod native_energy;
pub(in crate::game) mod native_fluids;
pub(in crate::game) mod native_items;
mod screen;
use horizon_client::{
    Result,
    block_contact::sweep_movement_segments,
    containers::{BlockEntity, ENDER_CHEST, HOPPER_SLOTS, ModContainer},
    fast_hash::FxHashMap,
    items::{ItemStack, Items},
    mobs::Mob,
    save,
    world::World,
};
use horizon_core::{
    geometry::{Aabb, Direction, Vec3, sweep_intersected_blocks},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::{
    entity_move::MovementRecord,
    level::{Behaviours, LevelAccess},
    registry::BlockStateId,
};
use mod_api::{
    self, BlockSide, Capability, ENTITY_AUTOMATION, EntityRef, ItemResource, ResourceHandler,
};
use std::{borrow::Cow, sync::Arc};

type Pos = (i32, i32, i32);

/// What item automation reaches among the entities at its target (`ENTITY_AUTOMATION`).
enum AutomationEntity {
    /// A container entity the game answers for, by id: reached as a vanilla container.
    Container(u32),
    /// An entity a mod's provider answers for, with its handler.
    Part(EntityRef, Capability<dyn ResourceHandler<ItemResource>>),
}

/// A block or entity destination, reached through its slots or a mod's handler.
enum ContainerTarget<'a> {
    View(&'a View),
    Part(Capability<dyn ResourceHandler<ItemResource>>),
}

/// `HopperBlockEntity` transient state (`TransferCooldown`, `tickedGameTime`).
#[derive(Clone, Copy, Debug)]
pub(super) struct HopperState {
    pub(super) cooldown: i32,
    ticked: i64,
}
impl Default for HopperState {
    fn default() -> Self {
        Self {
            cooldown: -1,
            ticked: 0,
        }
    }
}

impl HopperState {
    /// A transferred holder keeps its cooldown and starts with a fresh ticker timestamp.
    pub(super) fn with_cooldown(cooldown: i32) -> Self {
        Self {
            cooldown,
            ticked: 0,
        }
    }

    /// `HopperBlockEntity.loadAdditional`: only the cooldown is saved; the
    /// last tick time starts at zero for the new block entity.
    pub(super) fn load(tag: &horizon_core::nbt::Tag) -> Self {
        let canonical = horizon_client::block_entity_nbt::canonical(tag);
        let cooldown = match canonical.as_ref().and_then(|t| t.get("TransferCooldown")) {
            Some(horizon_core::nbt::Tag::Int(value)) => *value,
            _ => -1,
        };
        Self::with_cooldown(cooldown)
    }
}

impl Game<'_> {
    pub(super) fn hopper_cooldown(&self, pos: Pos) -> i32 {
        // Kept, and saved, at the stored position: `pos` may name any alias.
        let pos = self.world.block_entities.stored(pos);
        self.block_activity.hoppers.get(&pos).map_or_else(
            || {
                self.world
                    .chunks
                    .get(&(pos.0 >> 4, pos.2 >> 4))
                    .and_then(|c| c.saved.as_deref())
                    .and_then(|s| s.block_entity_sources.iter().find(|(p, _)| *p == pos))
                    .map_or(-1, |(_, tag)| HopperState::load(tag).cooldown)
            },
            |s| s.cooldown,
        )
    }
}

include!("containers.rs");

impl Game<'_> {
    pub(super) fn containers(&self) -> Containers<'_> {
        Containers {
            world: &self.world,
            behaviours: self.res.behaviours(),
            items: self.items(),
            loop_context: &self.loop_context,
            registry: &self.pack.assets.registry,
            brewing: Some(&self.stations().brewing),
            mobs: &self.mobs,
        }
    }
    pub(super) fn block_can_place(&self, pos: [i32; 3], slot: usize, stack: &ItemStack) -> bool {
        if slot == 0 && self.pot_data(pos).is_some() {
            return true;
        }
        let containers = self.containers();
        let Some(view) = containers.view((pos[0], pos[1], pos[2]), false) else {
            return false;
        };
        view.kind == Kind::Shulker || containers.can_place(&view, slot, stack)
    }
    fn slot_mut_at(&mut self, view: &View, slot: usize) -> Option<&mut Option<ItemStack>> {
        let (pos, i) = view.locate(slot)?;
        let entity = self.world.block_entities.get_mut(&pos)?;
        // A mod's slots grow to its container's count when first used.
        if let BlockEntity::Mod(m) = entity
            && m.items.len() <= i
        {
            m.items.resize(view.len(), None);
        }
        entity.slots_mut().get_mut(i)
    }
    /// `BlockEntity.setChanged` for every block entity of a container.
    fn view_changed(&mut self, view: &View) {
        // A composter's containers change its block state instead.
        if let Kind::Composter(_) = view.kind {
            return;
        }
        for &(pos, _) in &view.parts {
            self.container_changed(pos);
            self.post_shelf_activation(pos);
        }
    }
    /// `ShelfBlockEntity.setChanged` posts BLOCK_ACTIVATE for the no-argument call.
    pub(super) fn post_shelf_activation(&mut self, pos: Pos) {
        if matches!(
            self.world.block_entities.get(&pos),
            Some(BlockEntity::Shelf(_))
        ) {
            let state = self.world.block(pos.0, pos.1, pos.2);
            self.post_block_game_event(
                "minecraft:block_activate",
                [pos.0, pos.1, pos.2],
                None,
                Some(state),
            );
        }
    }
    pub(super) fn notify_contents_changed(&mut self, pos: Pos) {
        if mod_api::__private::has_scoped_hook(mod_api::HookId::ContentsChanged)
            && let Some(level) = self.native_level_here()
        {
            let at = BlockPos::new(pos.0, pos.1, pos.2);
            self.native_contents_changed(level, at, self.world.block(pos.0, pos.1, pos.2));
        }
    }
    /// Hopper and furnace writes that skip `BlockEntity.setChanged` still
    /// reach hooks, sleeping hoppers and chunk saves.
    pub(super) fn container_written_without_signal(&mut self, pos: Pos) {
        self.notify_contents_changed(pos);
        self.mark_container_dirty(pos);
    }
    /// `BlockEntity.setChanged` at `pos`: comparators re-read the container.
    pub(super) fn container_changed(&mut self, pos: Pos) {
        if pos.1 == super::minecarts::CART_KEY_Y {
            return;
        }
        self.notify_contents_changed(pos);
        let entity = self.world.block_entities.get(&pos);
        // A double chest's halves are 27-slot chest block entities. A hopper (5), dropper (9)
        // or another container cannot pair; a missing entity is left to `chest_partner` as
        // before, so a chest state without its entity still notifies the other half.
        let possible_half = !matches!(entity, Some(e) if e.slots().len() != 27);
        match entity {
            Some(BlockEntity::ChiseledBookshelf(_)) => self.chiseled_bookshelf_synced(pos),
            Some(BlockEntity::Shelf(_)) => self.mark_block_entity_updated(pos),
            _ => {}
        }
        // A double chest's other half changes with it. Most containers have none, so the
        // common case does not build a list for the one position it changes.
        let other = possible_half.then(|| self.chest_other_half(pos)).flatten();
        self.container_changed_at(pos);
        if let Some(other) = other {
            self.container_changed_at(other);
        }
    }
    fn mark_container_dirty(&mut self, pos: Pos) {
        // A hopper asleep below reads this container.
        self.world.block_entities.wake_below(&pos);
        self.world.mark_dirty((pos.0 >> 4, pos.2 >> 4));
    }
    /// [`Self::container_changed`] at one position: the chunk is modified and the
    /// container's comparators re-read it.
    pub(super) fn container_changed_at(&mut self, pos: Pos) {
        self.mark_container_dirty(pos);
        self.with_level(|b, level, ticks| {
            b.container_changed(level, ticks, BlockPos::new(pos.0, pos.1, pos.2))
        });
    }
    /// `HopperBlockEntity.tryMoveInItem`.
    fn try_move_in_item(
        &mut self,
        from_hopper: Option<Pos>,
        view: &View,
        stack: ItemStack,
        slot: usize,
    ) -> Option<ItemStack> {
        let (rest, moved) = self.move_in_item(from_hopper, view, stack, slot);
        if moved {
            self.view_changed(view);
            // JukeboxBlockEntity.setTheItem through a hopper's or a dropper's
            // transfer: the disc it lands on starts playing.
            if view.kind == Kind::Jukebox {
                let (x, y, z) = view.parts[0].0;
                self.jukebox_inserted([x, y, z]);
            }
        }
        rest
    }
    /// `tryMoveInItem` before its `setChanged`: the remainder, and whether
    /// anything moved.
    fn move_in_item(
        &mut self,
        from_hopper: Option<Pos>,
        view: &View,
        mut stack: ItemStack,
        slot: usize,
    ) -> (Option<ItemStack>, bool) {
        let c = self.containers();
        if !c.can_place(view, slot, &stack) {
            return (Some(stack), false);
        }
        self.unpack_inventory_slot(view, slot);
        let was_empty = self.inventory_is_empty(view);
        let c = self.containers();
        let vanilla_max = c.max_stack(&stack);
        let override_limit = view
            .locate(slot)
            .and_then(|(pos, _)| c.world.container_stack_limit(pos));
        let restricted = override_limit.is_some_and(|limit| limit < vanilla_max);
        let max = override_limit.map_or(vanilla_max, |limit| vanilla_max.min(limit));
        if restricted && max == 0 {
            return (Some(stack), false);
        }

        let mut success = false;
        let mut filled_empty = false;
        let pot_slot = view.kind == Kind::Pot;
        let mut pot = if pot_slot {
            let pos = view.parts[0].0;
            let Some(tag) = spill::saved_entity(&self.world, [pos.0, pos.1, pos.2])
                .or_else(|| self.pot_data([pos.0, pos.1, pos.2]))
            else {
                return (Some(stack), false);
            };
            let item = self.pot_item_for_transfer(&tag);
            Some((tag, item))
        } else {
            None
        };
        // Quarantine keeps a held stack as it is: nothing merges into it.
        let c = self.containers();
        let held = match &pot {
            Some((_, item)) => item.as_ref(),
            None => c.get(view, slot),
        }
        .is_some_and(|current| self.quarantine_holds(current));
        if held {
            return (Some(stack), false);
        }
        let target = if let Some((_, item)) = &mut pot {
            item
        } else {
            let Some(target) = self.slot_mut_at(view, slot) else {
                return (Some(stack), false);
            };
            target
        };
        // An empty stack a mod left in its slot: the slot is free (`isEmpty`).
        if target.as_ref().is_some_and(|s| s.count == 0) {
            *target = None;
        }
        match target {
            None => {
                // HopperBlockEntity.setItem limits the accepted stack, then
                // tryMoveInItem consumes the input even when it exceeded that limit.
                let count = stack.count.min(max);
                let mut inserted = stack.clone();
                inserted.count = count;
                stack.count = if restricted { stack.count.saturating_sub(max) } else { 0 };
                if pot_slot && stack.count > 0 {
                    inserted.stack_id = horizon_core::provenance::StackId::NONE;
                }
                *target = Some(inserted);
                success = true;
                filled_empty = true;
            }
            Some(current)
                // HopperBlockEntity.canMergeItems
                if current.count <= max && current.same_item_same_components(&stack) =>
            {
                let space = max.saturating_sub(current.count);
                let count = stack.count.min(space);
                stack.count -= count;
                current.count += count;
                success = count > 0;
            }
            Some(_) => {}
        }
        if success && let Some((mut tag, item)) = pot {
            let pos = view.parts[0].0;
            self.pot_store(pos, &mut tag, item);
        }
        // tryMoveInItem's setItem on an empty slot: AbstractFurnaceBlockEntity.setItem restarts
        // the cooking for a new input (a merge only grows the stack, and keeps it).
        let recipes = world_recipes!(self);
        if filled_empty
            && let Some((pos, 0)) = view.locate(slot)
            && let Some(BlockEntity::Furnace(furnace)) = self.world.block_entities.get_mut(&pos)
        {
            use horizon_client::furnace::FurnaceCooking;
            let input = furnace.items[0].take();
            furnace.set_input(&self.loop_context, recipes, world_items!(self), input);
        }
        if success && was_empty && view.kind == Kind::Hopper {
            let dest = view.parts[0].0;
            let from_ticked = from_hopper.and_then(|p| {
                self.block_activity
                    .hoppers
                    .get(&self.world.block_entities.stored(p))
                    .map(|h| h.ticked)
            });
            let state = self
                .block_activity
                .hoppers
                .entry(self.world.block_entities.stored(dest))
                .or_default();
            if state.cooldown <= 8 {
                let skip = i32::from(from_ticked.is_some_and(|t| state.ticked >= t));
                state.cooldown = 8 - skip;
            }
        }
        ((stack.count > 0).then_some(stack), success)
    }
    /// `HopperBlockEntity.addItem(from, container, stack, direction)`; the remainder.
    fn add_item(
        &mut self,
        from_hopper: Option<Pos>,
        view: &View,
        stack: ItemStack,
        face: Option<Direction>,
    ) -> Option<ItemStack> {
        if let Kind::Composter(_) = view.kind {
            let (x, y, z) = view.parts[0].0;
            return self.composter_container_insert([x, y, z], stack, face == Some(Direction::Up));
        }
        let mut rest = Some(stack);
        for slot in view.slots_to_add_iter(face) {
            let Some(stack) = rest.take() else { break };
            rest = self.try_move_in_item(from_hopper, view, stack, slot);
        }
        rest
    }
    /// One item of `stack` for a move that leaves the rest behind. Only a whole stack takes
    /// its ID along: two stacks never share one.
    pub(in crate::game) fn one_of(stack: &ItemStack) -> ItemStack {
        let mut one = stack.clone();
        one.count = 1;
        if stack.count > 1 {
            one.stack_id = horizon_core::provenance::StackId::NONE;
        }
        one
    }
    /// One item of the stack in a player's hand, for a block that takes one. A creative hand
    /// keeps its stack, and the ID with it.
    pub(in crate::game) fn one_from_hand(&self, stack: &ItemStack) -> ItemStack {
        let mut one = Self::one_of(stack);
        if self.creative {
            one.stack_id = horizon_core::provenance::StackId::NONE;
        }
        one
    }
    /// Whether quarantine holds a stack that the block at `pos` keeps.
    pub(in crate::game) fn quarantine_holds_in_block(&self, pos: [i32; 3]) -> bool {
        let Some(ledger) = (self.lan.as_ref()).and_then(|host| host.hub.provenance_host()) else {
            return false;
        };
        if !ledger.held_items() {
            return false;
        }
        let entity = self.world.block_entities.get(&(pos[0], pos[1], pos[2]));
        // A decorated pot keeps its stack in its saved data.
        let pot =
            spill::saved_entity(&self.world, pos).and_then(|tag| self.pot_item_for_transfer(&tag));
        entity.is_some_and(|entity| entity.contents().iter().any(|stack| ledger.holds(stack)))
            || pot.is_some_and(|stack| ledger.holds(&stack))
    }
    /// Remove one item from a slot (`removeItem(slot, 1)`).
    fn take_one(&mut self, view: &View, slot: usize) -> Option<ItemStack> {
        if view.kind == Kind::Pot {
            return self.pot_take_one(view.parts[0].0);
        }
        // Quarantine keeps a held stack as it is: automation takes nothing from it.
        if self
            .containers()
            .get(view, slot)
            .is_some_and(|stack| self.quarantine_holds(stack))
        {
            return None;
        }
        let target = self.slot_mut_at(view, slot)?;
        let current = target.as_mut().filter(|s| s.count > 0)?;
        let one = Self::one_of(current);
        current.count -= 1;
        if current.count == 0 {
            *target = None;
        }
        Some(one)
    }
    /// `ContainerSingleItem.removeItem(0, 1)` on a decorated pot's saved slot.
    fn pot_take_one(&mut self, pos: Pos) -> Option<ItemStack> {
        self.pot_take_amount(pos, 1)
    }
    /// Up to `amount` from a decorated pot's saved slot. A partial take leaves
    /// the remaining stack's provenance identity in the pot, matching `one_of`.
    pub(super) fn pot_take_amount(&mut self, pos: Pos, amount: u32) -> Option<ItemStack> {
        if amount == 0 {
            return None;
        }
        let mut tag = spill::saved_entity(&self.world, [pos.0, pos.1, pos.2])?;
        let mut item = self.pot_item_for_transfer(&tag)?;
        if item.count == 0 || self.quarantine_holds(&item) {
            return None;
        }
        let take = amount.min(item.count);
        let mut out = item.clone();
        out.count = take;
        if take < item.count {
            out.stack_id = horizon_core::provenance::StackId::NONE;
        }
        item.count -= take;
        self.pot_store(pos, &mut tag, (item.count > 0).then_some(item));
        Some(out)
    }
    /// Undo `pot_take_one` after a failed move.
    fn pot_put_back(&mut self, pos: Pos, one: ItemStack) {
        let Some(mut tag) = spill::saved_entity(&self.world, [pos.0, pos.1, pos.2]) else {
            return;
        };
        let item = match self.pot_item_for_transfer(&tag) {
            Some(mut current) => {
                current.count += one.count;
                current
            }
            None => one,
        };
        self.pot_store(pos, &mut tag, Some(item));
    }
    pub(super) fn pot_item_for_transfer(&self, tag: &Tag) -> Option<ItemStack> {
        horizon_client::lan::provenance::maybe_disk_codec(self.provenance_on(), || {
            pot_item(tag, self.items())
        })
    }

    /// Write a pot's saved item slot, keeping the tag's other metadata.
    pub(super) fn pot_store(&mut self, pos: Pos, tag: &mut Tag, item: Option<ItemStack>) {
        let provenance = self.provenance_on();
        if let Tag::Compound(map) = tag {
            match item {
                Some(item) => {
                    map.insert(
                        "item".into(),
                        horizon_client::lan::provenance::maybe_disk_codec(provenance, || {
                            save::item_to_nbt(&item)
                        }),
                    );
                }
                None => {
                    map.remove(&"item".into());
                }
            }
        }
        spill::put_saved_entity(&mut self.world, [pos.0, pos.1, pos.2], tag.clone());
        self.mark_block_entity_updated(pos);
    }
    /// Undo `take_one` after a failed move.
    fn put_back(&mut self, view: &View, slot: usize, one: ItemStack) {
        if view.kind == Kind::Pot {
            self.pot_put_back(view.parts[0].0, one);
            return;
        }
        if let Some(target) = self.slot_mut_at(view, slot) {
            match target {
                Some(current) => current.count += one.count,
                None => *target = Some(one),
            }
        }
    }

    // ---- dispensers and droppers ----

    /// `DispenserBlock.dispenseFrom` / `DropperBlock.dispenseFrom`.
    pub(super) fn dispense_from(&mut self, pos: BlockPos, state: BlockStateId) -> Result<()> {
        let key = (pos.x, pos.y, pos.z);
        let name = self.res.facts().get(state).name.clone();
        if horizon_client::block_entity_types::factory_acts_as(&name) == "minecraft:crafter" {
            return self.crafter_dispense(pos, state);
        }
        let dropper = &*name == "minecraft:dropper";
        if !dropper && &*name != "minecraft:dispenser" {
            return Ok(());
        }
        let Some(view) = self.containers().view(key, false) else {
            return Ok(());
        };
        self.unpack_loot(super::container_loot::LootTarget::Block(key), None);
        // DispenserBlockEntity.getRandomSlot
        let mut slot = None;
        let mut odds = 1;
        for i in 0..view.len() {
            if self.containers().get(&view, i).is_some() {
                if self.world.random.next_int_bound(odds).unwrap_or(1) == 0 {
                    slot = Some(i);
                }
                odds += 1;
            }
        }
        let Some(slot) = slot else {
            self.dispenser_event(1001, key, 0);
            // 26.4 `DispenserBlock.dispenseFrom` emits BLOCK_ACTIVATE on an empty
            // dispense for droppers too.
            self.post_block_game_event(
                "minecraft:block_activate",
                [pos.x, pos.y, pos.z],
                None,
                Some(state),
            );
            return Ok(());
        };
        let Some(facing) = self
            .containers()
            .prop(state, "facing")
            .and_then(dir_from_name)
        else {
            return Ok(());
        };
        let Some(stack) = self.containers().get(&view, slot).cloned() else {
            return Ok(());
        };
        if self.quarantine_holds(&stack) {
            self.dispenser_event(1001, key, 0);
            return Ok(());
        }
        let slot_id = Some(slot as u16);
        let remaining = if dropper {
            let methods = self.dropper_methods();
            self.run_dispense_methods(key, facing, stack, slot_id, &methods)?
        } else {
            self.dispense_item_from(key, facing, stack, slot_id)?
        };
        if let Some(entry) = self.slot_mut_at(&view, slot) {
            *entry = remaining;
        }
        self.container_changed(key);
        Ok(())
    }

    /// `InsertIntoContainerDispenseBehavior.execute`: no destination passes
    /// through, a destination that refuses the item stops the list silently.
    pub(super) fn dispenser_insert(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
        slot: Option<u16>,
    ) -> super::dispenser::DispenseResult {
        use super::dispenser::{DispenseResult::*, shrink};
        let target = offset(pos, facing);
        let side = facing.opposite();
        let result = self.with_container_at(target, side, |game, into| match into {
            ContainerTarget::View(into) => {
                if game
                    .add_item(None, into, Self::one_of(&stack), Some(side))
                    .is_some()
                {
                    return Stop(stack.clone());
                }
                game.view_changed(into);
                Success(shrink(stack.clone()))
            }
            ContainerTarget::Part(part) => {
                let (Some(slot), Some(view)) = (slot, game.containers().view(pos, false)) else {
                    return Stop(stack.clone());
                };
                let slot = usize::from(slot);
                // An earlier action can edit the stack before passing it on.
                // Reserve from that remainder, including on a refused insert.
                let Some(entry) = game.slot_mut_at(&view, slot) else {
                    return Stop(stack.clone());
                };
                *entry = Some(stack.clone());
                let at = [target.0, target.1, target.2];
                game.dropper_into_part(&part, &stack, at, &view, slot);
                // The transaction already updated the source. A commit callback
                // may have changed it again before returning.
                Success(game.containers().get(&view, slot).cloned())
            }
        });
        result.unwrap_or(Pass(stack))
    }
}

// ---- hopper, dispenser and dropper screens ----

/// Which machine screen the open container uses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Hopper,
    Dispenser,
    Dropper,
}

impl Game<'_> {
    pub(super) fn machine_layout_selector(&self) -> Option<bool> {
        self.machine_screen().map(|s| s == Screen::Hopper)
    }
    fn machine_screen(&self) -> Option<Screen> {
        let key = self.container?;
        // A mod's screen over a hopper or dispenser menu lays out its own slots.
        if self.native_screen_inventory_y().is_some() {
            return None;
        }
        // A server's menu shows by its type, whatever block (or minecart) holds it.
        if let Some(menu) = self.remote_menu_type() {
            return match menu {
                "minecraft:hopper" => Some(Screen::Hopper),
                "minecraft:generic_3x3" => Some(Screen::Dispenser),
                _ => None,
            };
        }
        if key.1 == super::minecarts::CART_KEY_Y {
            return (self.open_cart_kind() == Some(super::minecarts::CartKind::Hopper))
                .then_some(Screen::Hopper);
        }
        let state = self.world.block(key.0, key.1, key.2);
        match &*self.res.facts().get(state).name {
            "minecraft:hopper" => Some(Screen::Hopper),
            "minecraft:dispenser" => Some(Screen::Dispenser),
            "minecraft:dropper" => Some(Screen::Dropper),
            _ => None,
        }
    }
    /// `imageHeight` of the open screen (HopperScreen is 133 tall).
    pub(super) fn screen_height(&self) -> f32 {
        if let Some(height) = self.native_screen_height() {
            return height;
        }
        if self
            .station
            .as_ref()
            .is_some_and(|s| s.kind == super::stations::Kind::Beacon)
        {
            return super::beacon::HEIGHT;
        }
        if let Some(rows) = self.chest_rows() {
            // ContainerScreen: 114 + 18 per row.
            return 114.0 + rows as f32 * 18.0;
        }
        if self.container_block_is_shulker() {
            return 167.0;
        }
        if self.machine_screen() == Some(Screen::Hopper) {
            133.0
        } else {
            166.0
        }
    }
    /// HopperMenu / DispenserMenu slot layouts; None for other screens.
    pub(super) fn machine_slot_position(&self, i: usize) -> Option<(f32, f32)> {
        let screen = self.machine_screen()?;
        let inventory_y = if screen == Screen::Hopper { 51.0 } else { 84.0 };
        Some(match i {
            0..9 => (8.0 + i as f32 * 18.0, inventory_y + 58.0),
            9..36 => (
                8.0 + ((i - 9) % 9) as f32 * 18.0,
                inventory_y + ((i - 9) / 9) as f32 * 18.0,
            ),
            300..500 if screen == Screen::Hopper => (44.0 + (i - 300) as f32 * 18.0, 20.0),
            300..500 => (
                62.0 + ((i - 300) % 3) as f32 * 18.0,
                17.0 + ((i - 300) / 3) as f32 * 18.0,
            ),
            _ => return None,
        })
    }
}

include!("hopper.rs");

#[cfg(test)]
mod brewing_fuel_transfer_tests;
#[cfg(test)]
mod can_take_tests;
#[cfg(test)]
mod capacity_tests;
#[cfg(test)]
mod contents_changed_tests;
#[cfg(test)]
mod faces_follow_facing_tests;
#[cfg(test)]
mod furnace_fuel_transfer_tests;
#[cfg(test)]
#[path = "hopper_cart_rider_tests.rs"]
mod hopper_cart_rider_tests;
#[cfg(test)]
mod hopper_cart_transfer_tests;
#[cfg(test)]
mod item_column_tests;
#[cfg(test)]
#[path = "machines_chest_cat_tests.rs"]
mod machines_chest_cat_tests;
#[cfg(test)]
mod mod_container_tests;
#[cfg(test)]
mod part_front_tests;
#[cfg(test)]
#[path = "pot_capability_tests.rs"]
mod pot_capability_tests;
#[cfg(test)]
mod pot_hopper_insertion_tests;
#[cfg(test)]
#[path = "machines_pot_signal_tests.rs"]
mod pot_signal_tests;
#[cfg(test)]
mod prepare_block_craft_tests;
#[cfg(test)]
mod stack_size_tests;
#[cfg(test)]
mod tank_reopen_tests;
#[cfg(test)]
mod tests;
