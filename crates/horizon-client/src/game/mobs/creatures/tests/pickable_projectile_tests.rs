use super::{pickable_projectile_hit, pickable_projectile_hitboxes};
use horizon_client::mobs::Who;
use horizon_client::projectiles::{Hit, Projectile, ProjectileKind, ProjectileWorld};
use horizon_core::geometry::{Aabb, Vec3};

/// Open air with nothing in it but `.0`.
struct Open(Vec<(Who, Aabb)>);
impl ProjectileWorld for Open {
    fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
        None
    }
    fn in_water(&self, _: Aabb) -> bool {
        false
    }
    fn targets(&self) -> &[(Who, Aabb)] {
        &self.0
    }
}

fn members(names: &[&str]) -> std::collections::HashSet<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

/// Which of `list` another projectile (the one at 0) can strike.
fn struck(list: &[Projectile], redirectable: &std::collections::HashSet<String>) -> Vec<usize> {
    let alive = vec![true; list.len()];
    pickable_projectile_hitboxes(list, &alive, 0, redirectable)
        .iter()
        .map(|(who, _)| match who {
            Who::Mob(id) => pickable_projectile_hit(*id).expect("a pickable projectile id"),
            Who::Player => panic!("not a projectile"),
        })
        .collect()
}

/// `Projectile.isPickable` is `#minecraft:redirectable_projectile`: a ghast's
/// fireball is in it, as both wind charges are, so another projectile's hit
/// test can strike it. A blaze's small fireball is not, and a projectile
/// that is stuck is no target.
#[test]
fn a_ghast_fireball_is_pickable_like_a_wind_charge() {
    let at = Vec3::new(0.0, 100.0, 0.0);
    let fired = |kind| Projectile::fireball(kind, at, None, [1.0, 0.0, 0.0]);
    let mut stuck = fired(ProjectileKind::LargeFireball { power: 1 });
    stuck.stuck = true;
    let list = vec![
        Projectile::new(ProjectileKind::EnderPearl, at, Some(Who::Player)),
        fired(ProjectileKind::LargeFireball { power: 1 }),
        fired(ProjectileKind::WindCharge),
        fired(ProjectileKind::BreezeWindCharge),
        fired(ProjectileKind::SmallFireball),
        stuck,
    ];
    let vanilla = members(&[
        "minecraft:fireball",
        "minecraft:wind_charge",
        "minecraft:breeze_wind_charge",
    ]);
    assert_eq!(struck(&list, &vanilla), vec![1, 2, 3]);
    // A pack's tag decides: with the wind charges dropped and an arrow
    // added, only the fireball and the arrow are struck.
    let mut list = list;
    list.push(Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        at,
        None,
    ));
    let packed = members(&["minecraft:arrow", "minecraft:fireball"]);
    assert_eq!(struck(&list, &packed), vec![1, 6]);
}

/// `Ghast.hurtServer`: only a direct `LargeFireball` hit from a player
/// reflects (1000 damage); a player's small fireball deals ordinary
/// fire damage, which the ghast's fire immunity refuses.
#[test]
#[ignore = "daily"]
fn a_player_small_fireball_does_not_insta_kill_a_ghast() {
    use horizon_client::mobs::Mob;

    crate::game::native_entity_refs::tests::with_game(|game| {
        let kind = game.res.mob_types().get("minecraft:ghast").unwrap().clone();
        let at = Vec3::new(0.5, 64.0, 0.5);
        game.mobs.push(Mob::new(9001, kind, at, 0.0));
        let health = game.mobs[0].health;
        let ball = Projectile::fireball(
            ProjectileKind::SmallFireball,
            Vec3::new(0.5, 64.0, 3.5),
            Some(Who::Player),
            [0.0, 0.0, -1.0],
        );
        game.projectile_hit(
            &ball,
            Hit::Entity {
                who: Who::Mob(9001),
                at,
            },
        )
        .unwrap();
        let ghast = &game.mobs[0];
        assert!(ghast.alive(), "the ghast still lives");
        assert_eq!(ghast.health, health, "the small fireball was refused");
    });
}

/// A pearl thrown through a ghast's fireball strikes it (`Projectile.onHit`
/// then turns the fireball), where it used to fly on through.
#[test]
fn a_pearl_thrown_through_a_ghast_fireball_strikes_it() {
    let mut pearl = Projectile::new(
        ProjectileKind::EnderPearl,
        Vec3::new(0.0, 100.0, 0.0),
        Some(Who::Player),
    );
    pearl.velocity = Vec3::new(1.5, 0.0, 0.0);
    let fireball = Projectile::fireball(
        ProjectileKind::LargeFireball { power: 1 },
        Vec3::new(1.0, 99.5, 0.0),
        None,
        [0.0, 0.0, 1.0],
    );
    let list = vec![pearl, fireball];
    let alive = vec![true; list.len()];
    let vanilla = members(&["minecraft:fireball"]);
    let world = Open(pickable_projectile_hitboxes(&list, &alive, 0, &vanilla));
    let mut pearl = list[0].clone();
    let (keep, hit) = pearl.tick(&world);
    assert!(!keep, "the pearl is spent on the hit");
    match hit {
        Hit::Entity {
            who: Who::Mob(id), ..
        } => assert_eq!(
            pickable_projectile_hit(id),
            Some(1),
            "it struck the fireball"
        ),
        other => panic!("the pearl flew through the fireball: {other:?}"),
    }
}

/// A snowball whose way a ghast's fireball crosses is spent on that fireball:
/// `Projectile.hitTargetOrDeflectSelf` asks every projectile for the pickable
/// ones it meets, not only a pearl or an arrow, where a snowball used to fly
/// through one. The fireball is then turned (`ProjectileDeflection.AIM_DEFLECT`):
/// it takes the snowball's owner and flies along that owner's look.
#[test]
#[ignore = "daily"]
fn a_snowball_is_spent_on_a_ghast_fireball_in_its_way() {
    use horizon_client::mobs::Mob;

    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        // The fireball floats a block off the snowball's start, so the snowball
        // enters its box through a face (as a thrown projectile does), not from
        // inside it with no speed.
        let fireball_at = Vec3::new(1.0, 64.5, 0.5);
        game.spawn_mob_projectile(Projectile::fireball(
            ProjectileKind::LargeFireball { power: 1 },
            fireball_at,
            None,
            [0.0, 0.0, 0.0],
        ));
        let fireball_id = game.creatures.projectiles.last().unwrap().id;

        // The snowball's owner: a ghast at the snowball's start, looking along
        // +x (yaw -90, pitch 0). `AIM_DEFLECT` turns the fireball onto that look.
        let kind = game.res.mob_types().get("minecraft:ghast").unwrap().clone();
        game.mobs
            .push(Mob::new(9002, kind, Vec3::new(0.0, 64.5, 0.5), -90.0));
        // A little above the fireball's centre: the snowball's gravity drops it
        // about 0.015 blocks over the half-block flight, and it must still meet
        // the fireball's box through its west face.
        let mut snowball = Projectile::new(
            ProjectileKind::Snowball,
            Vec3::new(0.0, 64.7, 0.5),
            Some(Who::Mob(9002)),
        );
        snowball.velocity = Vec3::new(1.0, 0.0, 0.0);
        game.spawn_mob_projectile(snowball);
        let snowball_id = game.creatures.projectiles.last().unwrap().id;

        game.tick_projectiles_now().unwrap();

        let ids: Vec<u32> = game.creatures.projectiles.iter().map(|p| p.id).collect();
        assert!(
            !ids.contains(&snowball_id),
            "the snowball flew through the fireball: {ids:?}"
        );
        // The fireball survives the snowball and is turned onto the ghast's look.
        let fireball = game
            .creatures
            .projectiles
            .iter()
            .find(|p| p.id == fireball_id)
            .expect("the fireball is not destroyed by the snowball");
        assert_eq!(
            fireball.owner,
            Some(Who::Mob(9002)),
            "the fireball takes the snowball's owner"
        );
        // yaw -90, pitch 0 is the positive-x unit vector (Entity.getLookAngle),
        // and AIM_DEFLECT sets the fireball's movement to the owner's look.
        let look = horizon_world::view_direction::view_vector(0.0, -90.0);
        assert_eq!(
            fireball.velocity, look,
            "the fireball flies along the owner's look"
        );
    });
}

/// `AbstractWindCharge.canHitEntity`: a wind charge is no target for another,
/// so two of them pass through each other, while a ghast's fireball is still
/// one to a charge and a charge to a fireball.
#[test]
fn a_wind_charge_passes_through_another_wind_charge() {
    let at = Vec3::new(0.0, 100.0, 0.0);
    let fired = |kind| Projectile::fireball(kind, at, None, [1.0, 0.0, 0.0]);
    let vanilla = members(&[
        "minecraft:fireball",
        "minecraft:wind_charge",
        "minecraft:breeze_wind_charge",
    ]);
    let mut list = vec![
        fired(ProjectileKind::WindCharge),
        fired(ProjectileKind::WindCharge),
        fired(ProjectileKind::BreezeWindCharge),
        fired(ProjectileKind::LargeFireball { power: 1 }),
    ];
    assert_eq!(struck(&list, &vanilla), vec![3], "a charge passes charges");
    // A fireball is no charge: every charge is a target to it.
    list.swap(0, 3);
    assert_eq!(struck(&list, &vanilla), vec![1, 2, 3]);
}
