//! `Pufferfish.playerTouch`: the sting game event (`ClientboundGameEventPacket.PUFFER_FISH_STING`)
//! goes out only inside the `hurtServer` branch, and only when the fish is not
//! silent; the poison follows it.
use crate::game::Game;
use horizon_client::mobs::Mob;
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::play::Clientbound;

/// One puffed (state 2) pufferfish at the test player's position.
fn puffed_fish(game: &Game<'_>, silent: bool) -> Mob {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:pufferfish")
        .unwrap()
        .clone();
    let mut fish = Mob::new(9001, kind, Vec3::new(8.5, 66.0, 8.5), 0.0);
    fish.extra.size = 2;
    fish.silent = silent;
    fish
}

/// A game with a window player at (8.5, 66, 8.5) and no pufferfish. The
/// server acts for the guest `lan_acting`: `playerTouch` runs there, and the
/// event it sends reaches that player's own client.
fn with_player(test: impl FnOnce(&mut Game<'_>)) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.creative = false;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 66.0, 8.5)).unwrap());
        crate::game::native_entity_refs::tests::bind_local_player(game, 1, 1);
        game.lan_acting = Some(7);
        game.lan_acting_name = Some("PufferfishTest".into());
        crate::game::native_entity_refs::tests::bind_acting_guest(game);
        test(game);
    });
}

/// A game whose window player touches one puffed (state 2) pufferfish.
fn with_fish(silent: bool, test: impl FnOnce(&mut Game<'_>)) {
    with_player(|game| {
        let fish = puffed_fish(game, silent);
        game.mobs.push(fish);
        test(game);
    });
}

/// The game events the stung player's client was sent, as `(event, parameter)`.
fn stings(game: &Game<'_>) -> Vec<(u8, f32)> {
    game.guest_packets
        .iter()
        .filter_map(|packet| match packet {
            Clientbound::GameEvent(e) => Some((e.event, e.param)),
            _ => None,
        })
        .collect()
}

fn health(game: &Game<'_>) -> f32 {
    game.player.as_ref().unwrap().health.health()
}

#[test]
#[ignore = "daily"]
fn the_sting_event_goes_out_once_per_accepted_hit() {
    with_fish(false, |g| {
        g.touch_pufferfish();
        assert_eq!(health(g), 17.0, "1 + PuffState 2 of damage landed");
        assert_eq!(stings(g), vec![(9, 0.0)], "PUFFER_FISH_STING, parameter 0");
        let poison = g.potions.effects.get("poison").expect("poisoned");
        assert_eq!((poison.duration, poison.amplifier), (120, 0));
        // A second touch inside the hurt cooldown is refused (`hurtServer` is
        // false): no damage and no event.
        g.touch_pufferfish();
        assert_eq!(health(g), 17.0, "the cooldown refused the second hit");
        assert_eq!(stings(g).len(), 1, "a refused hit sends nothing");
    });
}

#[test]
#[ignore = "daily"]
fn a_fish_spawning_after_an_absent_touch_stings_on_the_next_touch() {
    with_player(|g| {
        // No pufferfish in the level: the touch caches "absent" at this stamp.
        g.touch_pufferfish();
        assert_eq!(health(g), 20.0, "nothing to sting with");
        assert!(stings(g).is_empty(), "no fish, no event");
        // A puffed fish spawns beside the player, bumping the list stamp.
        let fish = puffed_fish(g, false);
        g.mobs.push(fish);
        // The bumped stamp must rescan instead of reusing the cached
        // "absent", so this touch stings via the fish that just spawned.
        g.touch_pufferfish();
        assert_eq!(health(g), 17.0, "1 + PuffState 2 of damage landed");
        assert_eq!(stings(g), vec![(9, 0.0)], "PUFFER_FISH_STING, parameter 0");
        let poison = g.potions.effects.get("poison").expect("poisoned");
        assert_eq!((poison.duration, poison.amplifier), (120, 0));
    });
}

#[test]
#[ignore = "daily"]
fn a_silent_fish_damages_and_poisons_without_the_sting() {
    with_fish(true, |g| {
        g.touch_pufferfish();
        assert_eq!(health(g), 17.0, "the damage still lands");
        assert!(g.potions.effects.get("poison").is_some(), "the poison too");
        assert!(stings(g).is_empty(), "a silent fish sends no event");
    });
}
