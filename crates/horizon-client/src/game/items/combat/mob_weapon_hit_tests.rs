//! `Mob.doHurtTarget`'s `if (wasHurt)`: a held weapon's Knockback push, the
//! attacker's slowdown (`LivingEntity.causeExtraKnockback`) and Fire Aspect's
//! ignite (`EnchantmentHelper.doPostAttackEffects`) follow only a blow that
//! `hurtServer` accepted.
use crate::game::*;
use horizon_client::mobs::{Who, ai::do_hurt_target, gear, goals::Cx};

/// One zombie blow at the player with an iron sword carrying Fire Aspect II
/// and Knockback II; `landed` false puts the player inside the hurt cooldown,
/// where `hurtServer` refuses the blow. Returns the player's fire ticks and
/// horizontal velocity, and the zombie's horizontal velocity, afterwards.
fn blow(landed: bool) -> (i32, [f64; 2], [f64; 2]) {
    let mut resources = None;
    let mut g = crate::game::game_tests::tests::server_game(&mut resources);
    g.options.dedicated = Some(Vec::new());
    g.world = World::new(g.res.facts().air, 1);
    g.player = Some(PlayerMotion::new(g.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    let p = g.player.as_mut().unwrap();
    p.entity_id = 77;
    if !landed {
        p.health.hurt.cooldown = 20;
        p.health.hurt.last_hurt = 100.0;
    }
    let type_ = g.res.mob_types().get("minecraft:zombie").unwrap().clone();
    // Facing south (yaw 0) from the east: the Knockback push goes along +z,
    // while `hurtServer`'s own push goes along -x, away from the zombie.
    let mut m = Mob::new(41, type_, Vec3::new(2.5, 64.0, 0.5), 0.0);
    m.extra
        .set_main_hand(Some(Arc::from("minecraft:iron_sword")));
    gear::set(
        &mut m,
        gear::MAIN,
        vec![
            (Arc::from("minecraft:fire_aspect"), 2),
            (Arc::from("minecraft:knockback"), 2),
        ],
    );
    m.velocity = Vec3::new(0.5, 0.0, 0.5);
    g.mobs.push(m);
    let mut mobs = std::mem::take(&mut g.mobs);
    let mut test_level = horizon_client::health::TestLevel::new(0);
    let mut level = test_level.level();
    let mut events = Vec::new();
    {
        let w = g.mob_world_base(&[]);
        let mut cx = Cx {
            w: &w,
            level: &mut level,
            events: &mut events,
        };
        do_hurt_target(&mut mobs[0], Who::Player, &mut cx);
    }
    g.mobs = mobs;
    g.handle_mob_events(events).unwrap();
    let p = g.player.as_ref().unwrap();
    let z = &g.mobs[0];
    assert_eq!(z.last_hurt_mob, landed.then_some((77, 0)));
    (
        p.fire_ticks,
        [p.velocity.x, p.velocity.z],
        [z.velocity.x, z.velocity.z],
    )
}

/// A blow that landed burns the player for 4 * 2 s (`fire_aspect.json`),
/// pushes it 2 / 2 = 1.0 along the zombie's facing (`LivingEntity.knockback`
/// from a standstill: `0 / 2 - (-1.0)`) and slows the zombie to 0.6. A blow
/// the hurt cooldown refused does none of it: the player keeps its starting
/// fire ticks (-20) and stands still, and the zombie keeps its speed.
#[test]
#[ignore = "daily"]
fn a_mobs_fire_aspect_and_knockback_follow_only_a_blow_that_landed() {
    let (fire, player, zombie) = blow(true);
    assert_eq!(fire, 160, "Fire Aspect II lights a blow that landed");
    assert_eq!(
        player[1], 1.0,
        "Knockback II pushes along the zombie's facing"
    );
    assert_eq!(zombie, [0.5 * 0.6, 0.5 * 0.6], "the attacker slows");
    assert_eq!(
        blow(false),
        (-20, [0.0, 0.0], [0.5, 0.5]),
        "a refused blow neither burns, pushes nor slows"
    );
}
