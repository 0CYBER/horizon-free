use super::*;
use horizon_core::nbt::Tag;

fn enchanted(item: &str, level: u32) -> ItemStack {
    let mut stack = ItemStack::new(item, 1);
    stack
        .data_mut()
        .enchantments
        .push((Arc::from("minecraft:protection"), level));
    stack.data_mut().set_other(
        "minecraft:death_protection",
        Some(Tag::Compound(Default::default())),
    );
    stack
}

/// The answer of the field-by-field comparison the stacks had before their components were shared.
fn by_fields(a: &ItemStack, b: &ItemStack) -> bool {
    a.item == b.item && a.count == b.count && a.damage == b.damage && a.data() == b.data()
}

#[test]
fn a_clone_shares_its_components_until_one_of_them_is_written() {
    let stack = enchanted("minecraft:diamond_chestplate", 4);
    let mut clone = stack.clone();
    assert!(Arc::ptr_eq(
        stack.extra.as_ref().unwrap(),
        clone.extra.as_ref().unwrap()
    ));
    assert_eq!(stack, clone);
    // Wear and count are outside the components: still shared, still the same components.
    clone.damage = 12;
    clone.count = 2;
    assert!(Arc::ptr_eq(
        stack.extra.as_ref().unwrap(),
        clone.extra.as_ref().unwrap()
    ));
    assert!(stack.same_extra(&clone));
    assert!(stack.matches_ignoring_damage(&{
        let mut worn = stack.clone();
        worn.damage = 9;
        worn
    }));
    // A write to the clone copies: the stack keeps what it had.
    clone.data_mut().enchantments[0].1 = 3;
    assert!(!Arc::ptr_eq(
        stack.extra.as_ref().unwrap(),
        clone.extra.as_ref().unwrap()
    ));
    assert_eq!(stack.data().unwrap().enchantments[0].1, 4);
    assert_eq!(clone.data().unwrap().enchantments[0].1, 3);
    assert_ne!(stack, clone);
}

#[test]
fn stacks_compare_as_field_by_field() {
    let base = enchanted("minecraft:diamond_chestplate", 4);
    let mut worn = base.clone();
    worn.damage = 30;
    let mut bigger = base.clone();
    bigger.count = 2;
    let mut rewritten = base.clone();
    rewritten.data_mut().enchantments[0].1 = 5;
    // Equal components that are not the same allocation.
    let twin = enchanted("minecraft:diamond_chestplate", 4);
    let plain = ItemStack::new("minecraft:diamond_chestplate", 1);
    let other_item = enchanted("minecraft:iron_chestplate", 4);
    let stacks = [
        &base,
        &worn,
        &bigger,
        &rewritten,
        &twin,
        &plain,
        &other_item,
    ];
    for a in stacks {
        for b in stacks {
            assert_eq!(a == b, by_fields(a, b));
            assert_eq!(
                a.matches_ignoring_damage(b),
                a.count == b.count && a.item == b.item && a.data() == b.data()
            );
        }
    }
    assert!(!Arc::ptr_eq(
        base.extra.as_ref().unwrap(),
        twin.extra.as_ref().unwrap()
    ));
    assert_eq!(base, twin);
}
