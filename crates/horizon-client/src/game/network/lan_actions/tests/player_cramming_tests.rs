//! A server player standing in three cows takes cramming damage once
//! `max_entity_cramming` is 2, through the guest's own server tick (#20869).
use crate::game::native_item_places::tests::{guest, open_to_lan};
use horizon_client::{chunk::Chunk, gamerules::Value, mobs::Mob, motion::PlayerMotion};
use horizon_core::geometry::Vec3;

/// The guest's health after ten server ticks among three cows, with the rule at `limit`.
fn health_after_ticks(limit: i32) -> f32 {
    let mut health = 0.0;
    mod_platform::testing::with_mods(Vec::new().into(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            open_to_lan(game);
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(0, 0));
            assert!(game.ui.rules.set("max_entity_cramming", Value::Int(limit)));
            let at = Vec3::new(8.5, 64.0, 8.5);
            let mut player = guest(1);
            player.position = [at.x, at.y, at.z];
            player.loaded = true;
            player.on_ground = true;
            // The client has loaded the level: `hasClientLoaded` no longer shields it.
            player.load_timeout = 0;
            player.motion = Some(Box::new(PlayerMotion::new(game.motion, at).unwrap()));
            game.lan.as_mut().unwrap().hub.guests.extend([player]);
            let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            for id in 0..3 {
                game.mobs.push(Mob::new(9000 + id, cow.clone(), at, 0.0));
            }
            for _ in 0..10 {
                game.guest_server_tick(1);
            }
            let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            health = g.motion.as_ref().unwrap().health.health();
        });
    });
    health
}

#[test]
#[ignore = "daily"]
fn three_cows_cram_a_player_when_the_rule_is_two() {
    // Three cows are one fewer than the default 24 needs: no hurt.
    assert_eq!(health_after_ticks(24), 20.0);
    // With the rule at 2 they are more than `maxEntityCramming - 1`: one hurt of 6 lands
    // (the next ones fall in its 20-tick cooldown).
    assert_eq!(health_after_ticks(2), 14.0);
}
