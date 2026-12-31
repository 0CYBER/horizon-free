use super::*;

/// `CatRelaxOnOwnerGoal.giveMorningGift` drops through
/// `LivingEntity.dropFromGiftLootTable`: the gift is rolled from the
/// `cat_morning_gift` table's declared random sequence (the level random
/// is not drawn from, and the sequence stream advances to hold the roll).
#[test]
#[ignore = "daily"]
fn a_cats_morning_gift_is_rolled_from_the_tables_random_sequence() {
    use horizon_world::loot::EntityLootParams;
    super::super::native_entity_refs::tests::with_game(|game| {
        game.load_server_loot();
        let loot = game.server_loot.get().unwrap().clone();
        let table = "minecraft:gameplay/cat_morning_gift";
        let sequence = loot
            .random_sequence(table)
            .expect("the vanilla table declares its random sequence")
            .to_owned();
        assert!(loot.has_table(table));
        let cat_type = game.res.mob_types().get("minecraft:cat").unwrap().clone();
        game.next_entity += 1;
        let cat_id = game.next_entity;
        let cat = Mob::new(cat_id, cat_type, Vec3::new(0.5, 64.0, 0.5), 0.0);
        let params = EntityLootParams {
            this: game.mob_loot_entity(&cat),
            ..EntityLootParams::default()
        };
        game.mobs.push(cat);
        game.level.seed = 2077;
        game.world.random.set_seed(2077);
        game.rand_sequences = Default::default();
        // The gift the sequence stream gives from its start.
        let mut fresh = crate::random_sequences::RandomSequences::default();
        let expected: Vec<String> = loot
            .roll_entity(table, fresh.get(&sequence, 2077), &params)
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| s.item.clone())
            .collect();
        assert!(!expected.is_empty(), "the gift table rolls an item");
        let mut level_random = game.world.random.clone();
        let dropped_before = game.dropped.len();
        game.handle_mob_events(vec![MobEvent::DropGift {
            mob: cat_id,
            table,
            at: [0.5, 64.0, 0.5],
        }])
        .unwrap();
        assert_eq!(
            game.world.random.next_long(),
            level_random.next_long(),
            "the gift roll does not draw from the level random"
        );
        assert!(
            game.rand_sequences.ids().iter().any(|id| id == &sequence),
            "the table's sequence stream was drawn from"
        );
        let dropped: Vec<String> = game.dropped[dropped_before..]
            .iter()
            .map(|d| d.stack.item.to_string())
            .collect();
        assert_eq!(dropped, expected);
    });
}
