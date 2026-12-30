/// `OminousItemSpawner.spawnItem`: `TridentItem` is a `ProjectileItem`, so a
/// trident is shot straight down as a `ThrownTrident` (one item, pickup
/// disallowed by `AbstractArrow.setOwner`, the spawner its owner), not
/// dropped as an item.
#[test]
#[ignore = "daily"]
fn a_spawners_trident_is_thrown_down_not_dropped() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.ominous_spawners.clear();
        game.dropped.clear();
        game.tridents.clear();
        let (tag, _) = horizon_core::nbt::parse_snbt(
            "{Pos:[0.5d,80d,0.5d],item:{id:\"minecraft:trident\",count:1},spawn_item_after_ticks:1L}",
        )
        .unwrap();
        game.load_ominous_item_spawner(tag);
        let spawner = game.ominous_spawners[0].uuid;
        game.tick_ominous_item_spawners();
        assert!(game.ominous_spawners.is_empty());
        assert!(
            game.dropped.is_empty(),
            "no item entity: {:?}",
            game.dropped
                .iter()
                .map(|e| &e.stack.item)
                .collect::<Vec<_>>()
        );
        assert_eq!(game.tridents.len(), 1);
        let t = &game.tridents[0];
        assert_eq!(&*t.stack.item, "minecraft:trident");
        assert_eq!(t.stack.count, 1);
        assert_eq!(t.pickup, horizon_client::arrows::Pickup::Disallowed);
        assert_eq!(t.owner_uuid, Some(spawner));
        assert_eq!([t.position.x, t.position.y, t.position.z], [0.5, 80.0, 0.5]);
        // Power 1.1 down, spread by uncertainty 6 (each axis at most
        // 0.0172275 * 6 off the direction before the power).
        let off = 0.017_227_5 * 6.0 * 1.1 + 1e-9;
        assert!((t.velocity.y + 1.1).abs() <= off, "{:?}", t.velocity);
        assert!(t.velocity.x.abs() <= off && t.velocity.z.abs() <= off);
    });
}

/// `Entity.<init>` makes a UUID from the spawner's own random whether the spawner is new or
/// loaded with a saved one, so its trident takes the next seed's random (#31815).
#[test]
#[ignore = "daily"]
fn a_spawner_takes_its_own_random_before_its_tridents() {
    use horizon_client::items::ItemStack;
    crate::game::native_entity_refs::tests::with_game(|game| {
        for loaded in [true, false] {
            game.ominous_spawners.clear();
            game.tridents.clear();
            horizon_client::random_source::repeat_seeds(20775, || {
                if loaded {
                    let (tag, _) = horizon_core::nbt::parse_snbt(
                        "{UUID:[I;20775,0,0,1],Pos:[0.5d,80d,0.5d],item:{id:\"minecraft:trident\",count:1},spawn_item_after_ticks:1L}",
                    )
                    .unwrap();
                    game.load_ominous_item_spawner(tag);
                    assert_eq!(game.ominous_spawners[0].uuid, [20775, 0, 0, 1]);
                } else {
                    let item = ItemStack::new("minecraft:trident", 1);
                    game.add_ominous_item_spawner(item, [0.5, 80.0, 0.5], 1);
                }
                game.tick_ominous_item_spawners();
            });
            // `Projectile.shoot` drawn from `java.util.Random` of the second seed, past its UUID.
            let expected = [-0.056435118740, -1.103688391626, -0.075176464400];
            let v = game.tridents[0].velocity;
            for (got, expected) in [v.x, v.y, v.z].into_iter().zip(expected) {
                assert!((got - expected).abs() < 1e-9, "loaded {loaded}: {v:?}");
            }
        }
    });
}
