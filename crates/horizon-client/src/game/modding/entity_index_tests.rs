//! `native_walk_entity` finds an entity through the resident table (the id's row, then
//! a search of the owning list by join number) and gives the handle the walk over every list gives: for ids of every
//! walked list, for an id that left, for a kind the walk does not hold, for a lifted list and after removals shift the
//! indexes. Needs prepared resources, like the other native tests.
use super::Game;
use super::entity::{Entity as _, EntityHandle, with_entity};
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::join_seq::RestoreOrder;

/// The ids of every entity a walk lists, in walk order.
fn walked_ids(game: &Game<'_>) -> Vec<u32> {
    let mut ids = Vec::new();
    for h in game.entity_handles() {
        ids.push(with_entity!(game, h, e => e.id()));
    }
    ids
}

/// Every id from 0 to past the highest asks both ways; the index must agree with the walk.
fn check_all(game: &Game<'_>, expect_indexed: &[u32]) {
    let top = walked_ids(game).into_iter().max().unwrap_or(0) + 3;
    for id in 0..=top {
        let walk = game.linear_walk_entity(id);
        assert_eq!(game.native_walk_entity(id), walk, "id {id}");
        if let Some(h) = game.indexed_walk_entity(id) {
            assert_eq!(Some(h), walk, "id {id}: the index named another entity");
        }
    }
    for &id in expect_indexed {
        assert!(
            game.indexed_walk_entity(id).is_some(),
            "id {id} did not go through the index"
        );
    }
}

#[test]
#[ignore = "daily"]
fn the_entity_index_names_the_entity_the_walk_names() {
    with_game(|game| {
        for kind in [
            "minecraft:pig",
            "minecraft:pig",
            "minecraft:pig",
            "minecraft:tnt",
            "minecraft:firework_rocket",
            "minecraft:trident",
            "minecraft:armor_stand",
            // A kind the walk does not hold: both ways find nothing.
            "minecraft:area_effect_cloud",
        ] {
            game.summon_with_nbt(kind, [0.5, 70.0, 0.5], "{}").unwrap();
        }
        // Kinds that live in the projectile list, the boat and cart lists and the orb list:
        // each one is asked both ways (a kind this build cannot summon is skipped, the walk then does not list it).
        for kind in [
            "minecraft:snowball",
            "minecraft:arrow",
            "minecraft:oak_boat",
            "minecraft:minecart",
            "minecraft:experience_orb",
        ] {
            let _ = game.summon_with_nbt(kind, [2.5, 70.0, 0.5], "{}");
        }
        game.lan_assign_ids();
        let walked = walked_ids(game);
        assert!(walked.len() >= 7, "the walk lists {walked:?}");
        check_all(game, &walked);
        // The cloud is not in the walk: the table knows it, the index says nothing, the walk finds nothing.
        let cloud = game.breath_clouds[0].id;
        assert!(!walked.contains(&cloud));
        assert_eq!(game.indexed_walk_entity(cloud), None);
        assert_eq!(game.native_walk_entity(cloud), None);

        // A removal shifts the indexes of the entities behind it.
        let first = game.mobs[0].id;
        let second = game.mobs[1].id;
        game.mobs.remove(0);
        let walked = walked_ids(game);
        assert!(!walked.contains(&first));
        assert!(walked.contains(&second));
        check_all(game, &walked);
        assert_eq!(game.native_walk_entity(first), None);
        assert_eq!(game.native_walk_entity(second), Some(EntityHandle::Mob(0)));

        // A lifted list holds nothing for the moment: the index leaves it to the walk, which finds nothing.
        let lifted = game.mobs.lift();
        assert_eq!(game.indexed_walk_entity(second), None);
        assert_eq!(game.native_walk_entity(second), None);
        game.mobs.restore(lifted, RestoreOrder::SurvivorsFirst);
        assert_eq!(game.native_walk_entity(second), Some(EntityHandle::Mob(0)));
        assert!(game.indexed_walk_entity(second).is_some());
    });
}
