#![cfg(test)]
//! `PlayerList.respawn`: the respawned player is a new `ServerPlayer`, whose `ItemCooldowns`
//! starts empty, so nothing used just before death stays on cooldown.
use crate::game::native_entity_refs::tests::with_game;
use crate::game::native_item_places::tests::{guest, open_to_lan};
use horizon_client::chunk::Chunk;
use std::sync::Arc;

#[test]
#[ignore = "daily"]
fn a_guest_respawned_after_death_has_no_item_cooldown_left() {
    with_game(|game| {
        open_to_lan(game);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let mut player = guest(1);
        player.dead = true;
        player.spawn = Some([5.5, 64.0, 5.5]);
        let host = game.lan.as_mut().unwrap();
        host.hub.guests.push(player);
        // An ender pearl thrown and a shield an axe disabled just before the killing blow.
        let play = host.play.entry(1).or_default();
        play.cooldowns.add("minecraft:ender_pearl".into(), 20);
        play.shield_cooldown = 100;
        game.guest_respawn(1);
        let host = game.lan.as_ref().unwrap();
        assert!(!host.hub.guests[0].dead);
        let play = &host.play[&1];
        assert!(!play.cooldowns.is_on_cooldown("minecraft:ender_pearl"));
        assert!(play.cooldowns.is_empty());
        assert_eq!(play.shield_cooldown, 0);
    });
}
