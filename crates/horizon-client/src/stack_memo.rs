//! A small table that keeps what was worked out from an item stack, for the next stack
//! of the same content (the API form for the mods' hooks, the component view of a weapon).
//!
//! A hit asks the same few questions about the same kit stacks over and over (players with the
//! same kit carry the same sword and armour). The answer is a function of the stack alone, so it is kept with a copy of the stack it was
//! made from and given back only for a stack that is the same in every field (the hash only picks the slot; the stack
//! is compared field by field, and enchantment lists also in their order, which `==` leaves out). One slot per hash
//! value, a newer stack replaces the one in its slot: the table never grows and never goes stale.
use horizon_items::items::ItemStack;
use std::hash::{Hash, Hasher};

/// The slots of a table.
const SLOTS: usize = 128;

/// A multiply-and-rotate hasher: the slot of a stack needs speed, not strength.
struct Fx(u64);

impl Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }
    fn write_u64(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_u32(&mut self, word: u32) {
        self.write_u64(u64::from(word));
    }
    fn write_u8(&mut self, word: u8) {
        self.write_u64(u64::from(word));
    }
    fn write_usize(&mut self, word: usize) {
        self.write_u64(word as u64);
    }
}

fn slot_of(stack: &ItemStack) -> usize {
    let mut hasher = Fx(0);
    stack.hash(&mut hasher);
    (hasher.finish() >> 32) as usize % SLOTS
}

/// Whether `kept` is the same stack as `stack` in every field a conversion of it can read. `==` on a stack takes two
/// enchantment lists of the same levels in a different order as equal (vanilla keeps them in a map), but a patch
/// built from the stack lists them in the stack's order, so the order is compared here too.
pub fn same_stack(kept: &ItemStack, stack: &ItemStack) -> bool {
    kept == stack
        && match (kept.data(), stack.data()) {
            (Some(a), Some(b)) => {
                a.enchantments == b.enchantments && a.stored_enchantments == b.stored_enchantments
            }
            _ => true,
        }
}

/// What was worked out from stacks, one answer per hash slot.
pub struct StackMemo<V> {
    slots: Vec<Option<(ItemStack, V)>>,
}

impl<V: Clone> StackMemo<V> {
    pub const fn new() -> Self {
        Self { slots: Vec::new() }
    }

    /// The answer kept for a stack the same as `stack` that `accept` takes (a check on what else the answer
    /// depended on, such as an item's key in the registry).
    pub fn get(&self, stack: &ItemStack, accept: impl FnOnce(&V) -> bool) -> Option<V> {
        let (kept, value) = self.slots.get(slot_of(stack))?.as_ref()?;
        (same_stack(kept, stack) && accept(value)).then(|| value.clone())
    }

    /// Keeps `value` as the answer for `stack`, in place of what its slot held.
    pub fn put(&mut self, stack: &ItemStack, value: V) {
        if self.slots.is_empty() {
            self.slots.resize_with(SLOTS, || None);
        }
        self.slots[slot_of(stack)] = Some((stack.clone(), value));
    }
}

impl<V: Clone> Default for StackMemo<V> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item_render::{stack_view, stack_view_shared};
    use std::sync::Arc;

    fn stacks() -> Vec<ItemStack> {
        let mut out = vec![
            ItemStack::new("minecraft:stone", 1),
            ItemStack::new("minecraft:stone", 64),
        ];
        let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
        out.push(sword.clone());
        sword.damage = 17;
        out.push(sword.clone());
        sword.data_mut().enchantments = vec![
            (Arc::from("minecraft:sharpness"), 5),
            (Arc::from("minecraft:looting"), 3),
        ];
        out.push(sword.clone());
        // The same levels in the other order: equal as vanilla's map, not as a patch.
        sword.data_mut().enchantments.reverse();
        out.push(sword.clone());
        let mut book = ItemStack::new("minecraft:enchanted_book", 1);
        book.data_mut().stored_enchantments = vec![(Arc::from("minecraft:mending"), 1)];
        out.push(book);
        out.push(
            ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:strong_healing"),
        );
        out.push(
            ItemStack::new("minecraft:splash_potion", 3).with_potion("minecraft:strong_healing"),
        );
        out
    }

    /// A stack seen before answers as a stack never seen: the kept view is the view built, for every stack of a table
    /// (damage, count, enchantments in either order, a potion), asked repeatedly and in a mixed order.
    #[test]
    fn a_kept_view_is_the_view_built() {
        let stacks = stacks();
        for round in 0..3 {
            for s in stacks.iter().chain(stacks.iter().rev()) {
                let (kept, built) = (stack_view_shared(s), stack_view(s));
                assert_eq!(
                    (&kept.item, kept.count, &kept.patch, kept.bundle_selected),
                    (
                        &built.item,
                        built.count,
                        &built.patch,
                        built.bundle_selected
                    ),
                    "{s:?}, round {round}"
                );
            }
        }
    }

    /// The table gives an answer back only for a stack the same in every field, enchantment order included.
    #[test]
    fn a_memo_answers_for_the_same_stack_only() {
        let stacks = stacks();
        let mut memo: StackMemo<usize> = StackMemo::new();
        for (i, s) in stacks.iter().enumerate() {
            assert_eq!(memo.get(s, |_| true), None, "{i} is new");
            memo.put(s, i);
        }
        // The stack last put into each slot answers; every answer is for a stack the same as the asked one.
        for (i, s) in stacks.iter().enumerate() {
            if let Some(found) = memo.get(s, |_| true) {
                assert!(
                    same_stack(&stacks[found], s),
                    "{i} was answered with {found}"
                );
            }
        }
        // `accept` can refuse the kept answer.
        memo.put(&stacks[0], 7);
        assert_eq!(memo.get(&stacks[0], |&v| v == 7), Some(7));
        assert_eq!(memo.get(&stacks[0], |&v| v != 7), None);
        // Equal as a map, different as a patch: not the same stack here.
        let (a, b) = (&stacks[4], &stacks[5]);
        assert!(a == b && !same_stack(a, b));
    }
}
