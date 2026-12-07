//! `WanderingTraderSpawner.spawn` makes its trader with
//! `EntityType.spawn(level, pos, EVENT)`, which never calls
//! `setPersistenceRequired`: the trader saves `PersistenceRequired: 0b` and
//! counts toward the creature cap while it is around.
use crate::game::*;
use horizon_client::mobs::Species;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn a_spawned_wandering_trader_is_not_persistent() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    // Every column the spawner can try (48 blocks around the player) is
    // resident and has a stone floor to stand on.
    for x in -4..=3 {
        for z in -4..=3 {
            game.world
                .chunks
                .insert((x, z), Arc::new(horizon_client::chunk::Chunk::empty(x, z)));
        }
    }
    for command in [
        "gamerule spawn_mobs false",
        "forceload add -64 -64 63 63",
        "fill -64 63 -64 63 63 -1 stone",
        "fill -64 63 0 63 63 63 stone",
        "tick freeze",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    // One spawn in ten passes the spawner's own 1-in-10 roll.
    let trader = (0..400).find_map(|_| {
        game.spawn_trader();
        game.mobs
            .iter()
            .find(|m| m.species() == Species::WanderingTrader)
            .map(|m| m.id)
    });
    let trader = trader.expect("a trader spawned");
    let mob = game.mobs.iter().find(|m| m.id == trader).unwrap();
    assert!(!mob.persistent, "the trader is not persistent");
    assert!(
        game.run_command(
            "execute if entity @e[type=wandering_trader,nbt={PersistenceRequired:0b}]"
        )
    );
}
