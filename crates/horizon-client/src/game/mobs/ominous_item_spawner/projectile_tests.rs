/// `OminousItemSpawner.spawnItem`: `TridentItem` is a `ProjectileItem`, so a
/// trident is shot straight down as a `ThrownTrident` (one item, pickup
/// allowed, the spawner its owner), not dropped as an item.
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
        assert_eq!(t.pickup, horizon_client::arrows::Pickup::Allowed);
        assert_eq!(t.owner_uuid, Some(spawner));
        assert_eq!([t.position.x, t.position.y, t.position.z], [0.5, 80.0, 0.5]);
        // Power 1.1 down, spread by uncertainty 6 (each axis at most
        // 0.0172275 * 6 off the direction before the power).
        let off = 0.017_227_5 * 6.0 * 1.1 + 1e-9;
        assert!((t.velocity.y + 1.1).abs() <= off, "{:?}", t.velocity);
        assert!(t.velocity.x.abs() <= off && t.velocity.z.abs() <= off);
    });
}
