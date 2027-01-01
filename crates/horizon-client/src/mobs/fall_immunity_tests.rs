//! `LivingEntity.causeFallDamage` hurts nothing in `#fall_damage_immune`: the
//! loaded tag says which mobs those are.
use crate::mobs::world::with_test_world;

#[test]
#[ignore = "daily"]
fn the_vanilla_fall_damage_immune_tag_decides_who_a_fall_hurts() {
    let ran = with_test_world(&[], |_, types| {
        let immune = |id: &str| types.types[id].flags.fall_immune;
        for id in [
            "minecraft:copper_golem",
            "minecraft:iron_golem",
            "minecraft:snow_golem",
            "minecraft:shulker",
            "minecraft:magma_cube",
            "minecraft:cat",
        ] {
            assert!(immune(id), "a fall does not hurt {id}");
        }
        // Only the magma cube is in the tag, not the slime it extends.
        for id in ["minecraft:slime", "minecraft:pig"] {
            assert!(!immune(id), "a fall hurts {id}");
        }
    });
    if !ran {
        eprintln!("skipping: no resources");
    }
}

/// A world's data pack replaces the tag: it decides over the list the game ships.
#[test]
#[ignore = "daily"]
fn a_data_packs_fall_damage_immune_tag_decides_who_a_fall_hurts() {
    let ran = with_test_world(&[], |_, types| {
        let mut items = crate::items::Items::empty();
        std::sync::Arc::make_mut(&mut items.entity_type_tags).insert(
            "minecraft:fall_damage_immune".into(),
            ["minecraft:pig".to_owned()].into_iter().collect(),
        );
        let immune = |id: &str| {
            let kind = std::sync::Arc::new(types.types[id].clone());
            let at = horizon_core::geometry::Vec3::new(0.0, 0.0, 0.0);
            crate::mobs::Mob::new(1, kind, at, 0.0).fall_immune(Some(&items))
        };
        assert!(immune("minecraft:pig"), "the pack adds the pig");
        assert!(!immune("minecraft:cat"), "the pack leaves the cat out");
    });
    if !ran {
        eprintln!("skipping: no resources");
    }
}
