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
        game.as_guest(12, |g| {
            g.attack_ticks = 100;
            g.player.as_mut().unwrap().health.tick_count = 27;
        })
        .unwrap();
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
        let attacker = game.living(game.entity(12).unwrap()).unwrap();
        let target = game.living(game.entity(13).unwrap()).unwrap();
        assert_eq!(attacker.last_hurt_mob(game), Some((target.entity(), 27)));
        assert_eq!(target.last_hurt_mob(game), None);

        // A projectile runs on the victim's turn, not the shooter's.
        use horizon_client::mobs::Who;
        use horizon_client::projectiles::{Hit, Projectile, ProjectileKind};
        let at = Vec3::new(3.0, 64.0, 5.0);
        let mut arrow = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            at,
            Some(Who::Player),
        );
        arrow.guest = Some(12);
        arrow.velocity = Vec3::new(1.0, 0.0, 0.0);
        game.as_guest(12, |g| g.player.as_mut().unwrap().health.tick_count = 35)
            .unwrap();
        let hit = Hit::Entity {
            who: Who::Mob(13),
            at,
        };
        let victim = game.projectile_pvp_victim(&arrow, hit).unwrap();
        game.projectile_hits_player(&arrow, hit, victim).unwrap();
        assert_eq!(attacker.last_hurt_mob(game), Some((target.entity(), 35)));
        assert_eq!(target.last_hurt_mob(game), None);
        game.tick_player_hurt_target(Some(12));
        assert_eq!(attacker.last_hurt_mob(game), Some((target.entity(), 35)));
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |g| g.dead = true)
            .unwrap();
        game.tick_player_hurt_target(Some(12));
        assert_eq!(attacker.last_hurt_mob(game), None);
    });
}

/// A guest who cannot see a hidden player cannot melee-hit them through `guest_attack`; once
/// they have permission to see the hidden player, the attack lands normally.
#[test]
#[ignore = "daily"]
fn a_guest_cannot_attack_a_hidden_player_they_cannot_see() {
    with_guests(|game| {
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

        // Hide guest 13 at level 3; guest 12 (permission 0) cannot see or hit them.
        game.lan.as_mut().unwrap().hub.hidden.insert(13, 3);
        let gi = game.guest_index(12).unwrap();
        assert_eq!(game.guest_attack(12, gi, 13), Ok(false));
        assert_eq!(health(game), full);

        // Grant guest 12 permission 3 so they can see guest 13: attack now lands.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| guest.permission = 3)
            .unwrap();
        assert_eq!(game.guest_attack(12, gi, 13), Ok(true));
        assert!(health(game) < full);
    });
}

/// The victim's ring, and so its position in the attacker's recording, is learnt only from an
/// attack that passes the reach check.
#[test]
#[ignore = "daily"]
fn a_refused_attack_records_nothing_of_its_target() {
    with_guests(|game| {
        let dir = std::env::temp_dir().join(format!("horizon-pvp-reach-{}", std::process::id()));
        let mut config = horizon_anticheat::Config {
            log: String::new(),
            ..Default::default()
        };
        config.recorder.enabled = true;
        config.recorder.dir = dir.to_string_lossy().into_owned();
        let hub = &mut game.lan.as_mut().unwrap().hub;
        hub.set_anticheat(config);
        hub.watch_combat(13);
        hub.update_guest(13, |guest| guest.position = [60.0, 64.0, 5.0])
            .unwrap();
        let gi = game.guest_index(12).unwrap();
        assert!(game.guest_attack(12, gi, 13).is_err());
        assert!(game.lan.as_ref().unwrap().hub.combatants_of(13).is_empty());
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(13, |guest| guest.position = [3.0, 64.0, 5.0])
            .unwrap();
        let _ = game.guest_attack(12, gi, 13);
        assert_eq!(game.lan.as_ref().unwrap().hub.combatants_of(13), [12]);
        let _ = std::fs::remove_dir_all(dir);
    });
}
