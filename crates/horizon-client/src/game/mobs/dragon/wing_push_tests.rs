//! Wing contacts exercise the real Game damage/equipment and velocity continuation.
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::{items::ItemStack, motion::PlayerMotion};
use horizon_core::geometry::Vec3;

/// `LivingEntity.DEFAULT_KNOCKBACK`.
const KNOCKBACK: f64 = 0.4_f32 as f64;
fn dragon_at(at: Vec3) -> super::Dragon {
    let mut dragon = super::Dragon::new(at, 0.0, 1);
    dragon.id = 900;
    dragon
}
/// The velocity an airborne player keeps of a landed wing hit, the dragon standing east of them:
/// the wing's push, then `LivingEntity.knockback` halving what is there and adding 0.4 away.
fn winged(before: Vec3, push: Vec3) -> Vec3 {
    let v = before.add_vector(push);
    Vec3::new(v.x / 2.0 - KNOCKBACK, v.y, v.z / 2.0)
}

#[test]
#[ignore = "daily"]
fn wing_contacts_restore_motion_and_sync_only_when_hurt_is_refused() {
    with_game(|g| {
        g.creative = false;
        let initial = Vec3::new(0.25, -0.125, 0.75);
        let push = Vec3::new(0.5, f64::from(0.2_f32), -0.25);
        g.player = Some(PlayerMotion::new(g.motion, Vec3::new(30.0, 64.0, 0.5)).unwrap());
        g.player.as_mut().unwrap().velocity = initial;
        g.dragon.replace(dragon_at(Vec3::new(34.0, 64.0, 0.5)));
        g.armor[1] = Some(ItemStack::new("minecraft:leather_chestplate", 1));
        g.dragon_wing_knock_back(push, false, true);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 15.0);
        assert_eq!(p.velocity, winged(initial, push));
        assert!(p.health.sync_velocity);
        assert_eq!(g.armor[1].as_ref().unwrap().damage, 1);

        // A same-strength hit in the cooldown cannot push or wear armor again.
        g.player.as_mut().unwrap().health.sync_velocity = false;
        g.dragon_wing_knock_back(push, false, true);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 15.0);
        assert_eq!(p.velocity, winged(initial, push));
        assert!(!p.health.sync_velocity);
        assert_eq!(g.armor[1].as_ref().unwrap().damage, 1);

        // Sitting contacts must restore even a pre-existing sync marker.
        g.player.as_mut().unwrap().health.sync_velocity = true;
        g.dragon_wing_knock_back(push, true, true);
        let p = g.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 15.0);
        assert_eq!(p.velocity, winged(initial, push));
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
        assert_eq!(p.velocity, winged(winged(initial, push), push));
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
        assert_eq!(p.velocity, winged(winged(initial, push), push));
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
        g.dragon.replace(dragon_at(Vec3::new(0.0, 0.0, 4.0)));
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
        g.dragon.replace(dragon_at(Vec3::new(34.0, 64.0, 0.5)));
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
        assert_eq!(p.velocity, winged(initial.add_vector(push), push));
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
                g.dragon.replace(dragon_at(Vec3::new(3.0, 64.0, 9.0)));
                assert_eq!(
                    blow(g, who, head).0,
                    by_head,
                    "head, {who:?}, {difficulty:?}"
                );
                // Half the wing's push, then 0.4 away from the dragon to the south.
                let pushed = if by_wing > 0.0 {
                    Vec3::new(0.25, 0.25, -0.125 - KNOCKBACK)
                } else {
                    Vec3::ZERO
                };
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

/// `LivingEntity.hurtServer` of the dragon's hits: a shield raised towards the dragon stops its
/// contacts, never its breath (`#bypasses_shield`), and what lands knocks the player 0.4 away from
/// the dragon, or from the breath's cloud (`dealDefaultKnockback`).
#[test]
#[ignore = "daily"]
fn the_dragons_hits_meet_the_shield_and_knock_back() {
    use super::{Breath, FightWho};
    use crate::game::Game;

    const AT: Vec3 = Vec3::new(3.0, 64.0, 5.0);
    /// Health lost, the velocity left, whether the player is sent it, and the shield's wear.
    type Left = (f32, Vec3, bool, u32);
    fn ready(g: &mut Game<'_>, ground: bool, held: Option<&ItemStack>, yaw: f32) {
        g.creative = false;
        let fresh = PlayerMotion::new(g.motion, AT).unwrap();
        let p = g.player.as_mut().unwrap();
        p.health = fresh.health;
        p.velocity = Vec3::ZERO;
        p.ground.on_ground = ground;
        g.selected = 0;
        g.inventory[0] = held.cloned();
        g.using = held.map(|_| (0, 20));
        g.yaw = yaw;
    }
    fn left(g: &Game<'_>) -> Left {
        let p = g.player.as_ref().unwrap();
        let wear = g.inventory[0].as_ref().map_or(0, |s| s.damage);
        let lost = 20.0 - p.health.health();
        (lost, p.velocity, p.health.sync_velocity, wear)
    }
    let head = |g: &mut Game<'_>| g.dragon_hurts_player("minecraft:mob_attack", 10.0);

    let shield = ItemStack::new("minecraft:shield", 1);
    // Stops half of what comes from the front.
    let mut half = shield.clone();
    half.data_mut().other.push((
        "minecraft:blocks_attacks".into(),
        horizon_client_core::scoreboard::json_to_tag(&serde_json::json!({
            "damage_reductions": [{"base": 0.0, "factor": 0.5}],
            "item_damage": {"threshold": 100.0, "base": 0.0, "factor": 0.0},
        })),
    ));
    let away = Vec3::new(0.0, 0.0, -KNOCKBACK);
    // `blockedByItem` pulls 0.5 towards the dragon, which the 0.4 away then halves.
    let halved = Vec3::new(0.0, 0.0, 0.25 - KNOCKBACK);
    crate::game::native_guest_turn_tests::with_guests(|g| {
        g.player = Some(PlayerMotion::new(g.motion, AT).unwrap());
        // Loaded: nothing hurts a player whose client is still loading.
        let hub = &mut g.lan.as_mut().unwrap().hub;
        hub.update_guest(12, |guest| guest.load_timeout = 0)
            .unwrap();
        g.dragon.replace(dragon_at(Vec3::new(3.0, 64.0, 9.0)));
        for who in [FightWho::Host, FightWho::Guest(12)] {
            // South (yaw 0) is towards the dragon. The shield wears by floor(1 + 10).
            for (case, ground, held, yaw, expected) in [
                ("bare", false, None, 0.0, (10.0, away, true, 0)),
                (
                    "on the ground",
                    true,
                    None,
                    0.0,
                    (10.0, Vec3::new(0.0, 0.4, -KNOCKBACK), true, 0),
                ),
                (
                    "blocked",
                    false,
                    Some(&shield),
                    0.0,
                    (0.0, Vec3::ZERO, false, 11),
                ),
                (
                    "from behind",
                    false,
                    Some(&shield),
                    180.0,
                    (10.0, away, true, 0),
                ),
                ("halved", false, Some(&half), 0.0, (5.0, halved, true, 0)),
            ] {
                let mut seen = None;
                g.as_fight_player(who, |g| {
                    ready(g, ground, held, yaw);
                    head(g);
                    let first = left(g);
                    // The neck's hit right after is refused in the cooldown: it wears the shield
                    // again, but the player is sent no velocity, so it doesn't move them, not even
                    // by the pull of an item that stops only half.
                    g.player.as_mut().unwrap().health.sync_velocity = false;
                    head(g);
                    let refused = (first.0, first.1, false, 2 * first.3);
                    assert_eq!(left(g), refused, "{case}, refused, {who:?}");
                    seen = Some(first);
                });
                assert_eq!(seen, Some(expected), "{case}, {who:?}");
            }
        }

        // A fireball's cloud a block to the west, in front of the shield, one tick before its
        // five-tick check.
        ready(g, false, Some(&shield), 90.0);
        g.breath_clouds.clear();
        g.breath_clouds.push(Breath {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 901,
            at: [2.0, 64.0, 5.0],
            motion: [0.0; 3],
            radius: 3.0,
            age: 19,
            duration: 600,
            from_dragon: false,
            victims: Vec::new(),
            potion: None,
        });
        g.begin_ordered_ticks();
        g.tick_breath();
        assert_eq!(left(g), (6.0, Vec3::new(KNOCKBACK, 0.0, 0.0), true, 0));
    });
}
