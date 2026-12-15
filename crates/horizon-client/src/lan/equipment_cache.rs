//! The converted equipment of one guest. A slot keeps the stack it was converted from; the
//! stack is converted again only when the slot holds a different one, compared in full.

use crate::items::ItemStack;
use horizon_protocol::item::Stack;

/// Equipment slots: hands, armor feet..head, body and saddle.
pub const SLOTS: usize = 8;

/// EquipmentSlot ordinal is its wire slot.
const WIRE_SLOTS: [u8; SLOTS] = [0, 1, 2, 3, 4, 5, 6, 7];

#[derive(Default)]
struct Slot {
    source: Option<ItemStack>,
    converted: Option<Stack>,
}

#[derive(Default)]
pub struct EquipmentCache {
    slots: [Slot; SLOTS],
}

impl EquipmentCache {
    /// Whether `source` differs from the stack slot `index` was last converted from.
    pub fn is_stale(&self, index: usize, source: Option<&ItemStack>) -> bool {
        self.slots[index].source.as_ref() != source
    }

    /// Records the stack slot `index` was converted from, and the conversion.
    pub fn store(&mut self, index: usize, source: Option<ItemStack>, converted: Option<Stack>) {
        self.slots[index] = Slot { source, converted };
    }

    /// What slot `index` was converted from and to (None: nothing was stored, or it held no item).
    pub fn converted(&self, index: usize) -> Option<&Stack> {
        self.slots[index].converted.as_ref()
    }

    /// Whether the conversion of slot `index` is the conversion of `source` but for the count and the damage, which
    /// [`Self::patch`] then rewrites: the stored stack is the same item with the same components (compared in full),
    /// its conversion has no player profile (that one is resolved against the players online when it is made) and
    /// holds the damage where the conversion puts it (first, when the stored stack was damaged), or no damage
    /// component at all.
    pub fn patchable(&self, index: usize, source: &ItemStack) -> bool {
        let slot = &self.slots[index];
        let (Some(old), Some(converted)) = (slot.source.as_ref(), slot.converted.as_ref()) else {
            return false;
        };
        if old.item != source.item
            || !old.same_extra(source)
            || converted
                .added
                .iter()
                .any(|(kind, _)| *kind == horizon_protocol::item::component::PROFILE)
        {
            return false;
        }
        let damage = horizon_protocol::item::component::DAMAGE;
        if old.damage > 0 {
            converted
                .added
                .first()
                .is_some_and(|(kind, _)| *kind == damage)
        } else {
            !converted.added.iter().any(|(kind, _)| *kind == damage)
        }
    }

    /// Stores `source` for slot `index` by rewriting the count and the damage of the conversion in place, which is
    /// what converting it again gives (only after [`Self::patchable`] said so for the same stack): the damage
    /// component sits first, `Stack::new`'s count is the stack's.
    pub fn patch(&mut self, index: usize, source: &ItemStack) {
        use horizon_protocol::item::{Component, component::DAMAGE};
        let slot = &mut self.slots[index];
        let (Some(old), Some(converted)) = (slot.source.as_ref(), slot.converted.as_mut()) else {
            return;
        };
        let was_damaged = old.damage > 0;
        converted.count = source.count as i32;
        match (was_damaged, source.damage > 0) {
            (true, true) => converted.added[0].1 = Component::Int(source.damage as i32),
            (true, false) => {
                converted.added.remove(0);
            }
            (false, true) => converted
                .added
                .insert(0, (DAMAGE, Component::Int(source.damage as i32))),
            (false, false) => {}
        }
        slot.source = Some(source.clone());
    }

    /// `(wire slot, stack)` for each equipment slot that holds an item.
    pub fn equipment(&self) -> Vec<(u8, Option<Stack>)> {
        let mut out = Vec::new();
        self.equipment_into(&mut out);
        out
    }

    /// The equipment slots that hold an item, written over `out` while keeping its allocation.
    pub fn equipment_into(&self, out: &mut Vec<(u8, Option<Stack>)>) {
        let held = self
            .slots
            .iter()
            .filter(|slot| slot.source.is_some())
            .count();
        out.reserve(held.saturating_sub(out.len()));
        let mut len = 0;
        for (&wire, slot) in WIRE_SLOTS.iter().zip(&self.slots) {
            if slot.source.is_none() {
                continue;
            }
            if let Some((old_wire, old_stack)) = out.get_mut(len) {
                *old_wire = wire;
                match (&mut *old_stack, &slot.converted) {
                    (Some(old), Some(new)) => stack_clone_from(old, new),
                    (old, new) => old.clone_from(new),
                }
            } else {
                out.push((wire, slot.converted.clone()));
            }
            len += 1;
        }
        out.truncate(len);
    }
}

fn stack_clone_from(old: &mut Stack, new: &Stack) {
    old.item = new.item;
    old.count = new.count;
    old.wire.clone_from(&new.wire);

    old.added.truncate(new.added.len());
    for (index, (kind, component)) in new.added.iter().enumerate() {
        if let Some((old_kind, old_component)) = old.added.get_mut(index) {
            *old_kind = *kind;
            old_component.clone_from(component);
        } else {
            old.added.push((*kind, component.clone()));
        }
    }

    old.removed.clone_from(&new.removed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::guest::network_stack;
    use horizon_protocol::item::{Component, component};

    /// The conversion `Hub::stack` makes, with registry ids that tell enchantments apart.
    fn convert(s: &ItemStack) -> Stack {
        network_stack(&|_| 5, &|_, name| Some(name.len() as i32), s)
    }

    fn stored(index: usize, s: &ItemStack) -> EquipmentCache {
        let mut cache = EquipmentCache::default();
        cache.store(index, Some(s.clone()), Some(convert(s)));
        cache
    }

    fn with(base: &ItemStack, damage: u32, count: u32) -> ItemStack {
        let mut s = base.clone();
        s.damage = damage;
        s.count = count;
        s
    }

    /// Rewriting the damage and the count of a stored conversion is the conversion of the stack with that damage and
    /// count, for a plain item and an enchanted one, for every way the damage goes (undamaged to damaged, on, back to
    /// undamaged, unchanged) and a changed count.
    #[test]
    fn a_patched_conversion_is_the_conversion_of_the_stack() {
        let plain = ItemStack::new("minecraft:diamond_sword", 1);
        let mut enchanted = ItemStack::new("minecraft:iron_chestplate", 1);
        enchanted.enchant("minecraft:protection", 4);
        let mut checked = 0;
        for base in [plain, enchanted] {
            for (from, to) in [(0, 5), (5, 9), (9, 0), (0, 0), (3, 3)] {
                for (count_from, count_to) in [(1, 1), (1, 3), (5, 2)] {
                    let (a, b) = (with(&base, from, count_from), with(&base, to, count_to));
                    let mut cache = stored(2, &a);
                    assert!(
                        cache.patchable(2, &b),
                        "{from}->{to} x{count_from}->{count_to}"
                    );
                    cache.patch(2, &b);
                    assert_eq!(
                        cache.converted(2),
                        Some(&convert(&b)),
                        "{from}->{to} x{count_from}->{count_to}"
                    );
                    assert!(!cache.is_stale(2, Some(&b)));
                    assert_eq!(cache.equipment(), vec![(2, Some(convert(&b)))]);
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 30);
    }

    /// A stack that is another item, has other components, or a slot that holds nothing is converted in full; so is
    /// one whose conversion has a player profile (resolved against the players online when it was made) or does not
    /// hold the damage where the patch writes it.
    #[test]
    fn only_the_same_item_with_the_same_components_is_patchable() {
        let sword = ItemStack::new("minecraft:diamond_sword", 1);
        let cache = stored(0, &with(&sword, 4, 1));
        assert!(cache.patchable(0, &with(&sword, 6, 1)));
        assert!(!cache.patchable(1, &sword), "an empty slot");
        assert!(
            !cache.patchable(0, &ItemStack::new("minecraft:iron_sword", 1)),
            "another item"
        );
        let mut enchanted = sword.clone();
        enchanted.enchant("minecraft:sharpness", 5);
        assert!(!cache.patchable(0, &enchanted), "other components");
        let mut profile = convert(&sword);
        profile.added.push((component::PROFILE, Component::Int(0)));
        let mut cache = EquipmentCache::default();
        cache.store(0, Some(sword.clone()), Some(profile));
        assert!(!cache.patchable(0, &with(&sword, 6, 1)), "a profile");
        // A damaged stack whose conversion lacks the damage first, an undamaged one whose conversion has it.
        let mut cache = EquipmentCache::default();
        let mut no_damage = convert(&with(&sword, 4, 1));
        no_damage.added.clear();
        cache.store(0, Some(with(&sword, 4, 1)), Some(no_damage));
        assert!(!cache.patchable(0, &with(&sword, 6, 1)));
        let mut cache = EquipmentCache::default();
        let damaged = convert(&with(&sword, 4, 1));
        cache.store(0, Some(sword.clone()), Some(damaged));
        assert!(!cache.patchable(0, &with(&sword, 6, 1)));
    }

    /// A component the stack's data removes ("!minecraft:tool" and the like) is found in the list with no key text
    /// made: each of the built-ins is removed once its "!name" entry is there, and entries that only look alike
    /// (no "!", another name, a "!" inside) remove nothing.
    #[test]
    fn removed_components_are_read_from_the_list_as_from_their_key_text() {
        let removable = [
            ("minecraft:tool", component::TOOL),
            ("minecraft:consumable", component::CONSUMABLE),
            (
                "minecraft:attribute_modifiers",
                component::ATTRIBUTE_MODIFIERS,
            ),
            ("minecraft:bees", component::BEES),
            ("minecraft:block_state", component::BLOCK_STATE),
            ("minecraft:can_place_on", component::CAN_PLACE_ON),
            ("minecraft:can_break", component::CAN_BREAK),
        ];
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        for key in [
            "minecraft:tool",
            "!minecraft:toolbox",
            "x!minecraft:bees",
            "!",
        ] {
            stack
                .data_mut()
                .other
                .push((key.to_string(), horizon_core::nbt::Tag::Byte(1)));
        }
        // Registry ids are known for enchantments only: an unknown "!name" key adds no removed id of its own.
        let strict = |stack: &ItemStack| {
            network_stack(
                &|_| 5,
                &|registry, name| {
                    (registry == "minecraft:enchantment").then_some(name.len() as i32)
                },
                stack,
            )
        };
        assert!(
            strict(&stack).removed.is_empty(),
            "lookalikes remove nothing"
        );
        for (name, kind) in removable {
            stack
                .data_mut()
                .other
                .push((format!("!{name}"), horizon_core::nbt::Tag::Byte(0)));
            assert!(strict(&stack).removed.contains(&kind), "{name} is removed");
        }
    }

    /// `equipment_into` writes over the vec it is given: a warmed vec keeps its allocation, and
    /// its stacks keep theirs, when the equipment changes and shrinks, and then holds what a
    /// fresh `equipment()` gives.
    #[test]
    fn equipment_into_reuses_the_buffers_it_is_given() {
        let mut plain = ItemStack::new("minecraft:diamond_sword", 1);
        plain.enchant("minecraft:sharpness", 5);
        let mut chest = ItemStack::new("minecraft:iron_chestplate", 1);
        chest.enchant("minecraft:protection", 4);
        let mut cache = EquipmentCache::default();
        for (index, stack) in [(0, &plain), (2, &chest), (5, &plain)] {
            cache.store(index, Some(stack.clone()), Some(convert(stack)));
        }
        let mut out = Vec::new();
        cache.equipment_into(&mut out);
        assert_eq!(out, cache.equipment());
        assert_eq!(out.len(), 3);
        let (ptr, capacity) = (out.as_ptr(), out.capacity());
        let nested = |out: &Vec<(u8, Option<Stack>)>| {
            let added = &out[1].1.as_ref().unwrap().added;
            (added.as_ptr(), added.capacity())
        };
        let (nested_ptr, nested_capacity) = nested(&out);
        assert!(
            nested_capacity > 0,
            "the enchantment is a nested allocation"
        );

        // The main hand changes item and count, the head slot empties: the vec shrinks in place.
        let changed = ItemStack::new("minecraft:iron_axe", 3);
        cache.store(0, Some(changed.clone()), Some(convert(&changed)));
        cache.store(5, None, None);
        cache.equipment_into(&mut out);
        assert_eq!(out, cache.equipment());
        assert_eq!(out.len(), 2, "the emptied slot's tail entry is gone");
        assert_eq!(out.as_ptr(), ptr, "the outer allocation is kept");
        assert_eq!(out.capacity(), capacity);
        assert_eq!(
            nested(&out),
            (nested_ptr, nested_capacity),
            "the surviving stack's nested allocation is kept"
        );
    }
}
