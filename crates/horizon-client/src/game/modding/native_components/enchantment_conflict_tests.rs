use super::ItemStack;
use crate::game::api_values::{stack_value, test_snapshot};
use crate::game::native_entity_refs::tests::with_game;
use horizon_core::random::RandomSource;
use mod_api::{Identifier, ItemResource, LevelRef, WorldEpoch};

#[test]
#[ignore = "daily"]
fn enchanting_a_resource_uses_the_active_levels_random_and_preserves_the_input() {
    with_game(|game| {
        let level = game.level("minecraft:overworld").unwrap();
        let stale = LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
        let stack = ItemStack::new("minecraft:book", 1);
        let resource = ItemResource::of(&test_snapshot(&stack));
        let pool = Identifier::parse("minecraft:in_enchanting_table").unwrap();
        let missing = Identifier::parse("fixture:missing").unwrap();
        let mut expected_random = game.world.random.clone();

        assert!(
            resource
                .enchant_randomly(game, stale, 30, &pool)
                .unwrap()
                .is_none()
        );
        assert!(
            resource
                .enchant_randomly(game, level, 30, &missing)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            game.world.random.clone().next_long(),
            expected_random.clone().next_long()
        );

        // Vanilla still rolls enchantments and advances the RNG at zero power.
        let power = 0;
        let definitions = &game.stations().enchantments;
        let expected = definitions.select(
            game.items(),
            &mut expected_random,
            &stack,
            power,
            definitions.tag("minecraft:in_enchanting_table"),
        );
        assert!(!expected.is_empty());
        let result = resource
            .enchant_randomly(game, level, power, &pool)
            .unwrap()
            .unwrap();
        let result = stack_value(result.as_stack()).unwrap();
        assert_eq!(&*result.item, "minecraft:enchanted_book");
        assert_eq!(result.stored_enchantments().len(), expected.len());
        for (id, level) in expected {
            assert!(result.stored_enchantments().contains(&(id, level)));
        }
        assert!(
            stack_value(resource.as_stack())
                .unwrap()
                .all_enchantments()
                .is_empty()
        );
        assert_eq!(game.world.random.next_long(), expected_random.next_long());
    });
}

/// `Enchantment.areCompatible`: the same enchantment twice and the exclusive sets conflict,
/// others and unknown ids do not.
#[test]
#[ignore = "daily"]
fn enchantments_compatible_follows_the_exclusive_sets() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        assert!(!game.enchantments_compatible("minecraft:sharpness", "minecraft:smite"));
        assert!(!game.enchantments_compatible("minecraft:sharpness", "minecraft:sharpness"));
        assert!(game.enchantments_compatible("minecraft:sharpness", "minecraft:unbreaking"));
        assert!(game.enchantments_compatible("minecraft:sharpness", "mod:unknown"));
    });
}

/// `EnchantmentHelper.modifyDurabilityToRepairFromXp`: runs the stack's `repair_with_xp`
/// effects over the experience points, returning points unchanged when no effect applies.
#[test]
#[ignore = "daily"]
fn durability_to_repair_from_xp_runs_the_stacks_repair_with_xp_effects() {
    with_game(|game| {
        let mut expected_random = game.world.random.clone();

        let mut mending = ItemStack::new("minecraft:diamond_pickaxe", 1);
        mending.enchant("minecraft:mending", 1);
        let mending = ItemResource::of(&test_snapshot(&mending));
        assert_eq!(mending.durability_to_repair_from_xp(game, 7), 14);
        assert_eq!(mending.durability_to_repair_from_xp(game, 0), 0);

        let mut unbreaking = ItemStack::new("minecraft:diamond_pickaxe", 1);
        unbreaking.enchant("minecraft:unbreaking", 3);
        let unbreaking = ItemResource::of(&test_snapshot(&unbreaking));
        assert_eq!(unbreaking.durability_to_repair_from_xp(game, 7), 7);

        assert_eq!(game.world.random.next_long(), expected_random.next_long());
    });
}
