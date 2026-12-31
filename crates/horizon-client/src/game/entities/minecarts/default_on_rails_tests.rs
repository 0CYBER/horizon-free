use super::*;

#[test]
#[ignore = "daily"]
fn default_behaviour_updates_on_rails_every_tick() {
    super::super::native_entity_refs::tests::with_game(|game| {
        assert!(!game.minecart_improvements());
        let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
        chunk.lit = true;
        game.world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
        let rail = game
            .pack
            .assets
            .registry
            .default_state("minecraft:rail")
            .expect("minecraft:rail state");
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .expect("minecraft:stone state");
        game.world.set(4, 63, 4, stone).unwrap();
        game.world.set(4, 64, 4, rail).unwrap();
        game.world.set(10, 63, 10, stone).unwrap();
        game.carts.push(Minecart::new(
            81,
            CartKind::Rideable,
            Vec3::new(4.5, 64.0, 4.5),
        ));
        assert!(!game.carts[0].on_rails);

        game.tick_carts();
        assert!(
            game.carts[0].on_rails,
            "default minecart behaviour should mark a cart on a rail as on_rails"
        );

        let air = game
            .pack
            .assets
            .registry
            .default_state("minecraft:air")
            .expect("minecraft:air state");
        game.world.set(4, 64, 4, air).unwrap();
        game.tick_carts();
        assert!(
            !game.carts[0].on_rails,
            "default minecart behaviour should clear on_rails when off track"
        );
    });
}

#[test]
fn cart_rider_intent_uses_vanilla_sine_table() {
    let keys = Keys {
        left: true,
        forward: true,
        ..Keys::default()
    };
    let intent = cart_rider_intent(keys, 37.42);
    // Vanilla's 65536-entry Mth table at 37.42°, worked out from its formula.
    assert_eq!(intent, [0.13192018374812897, 0.9912603702316614]);
}
