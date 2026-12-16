//! `Inventory.add` for a player's slots: merge onto equal stacks, then
//! empty slots, with tracked and damaged stacks placed whole.
use super::{ItemStack, shield};

/// Keep a tracked stack's identity by placing all of it in one empty slot.
pub(crate) fn place_whole_in_empty(
    inventory: &mut [Option<ItemStack>],
    max: u32,
    stack: &ItemStack,
) -> bool {
    if stack.count > max {
        return false;
    }
    let Some(slot) = inventory.iter_mut().take(36).find(|slot| slot.is_none()) else {
        return false;
    };
    *slot = Some(stack.clone());
    true
}

/// `Inventory.add` on a player's 36 slots (hotbar first) and off hand,
/// `max` the stack's own maximum: onto equal stacks first
/// (`getSlotWithRemainingSpace`: the selected slot, the off hand, then the
/// hotbar and the main inventory), then into empty slots of the inventory
/// (`getFreeSlot`, never the off hand). What does not fit stays in `stack`;
/// true when some of it is left. A damaged stack (`damaged`:
/// `ItemStack.isDamaged`) never merges or splits by `max`: the whole of it
/// goes into the first free slot at pop time 5, as the menu path; with no
/// free slot a player with infinite materials (`instabuild`:
/// `hasInfiniteMaterials`) loses it, anyone else keeps it all.
pub(crate) fn inventory_add(
    inventory: &mut [Option<ItemStack>],
    offhand: &mut Option<ItemStack>,
    selected: usize,
    max: u32,
    instabuild: bool,
    damaged: bool,
    hotbar_pop: &mut [u8; 10],
    stack: &mut ItemStack,
) -> bool {
    if stack.count == 0 || &*stack.item == "minecraft:air" {
        return false;
    }
    if damaged {
        let Some(slot) = inventory.iter().take(36).position(Option::is_none) else {
            if instabuild {
                stack.count = 0;
                return false;
            }
            return true;
        };
        if slot < 9 {
            hotbar_pop[slot] = 5;
        }
        inventory[slot] = Some(stack.clone());
        stack.count = 0;
        return false;
    }
    if stack.has_provenance() {
        if !place_whole_in_empty(inventory, max, stack) {
            return true;
        }
        stack.count = 0;
        return false;
    }
    let order = std::iter::once(selected)
        .chain(std::iter::once(shield::OFFHAND_SLOT))
        .chain((0..36).filter(|&i| i != selected));
    for i in order {
        let slot = if i == shield::OFFHAND_SLOT {
            &mut *offhand
        } else {
            &mut inventory[i]
        };
        if let Some(slot) = slot
            && slot.same_item_same_components(stack)
            && slot.count < max
        {
            let moved = (max - slot.count).min(stack.count);
            slot.count += moved;
            stack.count -= moved;
            if stack.count == 0 {
                return false;
            }
        }
    }
    for slot in inventory.iter_mut().take(36) {
        if slot.is_none() {
            let moved = stack.count.min(max);
            *slot = Some(ItemStack {
                count: moved,
                ..stack.clone()
            });
            stack.count -= moved;
            if stack.count == 0 {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod inventory_add_tests {
    use super::super::*;
    use super::inventory_add;

    #[test]
    fn provenance_native_give_never_splits_or_merges_a_tracked_stack() {
        use horizon_core::provenance::StackId;

        let mut inventory = [const { None }; 36];
        let mut offhand = None;
        let mut hotbar_pop = [0; 10];
        let mut source = ItemStack::new("minecraft:diamond", 65);
        source.stack_id = StackId::from_raw(1);
        inventory[0] = Some(ItemStack::new("minecraft:diamond", 60));
        assert!(inventory_add(
            &mut inventory,
            &mut offhand,
            0,
            64,
            false,
            false,
            &mut hotbar_pop,
            &mut source
        ));
        assert_eq!(source.count, 65);
        assert_eq!(source.stack_id.raw(), 1);
        assert!(inventory[1..].iter().all(Option::is_none));

        source.count = 4;
        inventory[1..].fill(Some(ItemStack::new("minecraft:stone", 64)));
        assert!(inventory_add(
            &mut inventory,
            &mut offhand,
            0,
            64,
            false,
            false,
            &mut hotbar_pop,
            &mut source
        ));
        assert_eq!(source.count, 4);
        assert_eq!(source.stack_id.raw(), 1);
        assert_eq!(inventory[0].as_ref().unwrap().count, 60);

        inventory[1] = None;
        assert!(!inventory_add(
            &mut inventory,
            &mut offhand,
            0,
            64,
            false,
            false,
            &mut hotbar_pop,
            &mut source
        ));
        assert_eq!(inventory[0].as_ref().unwrap().count, 60);
        assert_eq!(inventory[1].as_ref().unwrap().stack_id.raw(), 1);
        assert_eq!(inventory[1].as_ref().unwrap().count, 4);
    }

    #[test]
    fn inventory_add_leaves_empty_stacks_out_of_slots() {
        for mut stack in [
            ItemStack::new("minecraft:air", 1),
            ItemStack::new("minecraft:stone", 0),
        ] {
            let mut inventory = [const { None }; 36];
            let mut offhand = None;
            let mut hotbar_pop = [0; 10];
            let count = stack.count;
            assert!(!inventory_add(
                &mut inventory,
                &mut offhand,
                0,
                64,
                false,
                false,
                &mut hotbar_pop,
                &mut stack
            ));
            assert!(inventory.iter().all(Option::is_none));
            assert!(offhand.is_none());
            assert_eq!(stack.count, count);
        }
    }

    #[test]
    fn damaged_stack_is_placed_whole_in_the_first_free_slot() {
        let sword = |count| {
            let mut stack = ItemStack::new("minecraft:iron_sword", count);
            stack.damage = 40;
            stack
        };
        let mut inventory = [const { None }; 36];
        let mut offhand = None;
        let mut hotbar_pop = [0; 10];
        // The selected slot holds an equally damaged sword with room to
        // spare (`max` 64, as a stack-size patch would allow): a damaged
        // stack still never merges onto it, and never splits by `max`.
        inventory[0] = Some(sword(10));
        inventory[1] = Some(ItemStack::new("minecraft:stone", 64));
        let mut incoming = sword(5);
        assert!(!inventory_add(
            &mut inventory,
            &mut offhand,
            0,
            64,
            false,
            true,
            &mut hotbar_pop,
            &mut incoming
        ));
        assert_eq!(incoming.count, 0);
        assert_eq!(inventory[0].as_ref().unwrap().count, 10);
        let placed = inventory[2].as_ref().unwrap();
        assert_eq!((placed.count, placed.damage), (5, 40));
        assert!(inventory[3..].iter().all(Option::is_none));
        assert!(offhand.is_none());
        assert_eq!(hotbar_pop[2], 5, "the placed hotbar stack pops");

        // Count one is placed the same way, not merged onto the equal stack.
        let mut incoming = sword(1);
        assert!(!inventory_add(
            &mut inventory,
            &mut offhand,
            0,
            64,
            false,
            true,
            &mut hotbar_pop,
            &mut incoming
        ));
        assert_eq!(inventory[0].as_ref().unwrap().count, 10);
        assert_eq!(inventory[3].as_ref().unwrap().count, 1);
    }

    #[test]
    fn damaged_stack_with_no_free_slot_is_lost_in_creative_and_kept_in_survival() {
        let mut sword = ItemStack::new("minecraft:iron_sword", 5);
        sword.damage = 40;
        for instabuild in [false, true] {
            let mut inventory = [const { None }; 36];
            inventory.fill(Some(ItemStack::new("minecraft:stone", 64)));
            let mut offhand = None;
            let mut hotbar_pop = [0; 10];
            let mut incoming = sword.clone();
            let left = inventory_add(
                &mut inventory,
                &mut offhand,
                0,
                1,
                instabuild,
                true,
                &mut hotbar_pop,
                &mut incoming,
            );
            assert_eq!(left, !instabuild);
            assert_eq!(incoming.count, if instabuild { 0 } else { 5 });
            assert!(offhand.is_none(), "never into an empty off hand");
            assert_eq!(hotbar_pop, [0; 10]);
        }
    }
}
