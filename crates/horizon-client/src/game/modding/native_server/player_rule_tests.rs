use super::super::native_guest_turn_tests::with_guests;
use super::*;

/// The guests of `with_guests` are rows 0 and 1; both stand in the level in place.
fn in_this_level(game: &mut Game<'_>) {
    let level = game.dim.id().to_owned();
    game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
        g.dimension = level.as_str().into();
    });
}

fn at(dimension: &str, [x, y, z]: [i32; 3]) -> GlobalPos {
    GlobalPos::new(
        Identifier::parse(dimension).unwrap(),
        BlockPos::new(x, y, z),
    )
}

fn respawn(dimension: &str, pos: [i32; 3], yaw: f32, forced: bool) -> PlayerRespawnConfig {
    PlayerRespawnConfig {
        position: at(dimension, pos),
        yaw,
        forced,
    }
}

/// `/spawnpoint`'s write and `getRespawnConfig`'s read, on each player's own record.
#[test]
#[ignore = "daily"]
fn a_respawn_point_is_read_and_written_in_the_players_own_record() {
    with_guests(|game| {
        let (a, b) = (game.player(12).unwrap(), game.player(13).unwrap());
        assert_eq!(a.respawn_config(&*game), Some(None), "none until set");

        // The yaw wraps as `RespawnData.of` does: 270 degrees is -90.
        let nether = "minecraft:the_nether";
        assert!(a.set_respawn_config(game, Some(respawn(nether, [1, 2, 3], 270.0, true))));
        assert_eq!(
            a.respawn_config(&*game),
            Some(Some(respawn(nether, [1, 2, 3], -90.0, true)))
        );
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0].respawn_elsewhere,
            Some((nether.into(), [1, 2, 3], -90.0, 0.0, true)),
            "the record a respawn reads"
        );
        assert_eq!(
            b.respawn_config(&*game),
            Some(None),
            "the other is untouched"
        );

        // The acting player reads the point swapped into place.
        let seen = game.as_guest(12, |game| a.respawn_config(&*game)).unwrap();
        assert_eq!(seen, Some(Some(respawn(nether, [1, 2, 3], -90.0, true))));

        // Refused writes change nothing: a dimension the game does not have, a yaw that is not a number.
        let nowhere = respawn("test:nowhere", [9, 9, 9], 0.0, false);
        assert!(!a.set_respawn_config(game, Some(nowhere)));
        let not_a_number = respawn(nether, [9, 9, 9], f32::NAN, false);
        assert!(!a.set_respawn_config(game, Some(not_a_number)));
        assert_eq!(
            a.respawn_config(&*game),
            Some(Some(respawn(nether, [1, 2, 3], -90.0, true)))
        );

        // None forgets it.
        assert!(a.set_respawn_config(game, None));
        assert_eq!(a.respawn_config(&*game), Some(None));
        assert_eq!(
            game.lan.as_ref().unwrap().hub.guests[0].respawn_elsewhere,
            None
        );
    });
}

/// The write goes through `spawn_point_change`, so a mod's `player_set_spawn` veto refuses it, as it does `/spawnpoint`.
#[test]
#[ignore = "daily"]
fn a_mods_veto_refuses_the_respawn_write() {
    struct Veto;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Veto {
        fn player_set_spawn(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::PlayerSetSpawnEvent,
        ) -> mod_api::Flow {
            mod_api::Flow::Cancel
        }
    }
    let mods = vec![mod_api::ModEntry::new("veto", Box::new(Veto))].into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            let a = game.player(12).unwrap();
            let overworld = "minecraft:overworld";
            let config = respawn(overworld, [1, 2, 3], 0.0, false);
            assert!(!a.set_respawn_config(game, Some(config)));
            assert_eq!(a.respawn_config(&*game), Some(None));
        });
    });
}

/// The client's text-filtering option, as its `ClientInformation` said.
#[test]
#[ignore = "daily"]
fn text_filtering_is_what_the_clients_information_said() {
    with_guests(|game| {
        let (a, b) = (game.player(12).unwrap(), game.player(13).unwrap());
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.info.text_filtering = true;
        });
        assert_eq!(a.text_filtering(&*game), Some(true));
        assert_eq!(b.text_filtering(&*game), Some(false));
        // A later `ClientInformation` replaces it.
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.info.text_filtering = false;
        });
        assert_eq!(a.text_filtering(&*game), Some(false));
    });
}

/// The sleep reads and the counter write, with the night skip's own counts as the oracle.
#[test]
#[ignore = "daily"]
fn sleep_eligibility_and_the_timer_follow_the_players_state() {
    with_guests(|game| {
        in_this_level(game);
        let (a, b) = (game.player(12).unwrap(), game.player(13).unwrap());
        let (active, sleeping, deep) = game.sleep_counts();
        assert_eq!(a.sleep_timer(&*game), Some(0));
        assert_eq!(a.counts_for_sleep(&*game), Some(true));
        assert_eq!(a.sleep_ignored(&*game), Some(false));

        // A player in bed at 100 ticks is one of the deep sleepers the night waits for.
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.bed = Some([5, 64, 5]);
        });
        assert!(a.set_sleep_timer(game, 100));
        assert_eq!(a.sleep_timer(&*game), Some(100));
        assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].sleep_timer, 100);
        assert_eq!(game.sleep_counts(), (active, sleeping + 1, deep + 1));
        // The wake-up fade's last value is allowed; one past it is not, and changes nothing.
        assert!(a.set_sleep_timer(game, 109));
        assert!(!a.set_sleep_timer(game, 110));
        assert_eq!(a.sleep_timer(&*game), Some(109));

        // Ignoring leaves an out-of-bed player out of the count, and an in-bed one in.
        assert!(b.set_sleep_ignored(game, true));
        assert_eq!(b.sleep_ignored(&*game), Some(true));
        assert_eq!(b.counts_for_sleep(&*game), Some(false));
        assert_eq!(game.sleep_counts().0, active - 1);
        assert!(a.set_sleep_ignored(game, true));
        assert_eq!(a.counts_for_sleep(&*game), Some(true), "in bed");
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |g| g.bed = None);
        assert_eq!(a.counts_for_sleep(&*game), Some(false), "out of bed");
        assert!(a.set_sleep_ignored(game, false));
        assert!(b.set_sleep_ignored(game, false));
        assert_eq!(a.counts_for_sleep(&*game), Some(true));

        // A spectator is never counted.
        game.lan.as_mut().unwrap().hub.guests.update(1, |g| {
            g.game_mode = 3;
        });
        assert_eq!(b.counts_for_sleep(&*game), Some(false));

        // The acting player's state is the one in place.
        let seen = game
            .as_guest(12, |game| {
                (a.sleep_timer(&*game), a.counts_for_sleep(&*game))
            })
            .unwrap();
        assert_eq!(seen, (Some(109), Some(true)));
    });
}
