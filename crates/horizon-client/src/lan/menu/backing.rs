//! Physical identity of logical menu slots, including linked storage.
use super::*;
impl Slots {
    /// The actual storage of a logical menu slot. Computed output has no
    /// physical backing; a linked slot belongs to its linked container.
    pub fn logical_backing(self, world: &World, guest: &Guest, n: usize) -> Option<SlotBacking> {
        if guest
            .menu
            .as_ref()
            .filter(|menu| menu.slots == self)
            .and_then(|menu| menu.mod_type?.crafting)
            .is_some_and(|grid| grid.result == n)
        {
            return None;
        }
        if let Some((range, links)) = self.links_of(guest)
            && range.contains(&n)
        {
            let mut offset = n - range.start;
            for &pos in links {
                let count = shown(world, pos).map_or(0, <[Option<ItemStack>]>::len);
                if offset < count {
                    return Some(SlotBacking::Block(pos, offset));
                }
                offset -= count;
            }
            return None;
        }
        self.backing(world, n)
    }

    /// Whether a physical ender chest menu's backing block entity is still the
    /// same instance (`EnderChestBlockEntity.stillValid` checks
    /// `level.getBlockEntity(pos) == this`).
    pub(super) fn ender_entity_valid(
        self,
        world: &World,
        at: Option<(i32, i32, i32)>,
        generation: Option<u64>,
    ) -> bool {
        if self != Slots::Ender {
            return true;
        }
        let Some(k) = at.filter(|k| k.1 != VEHICLE_KEY_Y) else {
            return true;
        };
        match generation {
            Some(expected) => world.block_entities.generation(&k) == Some(expected),
            None => true,
        }
    }

    /// `Container.stillValid` for the guest: the block entities are there
    /// and the guest is within reach of each (`stillValidBlockEntity`). The
    /// ender chest's block is `at` (`PlayerEnderChestContainer.activeChest`).
    pub fn still_valid(
        self,
        context: &LoopContext,
        world: &World,
        guest: &Guest,
        at: Option<(i32, i32, i32)>,
        generation: Option<u64>,
    ) -> bool {
        self.valid(world)
            && self.ender_entity_valid(world, at, generation)
            && self.in_reach(context, guest, at)
    }
}

impl Menu {
    /// `AbstractContainerMenu.stillValid` of this menu for the guest: its
    /// slots' own answer (`Slots::still_valid`), which the parts on its mod
    /// menu type may change (`menu_still_valid` for block menus,
    /// `blockless_menu_still_valid` for blockless `Slots::Native` menus).
    /// Vanilla menu types, chest vehicles and menus whose type no part answers
    /// are not asked, nor is a block menu whose block entities are gone: it closes.
    pub fn still_valid(&self, context: &LoopContext, world: &World, guest: &Guest) -> bool {
        if !self.asks_still_valid {
            return self.slots.still_valid(
                context,
                world,
                guest,
                self.pos,
                self.block_entity_generation,
            );
        }
        match self.slots {
            Slots::Block(k) | Slots::Double(k, _) => {
                if k.1 == VEHICLE_KEY_Y {
                    return self.slots.still_valid(
                        context,
                        world,
                        guest,
                        self.pos,
                        self.block_entity_generation,
                    );
                }
                if !self.slots.valid(world) {
                    return false;
                }
                let mut valid = self.slots.in_reach(context, guest, self.pos);
                native_menu_still_valid(
                    context,
                    guest.uuid,
                    &self.registry_id,
                    [k.0, k.1, k.2],
                    guest.eye(),
                    &mut valid,
                );
                valid
            }
            Slots::Ender => {
                let Some(k) = self.pos.filter(|k| k.1 != VEHICLE_KEY_Y) else {
                    return self.slots.still_valid(
                        context,
                        world,
                        guest,
                        self.pos,
                        self.block_entity_generation,
                    );
                };
                if !self.slots.valid(world)
                    || !self
                        .slots
                        .ender_entity_valid(world, Some(k), self.block_entity_generation)
                {
                    return false;
                }
                let mut valid = self.slots.in_reach(context, guest, self.pos);
                native_menu_still_valid(
                    context,
                    guest.uuid,
                    &self.registry_id,
                    [k.0, k.1, k.2],
                    guest.eye(),
                    &mut valid,
                );
                valid
            }
            Slots::Native => {
                let mut valid = true;
                native_blockless_menu_still_valid(
                    context,
                    guest.uuid,
                    &self.registry_id,
                    self.pos.map(|k| [k.0, k.1, k.2]),
                    guest.eye(),
                    &mut valid,
                );
                valid
            }
        }
    }
}
