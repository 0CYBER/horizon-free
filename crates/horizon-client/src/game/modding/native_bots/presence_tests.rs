use super::Game;
use crate::game::{native_entity_refs::tests::with_game, native_server::fake_action_tests::fake};
use horizon_client::mobs::spawner::Spawner;
use mod_api::{ActionRefused, FakePlayerPresence, PlayerRef};

/// Keep only the bot near the fixture's stone floor. A second player ten chunks
/// away still loads it at view 20 and is outside the hard despawn radius.
fn farm(game: &mut Game<'_>, simulation: i32) -> PlayerRef {
    let (player, _, real) = fake(game, None, 0);
    game.player = None;
    game.settings.render_distance = 20;
    game.settings.simulation_distance = simulation;
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(real, |g| {
            g.position = [160.5, 64.0, 0.5];
        })
        .unwrap();
    game.update_chunk_tickets();
    player
}

#[test]
#[ignore = "daily"]
fn tickets_follow_teleports_and_stop_with_the_fake() {
    with_game(|game| {
        let player = farm(game, 4);
        let mut presence = FakePlayerPresence::default();
        presence.chunk_tickets = true;
        let real = game.player(1).unwrap();
        assert_eq!(
            game.player_set_fake_presence(real, presence),
            Err(ActionRefused::NotFake)
        );
        assert!(game.entity_teleport_to(player.entity(), [640.5, 64.0, -320.5], None));
        let check = |game: &mut Game<'_>, expected| {
            game.lan_update_streaming();
            game.update_chunk_tickets();
            assert_eq!(
                game.streaming
                    .extra
                    .iter()
                    .any(|(pos, _)| *pos == (40, -21)),
                expected
            );
            assert_eq!(game.tickets.levels().entity_ticking(40, -21), expected);
            assert!(game.player(2).is_none());
            assert!(game.level_players().iter().all(|p| p.uuid != 2));
        };
        check(game, false);
        assert_eq!(
            game.player_set_fake_presence(player, presence),
            Ok(Default::default())
        );
        check(game, true);
        let same = game
            .fake_player(game.level(game.dim.id()).unwrap(), 2, "fake")
            .unwrap();
        assert_eq!(
            game.player_set_fake_presence(same, Default::default()),
            Ok(presence)
        );
        check(game, false);
        game.player_set_fake_presence(player, presence).unwrap();
        assert!(game.player_remove_fake(player));
        let replacement = game
            .fake_player(game.level(game.dim.id()).unwrap(), 2, "fake")
            .unwrap();
        assert!(game.entity_teleport_to(replacement.entity(), [640.5, 64.0, -320.5], None));
        assert_eq!(
            game.player_set_fake_presence(player, presence),
            Err(ActionRefused::Stale)
        );
        check(game, false);
    });
}

#[test]
#[ignore = "daily"]
fn natural_spawn_chunks_and_spawner_delays_opt_in_separately() {
    with_game(|game| {
        let player = farm(game, 12);
        let mut spawner = Spawner {
            spawn_delay: 5,
            required_player_range: 4,
            ..Spawner::default()
        };
        let mut tick = |game: &mut Game<'_>| {
            game.spawn_natural();
            game.server_tick_spawner_of((0, 64, 0), &mut spawner, None)
                .unwrap();
            (
                game.world
                    .inhabited
                    .get(&(0, 0))
                    .copied()
                    .unwrap_or_default(),
                spawner.spawn_delay,
            )
        };
        assert_eq!(tick(game), (0, 5));
        let mut presence = FakePlayerPresence::default();
        presence.natural_spawning = true;
        game.player_set_fake_presence(player, presence).unwrap();
        assert_eq!(tick(game), (1, 5));
        presence.natural_spawning = false;
        presence.spawners = true;
        game.player_set_fake_presence(player, presence).unwrap();
        assert_eq!(tick(game), (1, 4));
        assert!(game.entity_teleport_to(player.entity(), [4.5, 64.5, 0.5], None));
        assert_eq!(tick(game), (1, 4), "exactly at the spawner radius");
        assert!(game.entity_teleport_to(player.entity(), [4.0, 64.5, 0.5], None));
        assert_eq!(tick(game), (1, 3));
    });
}

#[test]
#[ignore = "daily"]
fn despawn_distance_sees_a_bot_on_full_and_despawn_only_ticks() {
    for simulation in [4, 12] {
        with_game(|game| {
            let player = farm(game, simulation);
            game.build_registries();
            game.set_allow_commands(true);
            assert!(game.run_command("difficulty normal"));
            assert!(game.run_command("summon zombie 0.5 64 0.5 {PersistenceRequired:0b}"));
            let zombie = game
                .mobs
                .iter()
                .find(|m| m.kind.id == "minecraft:zombie")
                .unwrap()
                .id;
            assert!(game.entity_tick_list_area()(0, 0));
            assert_eq!(game.entity_ticking_area()(0, 0), simulation == 12);
            let mut presence = FakePlayerPresence::default();
            presence.despawn_protection = true;
            game.player_set_fake_presence(player, presence).unwrap();
            game.tick_creature_entities().unwrap();
            assert!(game.mobs.iter().any(|m| m.id == zombie));
            game.player_set_fake_presence(player, Default::default())
                .unwrap();
            game.tick_creature_entities().unwrap();
            assert!(!game.mobs.iter().any(|m| m.id == zombie));
        });
    }
}
