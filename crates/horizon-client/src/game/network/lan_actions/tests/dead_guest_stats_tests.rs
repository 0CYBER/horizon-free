//! `ServerPlayer.doTick`: a dead player still awards `PLAY_TIME` and
//! `TOTAL_WORLD_TIME` (and `TIME_SINCE_REST` out of bed) every tick, while
//! `TIME_SINCE_DEATH` counts only while alive. A LAN guest on the death
//! screen takes the same per-tick counters as the host player does.
use crate::game::native_entity_refs::tests::with_game;
use crate::game::native_item_places::tests::{guest, open_to_lan};

#[test]
#[ignore = "daily"]
fn a_dead_guest_still_accumulates_tick_stats() {
    if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
        return;
    }
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            open_to_lan(game);
            let mut player = guest(1);
            player.loaded = true;
            player.dead = true;
            player.health = 0.0;
            game.lan.as_mut().unwrap().hub.guests.push(player);
            game.tick_guests();
            let play = &game.lan.as_ref().unwrap().play[&1];
            assert_eq!(play.stats.get("custom", "minecraft:play_time"), 1);
            assert_eq!(play.stats.get("custom", "minecraft:total_world_time"), 1);
            assert_eq!(play.stats.get("custom", "minecraft:time_since_rest"), 1);
            assert_eq!(play.stats.get("custom", "minecraft:time_since_death"), 0);
        });
    });
}
