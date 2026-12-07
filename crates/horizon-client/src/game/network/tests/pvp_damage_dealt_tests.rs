//! `Player.attack`'s `wasHurt` block for a player's blow on another player: `setLastHurtMob` and
//! `damageStatsAndHearts` (#20675).
use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::{items::ItemStack, motion::PlayerMotion};
use horizon_core::geometry::Vec3;

/// A guest's full-charge sword blow on another guest counts the health the victim lost, times
/// ten, as the attacker's Damage Dealt, and makes the victim the attacker's last hurt mob.
#[test]
#[ignore = "daily"]
fn a_guest_sword_blow_on_a_guest_counts_damage_dealt() {
    with_guests(|game| {
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |guest| {
            guest.inventory[guest.selected] = Some(ItemStack::new("minecraft:diamond_sword", 1));
        })
        .unwrap();
        let mut victim = PlayerMotion::new(game.motion, Vec3::new(3.0, 64.0, 5.0)).unwrap();
        victim.entity_id = 13;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |guest| {
                guest.motion = Some(Box::new(victim));
                guest.load_timeout = 0;
            })
            .unwrap();
        // A fresh body is a creative one: change the mode away and back so the survival
        // abilities apply to it.
        game.as_guest(13, |g| {
            use horizon_client::command::args::GameMode;
            g.set_game_mode(GameMode::Creative);
            g.set_game_mode(GameMode::Survival);
        })
        .unwrap();
        game.as_guest(12, |g| g.attack_ticks = 100).unwrap();
        let health = |game: &super::Game<'_>| {
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            guest.motion.as_ref().unwrap().health.health()
        };
        let full = health(game);
        let gi = game.guest_index(12).unwrap();
        assert!(game.guest_attack(12, gi, 13).unwrap());
        let lost = full - health(game);
        assert!(lost > 2.0, "lost {lost}");
        let (dealt, last_hurt) = game
            .as_guest(12, |g| {
                (
                    g.stats.get("custom", "minecraft:damage_dealt"),
                    g.combat.last_hurt_mob.map(|(id, _)| id),
                )
            })
            .unwrap();
        assert_eq!(dealt, (lost * 10.0).round() as i32);
        assert_eq!(last_hurt, Some(13));
    });
}
