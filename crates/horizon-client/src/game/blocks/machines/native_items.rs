//! The game's own item capability (`mod_api::ITEMS`, NeoForge's `Capabilities.Item.BLOCK`):
//! container slots, the composter's state-backed input/output, and a decorated pot's saved
//! one-slot stack, by the rules hoppers follow.
//! Side-local slots are numbered from zero. It acts where the world is simulated, never on
//! a client's copy, and only on the level in place.
use super::{Game, Kind, Pos, Slots, View};
use crate::game::transactions::After;
use horizon_client::containers::ENDER_CHEST;
use horizon_client::items::ItemStack;
use horizon_core::geometry::Direction;
use mod_api::__private::game::CapabilityChecked;
use mod_api::{BlockSide, LevelRef, Transaction};

impl View {
    /// Composter capability ports keep one slot as their level changes; hopper views retain
    /// vanilla's level-dependent slot enumeration.
    fn capability_slots(&self, face: Option<Direction>) -> Slots<'_> {
        if matches!(self.kind, Kind::Composter(_) | Kind::Pot) {
            Slots::Range(0..1)
        } else {
            self.slots_for_face_iter(face)
        }
    }

    /// Canonical backing identity for side-local `slot` reached through `face`: the owning
    /// block entity's position and local slot index, a decorated pot's one slot included.
    /// Composters have no block entity and build their container per access, so they return
    /// `None` on every face.
    fn slot_backing(
        &self,
        level: LevelRef,
        face: Option<Direction>,
        slot: usize,
    ) -> Option<mod_api::StorageSlot> {
        if matches!(self.kind, Kind::Composter(_)) {
            return None;
        }
        let view_slot = self.capability_slots(face).nth(slot)?;
        let (pos, slot) = self.locate(view_slot)?;
        Some(mod_api::StorageSlot {
            level,
            pos: [pos.0, pos.1, pos.2],
            slot,
        })
    }
}

/// Read-only presence query for `mod_api::ITEMS` at `pos` on `side`.
/// Returns `None` when `pos` is outside world bounds or its chunk is not loaded (never loads
/// chunks), `Some(true)` when a resident mod or built-in provider offers an item handler,
/// and `Some(false)` when `pos` is resident with no provider.
pub(in crate::game) fn world_has_item_capability(
    world: &horizon_client::world::World,
    registry: &horizon_world::registry::BlockRegistry,
    api_level: Option<LevelRef>,
    level_host: &dyn mod_api::LevelHost,
    pos: [i32; 3],
    side: Option<Direction>,
) -> Option<bool> {
    let [x, y, z] = pos;
    if !(-30_000_000..30_000_000).contains(&x)
        || !(-30_000_000..30_000_000).contains(&z)
        || !world.is_loaded_at(x, y, z)
    {
        return None;
    }
    let engine_state = world.block(x, y, z);
    let api_state: mod_api::BlockState =
        crate::game::api_values::TryIntoApi::try_into_api(&engine_state).ok()?;
    let block_name = &registry.state(engine_state)?.name;
    let key = (x, y, z);
    let entity = world.block_entities.get(&key).filter(|entity| {
        !matches!(entity, horizon_client::containers::BlockEntity::Mod(m) if m.id().is_empty())
    });
    let block_entity_kind =
        entity.map(|entity| horizon_client::save::block_entity_id(entity, block_name));
    let block_entity_ref = entity.and_then(|_| {
        let level = api_level?;
        let generation = world.block_entities.generation(&key)?;
        Some(mod_api::__private::game::block_entity_ref(
            level, pos, generation,
        ))
    });
    Some(mod_api::__private::has_block_capability(
        &mod_api::ITEMS,
        level_host,
        api_level,
        pos,
        side,
        api_state,
        block_name,
        block_entity_kind,
        block_entity_ref,
        || {
            builtin_has_item_capability(
                world,
                registry,
                block_name,
                engine_state,
                entity,
                pos,
                side,
            )
        },
    ))
}

fn builtin_has_item_capability(
    world: &horizon_client::world::World,
    registry: &horizon_world::registry::BlockRegistry,
    block_name: &str,
    engine_state: horizon_world::registry::BlockStateId,
    entity: Option<&horizon_client::containers::BlockEntity>,
    pos: [i32; 3],
    side: Option<Direction>,
) -> bool {
    if super::is_composter(horizon_client::block_entity_types::acts_as(
        block_name,
        registry.template(block_name),
    )) {
        let has_level = registry
            .state(engine_state)
            .and_then(|s| s.properties.get("level"))
            .and_then(|l| l.parse::<u8>().ok())
            .is_some();
        return has_level && matches!(side, None | Some(Direction::Up | Direction::Down));
    }
    if block_name == "minecraft:decorated_pot" {
        // Every side answers, like vanilla hoppers. Pending loot answers nothing
        // until unpacked, matching `saved_pot_view`.
        return !crate::game::spill::saved_entity(world, pos).is_some_and(|tag| {
            matches!(
                tag.get("LootTable"),
                Some(horizon_core::nbt::Tag::String(_))
            )
        });
    }
    let Some(entity) = entity else {
        return false;
    };
    if let horizon_client::containers::BlockEntity::Mod(_) = entity {
        return world
            .block_entities
            .mod_container(engine_state.0)
            .is_some_and(|c| c.slots > 0);
    }
    block_name != ENDER_CHEST && !entity.slots().is_empty()
}

impl Game<'_> {
    /// Vanilla containers and `WorldlyContainerHolder`s keep their direct automation path.
    /// This owner check borrows storage; it never builds a container view on the tick path.
    pub(super) fn vanilla_automation_container(&self, pos: Pos) -> bool {
        use horizon_client::containers::BlockEntity;
        match self.world.block_entities.get(&pos) {
            Some(
                BlockEntity::Mod(_)
                | BlockEntity::Beehive(_)
                | BlockEntity::Campfire(_)
                | BlockEntity::Brushable(_)
                | BlockEntity::EndPortal,
            ) => false,
            entity => {
                let state = self.world.block(pos.0, pos.1, pos.2);
                let name = &*self.res.facts().get(state).name;
                if entity.is_some_and(|e| !e.slots().is_empty()) {
                    return name != ENDER_CHEST;
                }
                name == "minecraft:decorated_pot"
                    || super::is_composter(horizon_client::block_entity_types::acts_as(
                        name,
                        self.pack.assets.registry.template(name),
                    ))
            }
        }
    }
    /// `HopperBlockEntity.inventoryFull`: every slot holds exactly a full item stack.
    pub(super) fn hopper_is_stacked(&self, view: &View) -> bool {
        let c = self.containers();
        view.parts
            .iter()
            .all(|&part| c.part_is_full(part, |count, limit| count == limit))
    }
    /// `DropperBlock.dispenseFrom`: always commit a storage attempt, including refusal.
    /// Accepted source removal precedes root-commit callbacks that can re-enter the source.
    pub(super) fn dropper_into_part(
        &mut self,
        part: &mod_api::Capability<dyn mod_api::ResourceHandler<mod_api::ItemResource>>,
        stack: &ItemStack,
        at: [i32; 3],
        source: &View,
        slot: usize,
    ) -> bool {
        use crate::game::api_values::TryIntoApi;
        let Ok(snapshot) = stack.try_into_api() else {
            return false;
        };
        let resource = mod_api::ItemResource::of(&snapshot);
        mod_api::run_transaction(self, |game, tx| {
            let (pos, index) = source.locate(slot).ok_or(())?;
            game.journal_block_entity_slot(pos, index);
            // Reserve the offered item before writable insertion notices can re-enter.
            let reserved = game.take_one(source, slot).ok_or(())?;
            let went = part.insert_any(game, tx, &resource, 1);
            // A part answering more than it was offered (a mod bug) has its writes undone too:
            // only aborting takes back what it stored of the item the source keeps.
            let accepted = part.checked(went, 1, &at).ok_or(())? == 1;
            if !accepted {
                match game.slot_mut_at(source, slot).ok_or(())? {
                    Some(held) if held.same_item_same_components(&reserved) => {
                        held.count = held.count.checked_add(1).ok_or(())?;
                    }
                    empty @ None => *empty = Some(reserved),
                    // A writable notice replaced the slot. Only aborting can restore the
                    // reserved item without deleting that replacement; this exceptional
                    // refusal rolls back the notice's storage writes with the attempt.
                    Some(_) => return Err(()),
                }
            }
            Ok::<_, ()>(accepted)
        })
        .unwrap_or(false)
    }
    /// The level in place (`minecraft:overworld`), for a hook that isn't told
    /// which it runs in.
    pub(in crate::game) fn dimension(&self) -> &'static str {
        self.dim.id()
    }
    /// Whether this game simulates a world, as `native_set_block` asks
    /// (the fluid helpers ask it too).
    pub(in crate::game) fn native_simulates(&self) -> bool {
        self.is_logical_server()
    }
    /// The level in place, as a handle: where the game's capability lookups (a hopper's) are.
    /// None where no world is simulated.
    pub(in crate::game) fn native_level_here(&self) -> Option<LevelRef> {
        let epoch = self.native_lifecycle.epoch()?;
        self.native_simulates()
            .then(|| self.level_ref(epoch, self.dim.key()))
    }
    /// Up to `count` out of slot `slot` of `view`, without `setChanged`.
    fn take_up_to(&mut self, view: &View, slot: usize, count: u32) -> Option<ItemStack> {
        if matches!(view.kind, Kind::Composter(_)) {
            let (x, y, z) = view.parts[0].0;
            return self.composter_capability_extract([x, y, z], count);
        }
        if view.kind == Kind::Pot {
            return self.pot_take_amount(view.parts[0].0, count);
        }
        let target = self.slot_mut_at(view, slot)?;
        let current = target.as_mut()?;
        let taken = count.min(current.count);
        let out = ItemStack {
            count: taken,
            ..current.clone()
        };
        current.count -= taken;
        if current.count == 0 {
            *target = None;
        }
        Some(out)
    }
    /// The container at `at` the item capability reaches, including the composter's
    /// state-backed ports. Inactive composter ports use its inert level-7 rules, so an input
    /// can never expose bone meal and an output can never accept compost.
    fn capability_view(&self, at: BlockSide) -> Option<View> {
        if !self.level_in_place(at.level) {
            return None;
        }
        let pos = (at.pos[0], at.pos[1], at.pos[2]);
        // Generic discovery finds no pot: the saved-pot view is the same one-slot
        // container hoppers insert into. A pot with pending loot answers nothing
        // until unpacked, matching hopper insertion and comparator reads.
        let mut view = self
            .containers()
            .view(pos, false)
            .or_else(|| self.containers().saved_pot_view(pos))?;
        if let Kind::Composter(level) = view.kind {
            view.kind = Kind::Composter(match at.side {
                None | Some(Direction::Up) if level < 7 => level,
                Some(Direction::Down) if level == 8 => 8,
                None | Some(Direction::Up | Direction::Down) => 7,
                _ => return None,
            });
            return Some(view);
        }
        (view.len() > 0).then_some(view)
    }
    pub(in crate::game) fn container_set_stack_limit(
        &mut self,
        at: BlockSide,
        limit: u32,
        tx: &Transaction,
    ) -> bool {
        if !self.transaction_holds(tx) || !self.transaction_open_here() {
            return false;
        }
        if !(1..=99).contains(&limit) {
            return false;
        }
        let Some(view) = self.capability_view(at) else {
            return false;
        };
        // Neither keeps its slot in a modeled block entity, which stores the limit.
        if matches!(view.kind, Kind::Composter(_) | Kind::Pot) {
            return false;
        }
        for &(pos, _) in &view.parts {
            self.journal_block_entity(pos);
            self.world.set_container_stack_limit(pos, limit);
        }
        self.view_told(&view);
        true
    }
    /// How many slots `at`'s side reaches, including a composter's one-slot ports.
    /// None without supported storage, in a level not in place, or on a client's copy.
    pub(in crate::game) fn container_size(&self, at: BlockSide) -> Option<usize> {
        Some(self.capability_view(at)?.capability_slots(at.side).count())
    }
    /// The stack in slot `slot` of those `at`'s side reaches (`container_size`).
    pub(in crate::game) fn container_stack(&self, at: BlockSide, slot: usize) -> Option<ItemStack> {
        let view = self.capability_view(at)?;
        let slot = view.capability_slots(at.side).nth(slot)?;
        self.containers()
            .insertion_item(&view, slot)
            .map(std::borrow::Cow::into_owned)
    }
    /// The canonical backing slot reached by `at` at side-local `slot` (`container_size`):
    /// resolves through the same `View` as the side's slots so each double-chest slot reports
    /// the half that owns it and shared furnace faces resolve to the same slot. None for
    /// composters (transient containers without a block entity) or out-of-range slots.
    pub(in crate::game) fn container_slot_backing(
        &self,
        at: BlockSide,
        slot: usize,
    ) -> Option<mod_api::StorageSlot> {
        let view = self.capability_view(at)?;
        view.slot_backing(at.level, at.side, slot)
    }
    /// Keeps what a capability write to slot `slot` of `view` changes: that slot alone where a
    /// write there changes nothing else, else each block entity of the view whole.
    fn journal_view_slot(&mut self, view: &View, slot: usize) {
        if matches!(view.kind, Kind::Composter(_)) {
            return;
        }
        if view.kind == Kind::Pot {
            if let Some((pos, _)) = view.locate(slot) {
                self.journal_saved_pot(pos);
            }
            return;
        }
        let slot_only = match view.kind {
            // Plain item slots: no state beside the slot changes. Capability writes defer their
            // implicit notice through `view_told`; direct `set_item_slot` writes stay notice-free.
            Kind::Generic | Kind::Shulker | Kind::Mod => true,
            // State beside the slot: filling an empty input restarts a furnace's cooking; an
            // insert into an empty hopper sets its cooldown; a jukebox's disc starts its song;
            // a bookshelf's books are in its block state and last slot.
            Kind::Furnace | Kind::Hopper | Kind::Jukebox | Kind::Bookshelf => false,
            // Not shown to change only the slot (a crafter's disabled slots, a brewing stand's
            // brew), so kept whole as before.
            Kind::Crafter | Kind::Brewing => false,
            // A pot's item lives in saved data; composter writes use the block-state journal.
            Kind::Pot | Kind::Composter(_) => false,
        };
        if slot_only && let Some((pos, slot)) = view.locate(slot) {
            return self.journal_block_entity_slot(pos, slot);
        }
        for &(part, _) in &view.parts {
            self.journal_block_entity(part);
        }
    }
    /// Game-held containers coalesce their implicit notice at the root commit.
    fn view_told(&mut self, view: &View) {
        if matches!(view.kind, Kind::Composter(_)) {
            return;
        }
        for &(pos, _) in &view.parts {
            self.after_commit_here(After::Changed(pos));
        }
    }
    /// Puts as much of `stack` as slot `slot` of those `at`'s side reaches takes, as a hopper
    /// would (`canPlaceItem`, the slot's limit, the same item and components), in transaction
    /// `tx`; what didn't fit.
    pub(in crate::game) fn container_insert(
        &mut self,
        at: BlockSide,
        slot: usize,
        resource: &ItemStack,
        amount: u32,
        tx: &Transaction,
    ) -> Option<ItemStack> {
        let stack = ItemStack {
            count: amount,
            ..resource.clone()
        };
        if !self.transaction_holds(tx) || !self.transaction_open_here() {
            return Some(stack);
        }
        let Some(view) = self.capability_view(at) else {
            return Some(stack);
        };
        let Some(slot) = view.capability_slots(at.side).nth(slot) else {
            return Some(stack);
        };
        if matches!(view.kind, Kind::Composter(_)) {
            if amount == 0
                || self.containers().fits(&view, slot, &stack) == 0
                || !self.composter_capability_insert(at.pos, &stack)
            {
                return Some(stack);
            }
            return (amount > 1).then(|| ItemStack {
                count: amount - 1,
                ..stack
            });
        }
        let fits = self.containers().fits(&view, slot, &stack);
        let mut accepted = 0;
        if fits > 0 {
            let some = ItemStack {
                count: fits,
                ..stack.clone()
            };
            self.journal_view_slot(&view, slot);
            // A jukebox's disc starts at the root commit (`JukeboxBlockEntity.setTheItem`).
            let (remainder, moved) = self.move_in_item(None, &view, some, slot);
            let remainder_count = remainder.as_ref().map(|left| left.count).unwrap_or(0);
            accepted = fits.saturating_sub(remainder_count);
            if moved {
                self.view_told(&view);
            }
        }
        (accepted < stack.count).then(|| ItemStack {
            count: stack.count - accepted,
            ..stack
        })
    }
    /// How much of `resource` the slots `at`'s side reaches hold in all (`STORAGE`'s amount),
    /// in one pass over one view of the container.
    /// None where the total does not fit in 64 bits.
    pub(in crate::game) fn container_kind_amount(
        &self,
        at: BlockSide,
        resource: &ItemStack,
    ) -> Option<u64> {
        let Some(view) = self.capability_view(at) else {
            return Some(0);
        };
        let c = self.containers();
        view.capability_slots(at.side)
            .filter_map(|slot| c.insertion_item(&view, slot))
            .filter(|held| held.same_item_same_components(resource))
            .try_fold(0u64, |total, held| total.checked_add(u64::from(held.count)))
    }
    /// How much of `resource` an insert through `at`'s side takes now: each slot's room for it,
    /// by the rules `container_insert` follows, summed in one pass.
    /// None where the total does not fit in 64 bits.
    pub(in crate::game) fn container_kind_space(
        &self,
        at: BlockSide,
        resource: &ItemStack,
    ) -> Option<u64> {
        let Some(view) = self.capability_view(at) else {
            return Some(0);
        };
        let probe = ItemStack {
            count: u32::MAX,
            ..resource.clone()
        };
        let c = self.containers();
        view.capability_slots(at.side)
            .try_fold(0u64, |total, slot| {
                total.checked_add(u64::from(c.fits(&view, slot, &probe)))
            })
    }
    /// What the slots `at`'s side reaches hold, from its `from`th to before its
    /// `from + limit`th (fewer at the end), empty ones included: never more than
    /// `MAX_STORAGE_PAGE` slots, whatever `limit` asks, so a request cannot make the game
    /// allocate more than one page.
    pub(in crate::game) fn container_listing(
        &self,
        at: BlockSide,
        from: usize,
        limit: usize,
    ) -> Option<Vec<Option<ItemStack>>> {
        let view = self.capability_view(at)?;
        let c = self.containers();
        Some(
            view.capability_slots(at.side)
                .skip(from)
                .take(limit.min(mod_api::MAX_STORAGE_PAGE))
                .map(|slot| {
                    c.insertion_item(&view, slot)
                        .map(std::borrow::Cow::into_owned)
                })
                .collect(),
        )
    }
    /// Puts up to `amount` of `resource` into the slots `at`'s side reaches, those holding it
    /// first and then the empty ones, in transaction `tx`, on one view of the container: what
    /// went in. Each slot is kept and filled as `container_insert` keeps and fills it.
    pub(in crate::game) fn container_insert_kind(
        &mut self,
        at: BlockSide,
        resource: &ItemStack,
        amount: u64,
        tx: &Transaction,
    ) -> u64 {
        if amount == 0 || !self.transaction_holds(tx) || !self.transaction_open_here() {
            return 0;
        }
        let Some(view) = self.capability_view(at) else {
            return 0;
        };
        if matches!(view.kind, Kind::Composter(_)) {
            return u64::from(
                self.containers().capacity(&view, 0, resource) > 0
                    && self.composter_capability_insert(at.pos, resource),
            );
        }
        let (mut left, mut told) = (amount, false);
        for holding in [true, false] {
            for slot in view.capability_slots(at.side) {
                if left == 0 {
                    break;
                }
                let pick = match self.containers().insertion_item(&view, slot) {
                    Some(held) => holding && held.same_item_same_components(resource),
                    None => !holding,
                };
                if !pick {
                    continue;
                }
                let stack = ItemStack {
                    count: left.min(u64::from(u32::MAX)) as u32,
                    ..resource.clone()
                };
                let fits = self.containers().fits(&view, slot, &stack);
                if fits == 0 {
                    continue;
                }
                self.journal_view_slot(&view, slot);
                let some = ItemStack {
                    count: fits,
                    ..resource.clone()
                };
                let (remainder, moved) = self.move_in_item(None, &view, some, slot);
                let remainder_count = remainder.as_ref().map(|left| left.count).unwrap_or(0);
                let accepted = fits.saturating_sub(remainder_count);
                if accepted > 0 {
                    left -= u64::from(accepted);
                }
                if moved {
                    told = true;
                }
            }
        }
        if told {
            self.view_told(&view);
        }
        amount - left
    }
    /// Takes up to `amount` of `resource` out of the slots `at`'s side reaches and may take
    /// from, in transaction `tx`, on one view of the container: what came out.
    pub(in crate::game) fn container_extract_kind(
        &mut self,
        at: BlockSide,
        resource: &ItemStack,
        amount: u64,
        tx: &Transaction,
    ) -> u64 {
        if amount == 0 || !self.transaction_holds(tx) || !self.transaction_open_here() {
            return 0;
        }
        let Some(view) = self.capability_view(at) else {
            return 0;
        };
        let (mut left, mut told) = (amount, false);
        for slot in view.capability_slots(at.side) {
            if left == 0 {
                break;
            }
            let c = self.containers();
            let Some(held) = c.insertion_item(&view, slot) else {
                continue;
            };
            if !held.same_item_same_components(resource)
                || at
                    .side
                    .is_some_and(|face| !c.can_take(&view, slot, &held, face))
            {
                continue;
            }
            self.journal_view_slot(&view, slot);
            let ask = left.min(u64::from(u32::MAX)) as u32;
            if let Some(out) = self.take_up_to(&view, slot, ask) {
                left -= u64::from(out.count);
                told = true;
            }
        }
        if told {
            self.view_told(&view);
        }
        amount - left
    }
    /// How many of `stack` slot `slot` of those `at`'s side reaches holds when empty, as
    /// NeoForge's `isValid` and `getCapacityAsLong` answer: none where it may not go in (a
    /// furnace's output, `canPlaceItem`), else the slot's limit for it.
    pub(in crate::game) fn container_capacity(
        &self,
        at: BlockSide,
        slot: usize,
        stack: &ItemStack,
    ) -> u32 {
        let Some(view) = self.capability_view(at) else {
            return 0;
        };
        view.capability_slots(at.side)
            .nth(slot)
            .map_or(0, |slot| self.containers().capacity(&view, slot, stack))
    }
    /// Takes up to `max` out of slot `slot` of those `at`'s side reaches, in transaction `tx`;
    /// through a side, only what that side may take (`canTakeItemThroughFace`). What came out.
    pub(in crate::game) fn container_extract(
        &mut self,
        at: BlockSide,
        slot: usize,
        max: u32,
        tx: &Transaction,
    ) -> Option<ItemStack> {
        if !self.transaction_holds(tx) || !self.transaction_open_here() {
            return None;
        }
        let view = self.capability_view(at)?;
        let slot = view.capability_slots(at.side).nth(slot)?;
        let c = self.containers();
        let stack = c.insertion_item(&view, slot)?;
        if max == 0
            || at
                .side
                .is_some_and(|face| !c.can_take(&view, slot, &stack, face))
        {
            return None;
        }
        self.journal_view_slot(&view, slot);
        let out = self.take_up_to(&view, slot, max)?;
        // A jukebox's song stops at the root commit (`JukeboxBlockEntity.removeItem`).
        self.view_told(&view);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Parts;
    use super::*;
    use horizon_client::containers::ModContainer;
    use horizon_core::geometry::Direction;
    use std::sync::Arc;

    fn view(kind: Kind, slots: usize) -> View {
        View {
            parts: Parts::One(((0, 0, 0), slots)),
            kind,
            container: (kind == Kind::Mod).then(|| {
                Arc::new(ModContainer {
                    slots,
                    ..Default::default()
                })
            }),
        }
    }

    #[test]
    fn a_face_only_narrows_the_slots_of_a_worldly_container() {
        assert_eq!(
            view(Kind::Furnace, 3).slots_to_add(Some(Direction::Up)),
            [0]
        );
        assert_eq!(
            view(Kind::Generic, 2).slots_to_add(Some(Direction::Up)),
            [0, 1]
        );
        assert_eq!(
            view(Kind::Shulker, 2).slots_to_add(Some(Direction::Up)),
            [0, 1]
        );
        assert_eq!(view(Kind::Furnace, 3).slots_to_add(None), [0, 1, 2]);
    }

    #[test]
    fn level_host_has_item_capability_checks_resident_providers_without_loading_chunks() {
        use horizon_client::{chunk::Chunk, containers::BlockEntity, world::World};
        use horizon_world::registry::BlockRegistry;
        use mod_api::{Hooks, LevelHost, ModEntry, Mods, Registrar, ResourceHandler};
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct DummyItems;
        impl ResourceHandler<mod_api::ItemResource> for DummyItems {
            fn size(&self, _: &mut dyn mod_api::ServerHost) -> usize {
                1
            }
            fn resource(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: usize,
            ) -> Option<mod_api::ItemResource> {
                None
            }
            fn amount(&self, _: &mut dyn mod_api::ServerHost, _: usize) -> u32 {
                0
            }
            fn capacity(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: usize,
                _: &mod_api::ItemResource,
            ) -> u32 {
                64
            }
            fn insert(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &Transaction,
                _: usize,
                _: &mod_api::ItemResource,
                _: u32,
            ) -> u32 {
                0
            }
            fn extract(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &Transaction,
                _: usize,
                _: &mod_api::ItemResource,
                _: u32,
            ) -> u32 {
                0
            }
        }

        struct PresenceMod {
            built: Arc<AtomicUsize>,
            panics: Arc<AtomicUsize>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for PresenceMod {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let lodestone = r.block_key("minecraft:lodestone");
                let built = Arc::clone(&self.built);
                let panics = Arc::clone(&self.panics);
                r.block_capability_offer_before_game(
                    &mod_api::ITEMS,
                    &lodestone,
                    move |_, pos, _, _, _, _| {
                        if pos == [4, 64, 4] {
                            panics.fetch_add(1, Ordering::Relaxed);
                            panic!("provider panic on lodestone");
                        }
                    },
                );
                r.block_capability_offer(
                    &mod_api::ITEMS,
                    &lodestone,
                    move |_, _, side, _, _, offer| {
                        if side == Some(Direction::Up) {
                            let built = Arc::clone(&built);
                            offer.offer(move |_, _| {
                                built.fetch_add(1, Ordering::Relaxed);
                                Box::new(DummyItems)
                            });
                        }
                    },
                );
            }
        }

        struct TestView<'a> {
            world: &'a World,
            registry: &'a BlockRegistry,
        }
        impl LevelHost for TestView<'_> {
            fn has_item_capability(&self, pos: [i32; 3], side: Option<Direction>) -> Option<bool> {
                world_has_item_capability(self.world, self.registry, None, self, pos, side)
            }
        }

        let facts_json = r#"{
            "defaults": {
                "minecraft:air": 0,
                "minecraft:stone": 1,
                "minecraft:chest": 2,
                "minecraft:composter": 3,
                "minecraft:lodestone": 4,
                "minecraft:decorated_pot": 5
            },
            "states": [
                ["minecraft:air", true, false, "air", "minecraft:air"],
                ["minecraft:stone", false, false, "stone", "minecraft:stone"],
                ["minecraft:chest", false, false, "chest", "minecraft:chest"],
                ["minecraft:composter", false, false, "composter", {"id": "minecraft:composter", "properties": {"level": "0"}}],
                ["minecraft:lodestone", false, false, "lodestone", "minecraft:lodestone"],
                ["minecraft:decorated_pot", false, false, "decorated_pot", "minecraft:decorated_pot"]
            ]
        }"#;
        let registry = BlockRegistry::from_facts_json(facts_json.as_bytes()).unwrap();
        let air = registry.default_state("minecraft:air").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let chest = registry.default_state("minecraft:chest").unwrap();
        let composter = registry.default_state("minecraft:composter").unwrap();
        let lodestone = registry.default_state("minecraft:lodestone").unwrap();
        let pot = registry.default_state("minecraft:decorated_pot").unwrap();

        let built = Arc::new(AtomicUsize::new(0));
        let panics = Arc::new(AtomicUsize::new(0));
        let mods: Mods = vec![ModEntry::new(
            "presence_mod",
            Box::new(PresenceMod {
                built: Arc::clone(&built),
                panics: Arc::clone(&panics),
            }),
        )]
        .into();
        crate::game::api_values::install_parts(&mods).unwrap();
        crate::game::api_values::resolve_block_definitions(&registry).unwrap();

        mod_platform::testing::with_mods(mods, || {
            let mut world = World::new(air, 0);
            world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            world.set(1, 64, 1, chest).unwrap();
            world.block_entities.insert(
                (1, 64, 1),
                BlockEntity::for_block("minecraft:chest").unwrap(),
            );
            world.set(2, 64, 2, composter).unwrap();
            world.set(3, 64, 3, stone).unwrap();
            world.set(4, 64, 4, lodestone).unwrap();
            world.set(5, 64, 5, lodestone).unwrap();
            world.set(6, 64, 6, pot).unwrap();

            let unloaded = [512, 64, 512];
            assert!(!world.loaded(unloaded[0], unloaded[2]));

            let level = TestView {
                world: &world,
                registry: &registry,
            };

            // Built-in empty chest offers items on all sides and unsided.
            assert_eq!(level.has_item_capability([1, 64, 1], None), Some(true));
            assert_eq!(
                level.has_item_capability([1, 64, 1], Some(Direction::North)),
                Some(true)
            );
            // Built-in composter offers on vertical / unsided, not horizontal.
            assert_eq!(level.has_item_capability([2, 64, 2], None), Some(true));
            assert_eq!(
                level.has_item_capability([2, 64, 2], Some(Direction::Up)),
                Some(true)
            );
            assert_eq!(
                level.has_item_capability([2, 64, 2], Some(Direction::Down)),
                Some(true)
            );
            assert_eq!(
                level.has_item_capability([2, 64, 2], Some(Direction::North)),
                Some(false)
            );
            // Built-in decorated pot offers items on every side and unsided.
            assert_eq!(level.has_item_capability([6, 64, 6], None), Some(true));
            assert_eq!(
                level.has_item_capability([6, 64, 6], Some(Direction::Up)),
                Some(true)
            );
            assert_eq!(
                level.has_item_capability([6, 64, 6], Some(Direction::Down)),
                Some(true)
            );
            assert_eq!(
                level.has_item_capability([6, 64, 6], Some(Direction::North)),
                Some(true)
            );
            // Resident stone has no item handler.
            assert_eq!(level.has_item_capability([3, 64, 3], None), Some(false));
            // Unknown / unloaded / out-of-bounds positions return None and never load chunks.
            assert_eq!(level.has_item_capability(unloaded, None), None);
            assert_eq!(level.has_item_capability([1, 4000, 1], None), None);
            assert_eq!(level.has_item_capability([30_000_000, 64, 0], None), None);
            // Mod provider answers on Up without constructing handler; unsided None is false.
            assert_eq!(
                level.has_item_capability([5, 64, 5], Some(Direction::Up)),
                Some(true)
            );
            assert_eq!(level.has_item_capability([5, 64, 5], None), Some(false));
            assert_eq!(
                level.has_item_capability([5, 64, 5], Some(Direction::South)),
                Some(false)
            );
            assert_eq!(built.load(Ordering::Relaxed), 0);
            // Panicking provider is contained, disabled, and falls through to the next provider.
            assert_eq!(
                level.has_item_capability([4, 64, 4], Some(Direction::Up)),
                Some(true)
            );
            assert_eq!(panics.load(Ordering::Relaxed), 1);
            assert_eq!(
                level.has_item_capability([4, 64, 4], Some(Direction::Up)),
                Some(true)
            );
            assert_eq!(panics.load(Ordering::Relaxed), 1);
            assert_eq!(built.load(Ordering::Relaxed), 0);

            assert!(
                !world.loaded(unloaded[0], unloaded[2]),
                "presence query must never load chunks"
            );
            assert!(
                !mod_api::content::crash::in_recovery_scope(),
                "recovery scope must be restored after caught provider panic"
            );
        });
    }

    fn test_level() -> LevelRef {
        LevelRef::new(
            mod_api::WorldEpoch::new(1),
            mod_api::DimensionKey::OVERWORLD,
        )
    }

    #[test]
    fn view_slot_backing_resolves_furnace_faces() {
        let level = test_level();
        let furnace = view(Kind::Furnace, 3);
        let slot = |s| {
            Some(mod_api::StorageSlot {
                level,
                pos: [0, 0, 0],
                slot: s,
            })
        };
        // Top exposes input (0); sides expose fuel (1); down exposes output (2) then fuel (1).
        assert_eq!(furnace.slot_backing(level, Some(Direction::Up), 0), slot(0));
        assert_eq!(furnace.slot_backing(level, Some(Direction::Up), 1), None);
        assert_eq!(
            furnace.slot_backing(level, Some(Direction::North), 0),
            slot(1)
        );
        assert_eq!(
            furnace.slot_backing(level, Some(Direction::South), 0),
            slot(1)
        );
        assert_eq!(
            furnace.slot_backing(level, Some(Direction::Down), 0),
            slot(2)
        );
        assert_eq!(
            furnace.slot_backing(level, Some(Direction::Down), 1),
            slot(1)
        );
        // Shared fuel slot across North, South, Down(1) and unsided(1) has one identity.
        assert_eq!(
            furnace.slot_backing(level, Some(Direction::North), 0),
            furnace.slot_backing(level, Some(Direction::Down), 1)
        );
        assert_eq!(
            furnace.slot_backing(level, Some(Direction::North), 0),
            furnace.slot_backing(level, None, 1)
        );
        // Top (input) and side (fuel) differ.
        assert_ne!(
            furnace.slot_backing(level, Some(Direction::Up), 0),
            furnace.slot_backing(level, Some(Direction::East), 0)
        );
    }

    #[test]
    fn view_slot_backing_resolves_brewing_stand_and_mod_container() {
        let level = test_level();
        let brewing = view(Kind::Brewing, 5);
        // Bottle slot 0 is shared between sides and down.
        assert_eq!(
            brewing.slot_backing(level, Some(Direction::West), 0),
            brewing.slot_backing(level, Some(Direction::Down), 0)
        );
        // Top ingredient (slot 3) matches down's index 3, differs from side's blaze powder (slot 4).
        assert_eq!(
            brewing.slot_backing(level, Some(Direction::Up), 0),
            brewing.slot_backing(level, Some(Direction::Down), 3)
        );
        assert_ne!(
            brewing.slot_backing(level, Some(Direction::Up), 0),
            brewing.slot_backing(level, Some(Direction::East), 3)
        );

        let mut mod_container = ModContainer {
            slots: 4,
            ..Default::default()
        };
        mod_container.faces[Direction::Up as usize] = vec![2, 0];
        mod_container.faces[Direction::North as usize] = vec![0];
        let custom = View {
            parts: Parts::One(((5, 64, 9), 4)),
            kind: Kind::Mod,
            container: Some(Arc::new(mod_container)),
        };
        assert_eq!(
            custom.slot_backing(level, Some(Direction::Up), 1),
            custom.slot_backing(level, Some(Direction::North), 0)
        );
        assert_eq!(
            custom.slot_backing(level, Some(Direction::Up), 0),
            Some(mod_api::StorageSlot {
                level,
                pos: [5, 64, 9],
                slot: 2,
            })
        );
    }

    #[test]
    fn view_slot_backing_returns_none_for_composter_on_every_face() {
        let level = test_level();
        for composter_level in [0, 7, 8] {
            let composter = view(Kind::Composter(composter_level), 1);
            for face in [
                None,
                Some(Direction::Up),
                Some(Direction::Down),
                Some(Direction::North),
                Some(Direction::East),
            ] {
                assert_eq!(composter.slot_backing(level, face, 0), None);
            }
        }
    }

    #[test]
    fn view_slot_backing_resolves_double_chest_to_owning_half() {
        let level = test_level();
        let right = (10, 64, 20);
        let left = (11, 64, 20);
        let double = View {
            parts: Parts::Two([(right, 27), (left, 27)]),
            kind: Kind::Generic,
            container: None,
        };
        assert_eq!(
            double.slot_backing(level, None, 0),
            Some(mod_api::StorageSlot {
                level,
                pos: [10, 64, 20],
                slot: 0,
            })
        );
        assert_eq!(
            double.slot_backing(level, Some(Direction::North), 26),
            Some(mod_api::StorageSlot {
                level,
                pos: [10, 64, 20],
                slot: 26,
            })
        );
        assert_eq!(
            double.slot_backing(level, Some(Direction::Down), 27),
            Some(mod_api::StorageSlot {
                level,
                pos: [11, 64, 20],
                slot: 0,
            })
        );
        assert_eq!(
            double.slot_backing(level, None, 53),
            Some(mod_api::StorageSlot {
                level,
                pos: [11, 64, 20],
                slot: 26,
            })
        );
        assert_eq!(double.slot_backing(level, None, 54), None);
    }
}

#[cfg(test)]
#[path = "storage_attempt_tests.rs"]
mod storage_attempt_tests;

#[cfg(test)]
#[path = "storage_attempt_wasm_tests.rs"]
mod storage_attempt_wasm_tests;
