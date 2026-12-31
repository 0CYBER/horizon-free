use super::super::native_entity_refs::tests::with_game;
use super::super::native_item_places::tests::{guest, open_to_lan};
use horizon_client::chunk::Chunk;
use mod_api::{Hooks, LevelDimension, ModEntry, PlayerRespawnPositionEvent, ServerHost};
use std::sync::{Arc, Mutex};

/// What the hook heard: the player's UUID, the original level and point,
/// and whether the block was missing.
type Heard = Arc<Mutex<Vec<(u128, LevelDimension, [f64; 3], bool)>>>;

/// Moves every respawn ten blocks east, turns the player north, and
/// keeps no respawn point for next time.
struct East(Heard);
#[mod_api::__subscriptions]
impl Hooks for East {
    fn player_respawn_position(&self, _: &mut dyn ServerHost, e: &mut PlayerRespawnPositionEvent) {
        let row = (
            e.player.uuid(),
            e.original_level,
            e.original_position,
            e.missing_respawn_block,
        );
        self.0.lock().unwrap().push(row);
        e.position[0] += 10.0;
        e.yaw = 180.0;
        e.copy_original_spawn_position = false;
    }
}

/// `PlayerRespawnPositionEvent` on a server: a guest whose forced point
/// needs no block respawns there, the mod hears that point with the
/// player's handle, and its new point, facing and copy choice are what
/// the player gets.
#[test]
#[ignore = "daily"]
fn a_mod_moves_a_respawn_and_drops_the_point() {
    let heard = Heard::default();
    let mods = vec![ModEntry::new("east", Box::new(East(heard.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            open_to_lan(game);
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let mut player = guest(1);
            player.dead = true;
            player.spawn = Some([5.5, 64.0, 5.5]);
            game.lan.as_mut().unwrap().hub.guests.push(player);
            game.guest_respawn(1);
            let heard = heard.lock().unwrap();
            let [(uuid, level, original, missing)] = heard[..] else {
                panic!("heard {heard:?}");
            };
            assert_eq!(
                (uuid, level, missing),
                (123, LevelDimension::Overworld, false)
            );
            let g = &game.lan.as_ref().unwrap().hub.guests[0];
            assert!(!g.dead);
            assert_eq!(g.position, [original[0] + 10.0, original[1], original[2]]);
            assert_eq!(g.yaw, 180.0);
            assert_eq!((g.spawn, &g.respawn_elsewhere), (None, &None));
        });
    });
}

/// Hears each respawn's facing and changes nothing.
struct Listen(Arc<Mutex<Vec<([f64; 3], f32, f32)>>>);
#[mod_api::__subscriptions]
impl Hooks for Listen {
    fn player_respawn_position(&self, _: &mut dyn ServerHost, e: &mut PlayerRespawnPositionEvent) {
        self.0.lock().unwrap().push((*e.position, e.yaw, e.pitch));
    }
}

/// A mod that only listens changes nothing: the guest respawns at its
/// point facing the respawn direction, not the way it died, and keeps
/// the point.
#[test]
#[ignore = "daily"]
fn a_listening_mod_leaves_the_respawn_as_it_was() {
    let heard = Arc::default();
    let mods = vec![ModEntry::new(
        "listen",
        Box::new(Listen(Arc::clone(&heard))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            open_to_lan(game);
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let mut player = guest(1);
            player.dead = true;
            (player.yaw, player.pitch) = (90.0, 30.0);
            player.spawn = Some([5.5, 64.0, 5.5]);
            game.lan.as_mut().unwrap().hub.guests.push(player);
            game.guest_respawn(1);
            let heard = heard.lock().unwrap();
            let [(found, yaw, pitch)] = heard[..] else {
                panic!("heard {heard:?}");
            };
            assert_eq!((yaw, pitch), (0.0, 0.0), "told the respawn facing");
            let g = &game.lan.as_ref().unwrap().hub.guests[0];
            assert!(!g.dead);
            assert_eq!(g.position, found);
            assert_eq!((g.yaw, g.pitch), (0.0, 0.0));
            assert_eq!(g.spawn, Some([5.5, 64.0, 5.5]));
        });
    });
}
