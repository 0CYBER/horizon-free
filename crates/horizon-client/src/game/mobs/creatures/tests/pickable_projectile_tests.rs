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
