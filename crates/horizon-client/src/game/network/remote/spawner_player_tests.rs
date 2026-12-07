//! `BaseSpawner.clientTick` on a server's client, with players other than the viewer.
use super::super::native_entity_refs::tests::with_game;
use horizon_client::{
    containers::BlockEntity,
    mobs::{
        Mob,
        spawner::{Spawner, SpawnerExt},
    },
    tab_list::{SPECTATOR, TabPlayer},
};
use horizon_core::geometry::Vec3;

/// Another player 0.5 blocks from a spawner 100 blocks from the viewer makes its mob spin:
/// `hasNearbyAlivePlayer` loops over `ClientLevel.players()`, and every loaded spawner
/// client-ticks. The same player in spectator mode doesn't.
#[test]
#[ignore = "daily"]
fn another_player_near_a_far_spawner_spins_its_mob() {
    with_game(|game| {
        game.options.execution_role = super::super::execution_role::ExecutionRole::Client;
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "viewer").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.profile = 456;
        remote.entity_id = 42;
        remote.level_players.insert(66, 789);
        let kind = game.res.player_type().clone().unwrap();
        game.mobs
            .push(Mob::new(66, kind, Vec3::new(100.5, 64.0, 0.5), 0.0));
        game.player =
            Some(horizon_client::motion::PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        let key = (100, 64, 0);
        let tag = horizon_core::nbt::parse_snbt("{SpawnData:{entity:{id:\"zombie\"}}}")
            .unwrap()
            .0;
        game.world
            .block_entities
            .insert(key, BlockEntity::Spawner(Box::new(Spawner::load(&tag))));
        let spin = |game: &super::Game<'_>| match game.world.block_entities.get(&key) {
            Some(BlockEntity::Spawner(s)) => s.spin,
            _ => panic!("the spawner is gone"),
        };
        game.tick_remote_spawners();
        let turned = spin(game);
        assert!(turned > 0.0, "the mob turns for the other player: {turned}");
        let mut spectator = TabPlayer::new(789, "near");
        spectator.game_mode = SPECTATOR;
        game.remote
            .as_mut()
            .unwrap()
            .tab_players
            .insert(789, spectator);
        game.tick_remote_spawners();
        assert_eq!(spin(game), turned, "a spectator is no player near");
    });
}
