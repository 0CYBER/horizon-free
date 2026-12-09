//! The API form of an engine stack (`TryIntoApi for ItemStack`, what the mods' hooks are
//! handed) is the same whether it was kept from a stack of the same content or made now: for a table of stacks asked
//! again and again and in a mixed order, after the edits a hit makes (wear, count, enchantments in another order, a
//! component set and removed). Needs prepared resources, like the other native tests.
use crate::game::api_values::TryIntoApi;
use horizon_client::items::ItemStack;
use horizon_gameplay::api_values::convert_uncached;
use std::sync::Arc;

fn table() -> Vec<ItemStack> {
    let mut out = vec![
        ItemStack::new("minecraft:stone", 1),
        ItemStack::new("minecraft:stone", 64),
        ItemStack::new("minecraft:diamond_sword", 1),
    ];
    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
    sword.damage = 17;
    out.push(sword.clone());
    sword.data_mut().enchantments = vec![
        (Arc::from("minecraft:sharpness"), 5),
        (Arc::from("minecraft:looting"), 3),
    ];
    out.push(sword.clone());
    // The same levels in the other order: equal for `==`, a different patch.
    sword.data_mut().enchantments.reverse();
    out.push(sword.clone());
    sword.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("Blade".into()));
    out.push(sword.clone());
    let mut unbreakable = sword.clone();
    unbreakable.data_mut().set_other(
        "minecraft:unbreakable",
        Some(horizon_core::nbt::Tag::Compound(Default::default())),
    );
    out.push(unbreakable);
    out.push(ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:strong_healing"));
    out.push(ItemStack::new("minecraft:iron_chestplate", 1));
    // Not an item of the registry, and a count of zero: the errors.
    out.push(ItemStack::new("test:not_an_item", 1));
    out.push(ItemStack::new("minecraft:stone", 0));
    out
}

#[test]
#[ignore = "daily"]
fn a_kept_api_stack_is_the_stack_made_now() {
    crate::game::native_entity_refs::tests::with_game(|_game| {
        let stacks = table();
        let made: Vec<_> = stacks.iter().map(convert_uncached).collect();
        for round in 0..3 {
            for (i, s) in stacks
                .iter()
                .enumerate()
                .chain(stacks.iter().enumerate().rev())
            {
                assert_eq!(
                    s.try_into_api(),
                    made[i],
                    "stack {i} ({s:?}), round {round}"
                );
            }
        }
        // After the edits a hit makes: each answer is the one a conversion from the start gives for the edited stack.
        let mut worn = stacks[2].clone();
        let before = worn.try_into_api();
        worn.damage += 3;
        let after = worn.try_into_api();
        assert_ne!(after, before, "the wear shows");
        assert_eq!(after, convert_uncached(&worn));
        worn.count = 2;
        assert_eq!(worn.try_into_api(), convert_uncached(&worn));
        worn.data_mut().set_other("minecraft:unbreakable", None);
        assert_eq!(worn.try_into_api(), convert_uncached(&worn));
        // A mod that writes into the stack it was handed does not change the kept one.
        if let Ok(mut handed) = stacks[2].try_into_api() {
            handed.set_damage(9);
            assert_eq!(stacks[2].try_into_api(), made[2]);
        }
    });
}
