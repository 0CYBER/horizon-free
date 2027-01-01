//! Wing contacts exercise the real Game damage/equipment and velocity continuation.
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::{items::ItemStack, motion::PlayerMotion};
use horizon_core::geometry::Vec3;

#[test]
#[ignore = "daily"]
fn wing_contacts_restore_motion_and_sync_only_when_hurt_is_refused() {
    with_game(|g| {
        g.creative = false;
        let initial = Vec3::new(0.25, -0.125, 0.75);
        let push = Vec3::new(0.5, f64::from(0.2_f32), -0.25);
        g.player = Some(PlayerMotion::new(g.motion, Vec3::new(30.0, 64.0, 0.5)).unwrap());
        g.player.as_mut().unwrap().velocity = initial;
        g.armor[1] = Some(ItemStack::new("minecraft:leather_chestplate", 1));
        g.dragon_wing_knock_back(push, false, true);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 15.0);
        assert_eq!(p.velocity, initial.add_vector(push));
        assert!(p.health.sync_velocity);
        assert_eq!(g.armor[1].as_ref().unwrap().damage, 1);

        // A same-strength hit in the cooldown cannot push or wear armor again.
        g.player.as_mut().unwrap().health.sync_velocity = false;
        g.dragon_wing_knock_back(push, false, true);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 15.0);
        assert_eq!(p.velocity, initial.add_vector(push));
        assert!(!p.health.sync_velocity);
        assert_eq!(g.armor[1].as_ref().unwrap().damage, 1);

        // Sitting contacts must restore even a pre-existing sync marker.
        g.player.as_mut().unwrap().health.sync_velocity = true;
        g.dragon_wing_knock_back(push, true, true);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 15.0);
        assert_eq!(p.velocity, initial.add_vector(push));
        assert!(p.health.sync_velocity);
        assert_eq!(g.armor[1].as_ref().unwrap().damage, 1);

        // Outside the cooldown an accepted contact carries another push.
        for _ in 0..10 {
            g.player.as_mut().unwrap().health.advance_clock();
            g.world.game_time += 1;
        }
        g.player.as_mut().unwrap().health.sync_velocity = false;
        g.dragon_wing_knock_back(push, false, true);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 10.0);
        assert_eq!(p.velocity, initial.add_vector(push).add_vector(push));
        assert!(p.health.sync_velocity);
        assert_eq!(g.armor[1].as_ref().unwrap().damage, 2);

        // Creative refusal must stand alone, not be masked by hit cooldown.
        for _ in 0..10 {
            g.player.as_mut().unwrap().health.advance_clock();
            g.world.game_time += 1;
        }
        g.creative = true;
        g.player.as_mut().unwrap().health.sync_velocity = false;
        g.dragon_wing_knock_back(push, false, true);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 10.0);
        assert_eq!(p.velocity, initial.add_vector(push).add_vector(push));
        assert!(!p.health.sync_velocity);
        assert_eq!(g.armor[1].as_ref().unwrap().damage, 2);
    });
}

#[test]
#[ignore = "daily"]
fn a_shield_faces_the_dragons_origin_not_the_wing_push() {
    with_game(|g| {
        g.creative = false;
        g.player = Some(PlayerMotion::new(g.motion, Vec3::ZERO).unwrap());
        g.armor[1] = Some(ItemStack::new("minecraft:leather_chestplate", 1));
        g.inventory[0] = Some(ItemStack::new("minecraft:shield", 1));
        g.selected = 0;
        g.using = Some((0, 20));
        g.yaw = 0.0;
        let mut dragon = super::Dragon::new(Vec3::new(0.0, 0.0, 4.0), 0.0, 1);
        dragon.id = 900;
        g.dragon.replace(dragon);
        assert!(
            g.player_blocking(Some([0.0, 0.0, 4.0]), "minecraft:mob_attack", false)
                .is_some()
        );
        // The source is ahead, although the deliberately independent push points sideways.
        g.dragon_wing_knock_back(Vec3::new(0.5, 0.2, 0.0), false, true);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 20.0);
        assert_eq!(p.velocity, Vec3::ZERO);
        assert!(!p.health.sync_velocity);
        assert_eq!(g.armor[1].as_ref().unwrap().damage, 0);
        // Items.SHIELD uses ItemDamageFunction(3, 1, 1): floor(1 + 5).
        assert_eq!(g.inventory[0].as_ref().unwrap().damage, 6);
    });
}

/// `EnderDragon.knockBack`: a team that forbids friendly fire keeps the
/// player whole (no 5 damage, no armor wear) but the wing push still
/// lands, with no hurt marking its velocity; lifting the gate lets the
/// same contact hurt and carry another push.
#[test]
#[ignore = "daily"]
fn a_team_protected_player_is_pushed_but_not_hurt_by_a_wing() {
    with_game(|g| {
        g.creative = false;
        let initial = Vec3::new(0.25, -0.125, 0.75);
        let push = Vec3::new(0.5, f64::from(0.2_f32), -0.25);
        g.player = Some(PlayerMotion::new(g.motion, Vec3::new(30.0, 64.0, 0.5)).unwrap());
        g.player.as_mut().unwrap().velocity = initial;
        g.armor[1] = Some(ItemStack::new("minecraft:leather_chestplate", 1));
        g.dragon_wing_knock_back(push, false, false);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 20.0);
        assert_eq!(p.velocity, initial.add_vector(push));
        assert!(!p.health.sync_velocity);
        assert_eq!(g.armor[1].as_ref().unwrap().damage, 0);

        g.dragon_wing_knock_back(push, false, true);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 15.0);
        assert_eq!(p.velocity, initial.add_vector(push).add_vector(push));
        assert!(p.health.sync_velocity);
        assert_eq!(g.armor[1].as_ref().unwrap().damage, 1);
    });
}

/// `EnderDragon.hurt` (head and neck): the dragon and the player on one
/// friendly-fire-off team take no head damage; turning friendly fire on
/// lets the same contact land its 10.
#[test]
#[ignore = "daily"]
fn a_team_protected_player_takes_no_head_damage_from_the_dragon() {
    with_game(|g| {
        g.creative = false;
        let at = Vec3::new(100.0, 70.0, -20.0);
        g.player = Some(PlayerMotion::new(g.motion, at).unwrap());
        let mut dragon = super::Dragon::new(at, 0.0, 1);
        dragon.id = 900;
        for part in dragon.parts.iter_mut() {
            part.0 = Vec3::new(300.0, 70.0, -20.0);
        }
        dragon.parts[0].0 = at;
        g.dragon.replace(dragon);
        g.persist.uuids.insert(900, [1, 2, 3, 4]);
        let board = &mut g.score.board;
        board.add_team("red").allow_friendly_fire = false;
        board.add_to_team(&crate::save::uuid_text([1, 2, 3, 4]), "red");
        // The host player's scoreboard name (`acting_player_name`).
        board.add_to_team("Player", "red");

        g.dragon_contacts();
        assert_eq!(g.player.as_ref().unwrap().health.health(), 20.0);

        g.score.board.team_mut("red").unwrap().allow_friendly_fire = true;
        g.dragon_contacts();
        assert_eq!(g.player.as_ref().unwrap().health.health(), 10.0);
    });
}

/// `Player.hurtServer` scales what a living non-player causes: nothing in Peaceful,
/// `min(d / 2 + 1, d)` on Easy, `d * 3 / 2` on Hard. The dragon causes its contacts and its
/// breath, for the host and a guest alike; a cloud whose dragon is gone has no owner
/// (`AreaEffectCloud.getOwner`) and is not scaled. A wing's refused hit sends the player no
/// velocity (`Entity.push` marks it for the others only), so Peaceful doesn't move them.
#[test]
#[ignore = "daily"]
fn the_dragons_hits_on_players_scale_with_the_difficulty() {
    use super::FightWho;
    use crate::game::Game;
    use horizon_world::food::Difficulty;

    const PUSH: Vec3 = Vec3::new(0.5, 0.25, -0.25);
    // What a fresh, unarmored player loses, and the velocity they are left with.
    fn blow(g: &mut Game<'_>, who: FightWho, hit: fn(&mut Game<'_>)) -> (f32, Vec3) {
        // Past the two ticks a wing spares a player a mob just hurt.
        g.world.game_time += 20;
        let mut left = None;
        g.as_fight_player(who, |g| {
            g.creative = false;
            let fresh = PlayerMotion::new(g.motion, Vec3::new(3.0, 64.0, 5.0)).unwrap();
            let p = g.player.as_mut().unwrap();
            p.health = fresh.health;
            p.velocity = Vec3::ZERO;
            hit(g);
            let p = g.player.as_ref().unwrap();
            left = Some((20.0 - p.health.health(), p.velocity));
        });
        left.expect("the player's turn ran")
    }
    let head = |g: &mut Game<'_>| g.dragon_hurts_player("minecraft:mob_attack", 10.0);
    let wing = |g: &mut Game<'_>| g.dragon_wing_knock_back(PUSH, false, true);
    // A fireball's cloud: Instant Damage II at half scale.
    let breath = |g: &mut Game<'_>| g.dragon_hurts_player("minecraft:indirect_magic", 6.0);

    crate::game::native_guest_turn_tests::with_guests(|g| {
        g.player = Some(PlayerMotion::new(g.motion, Vec3::new(3.0, 64.0, 5.0)).unwrap());
        // Loaded: nothing hurts a player whose client is still loading.
        let hub = &mut g.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |guest| guest.load_timeout = 0)
            .unwrap();
        for (difficulty, by_head, by_wing, by_breath) in [
            (Difficulty::Peaceful, 0.0, 0.0, 0.0),
            (Difficulty::Easy, 6.0, 3.5, 4.0),
            (Difficulty::Normal, 10.0, 5.0, 6.0),
            (Difficulty::Hard, 15.0, 7.5, 9.0),
        ] {
            g.world.health_rules.difficulty = difficulty;
            for who in [FightWho::Host, FightWho::Guest(12)] {
                let mut dragon = super::Dragon::new(Vec3::new(3.0, 64.0, 9.0), 0.0, 1);
                dragon.id = 900;
                g.dragon.replace(dragon);
                assert_eq!(
                    blow(g, who, head).0,
                    by_head,
                    "head, {who:?}, {difficulty:?}"
                );
                let pushed = if by_wing > 0.0 { PUSH } else { Vec3::ZERO };
                assert_eq!(
                    blow(g, who, wing),
                    (by_wing, pushed),
                    "wing, {who:?}, {difficulty:?}"
                );
                assert_eq!(
                    blow(g, who, breath).0,
                    by_breath,
                    "breath, {who:?}, {difficulty:?}"
                );
                g.dragon.discard();
                assert_eq!(
                    blow(g, who, breath).0,
                    6.0,
                    "breath alone, {who:?}, {difficulty:?}"
                );
            }
        }
    });
}
