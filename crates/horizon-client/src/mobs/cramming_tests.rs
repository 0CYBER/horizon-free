//! `LivingEntity.pushEntities`'s cramming damage counts
//! `Level.getPushableEntities` (`EntitySelector.pushableBy`), which asks
//! `isPushable`: `AbstractHorse.isPushable` is false while the horse carries
//! a passenger, so a ridden horse is not in the list and cannot fill the
//! crowd a mob is crushed by, where a horse nobody rides can. Boats and
//! minecarts are pushable, so they fill it as well.
use super::*;
use crate::mobs::Seen;
use crate::mobs::vehicle_boxes::VehicleBoxes;
use crate::mobs::world::with_test_world;
use crate::scoreboard::{CollisionRule, Scoreboard};
use horizon_core::random::LegacyRandom;

/// Whether its crowd hurts `m`, by 6, in one of the quarter of the ticks that can.
fn crammed(m: &mut Mob, w: &MobWorld) -> bool {
    // Java `new Random(1234567).nextInt(4)` is 0: the quarter that hurts.
    let mut seed = LegacyRandom::new(1234567);
    assert_eq!(seed.next_int_bound(4).unwrap(), 0);
    m.random = horizon_core::random::EntityRandom::own(LegacyRandom::new(1234567));
    let full = m.health;
    let mut level = crate::health::TestLevel::new(0);
    push_entities(m, w, &mut level.level(), &mut Vec::new());
    let hurt = m.last_damage.map(|(d, _)| d.kind) == Some(DamageKind::Cramming);
    assert_eq!(m.health, if hurt { full - 6.0 } else { full });
    hurt
}

/// Empty doPush still leaves the cramming check before it.
#[test]
#[ignore = "daily"]
fn a_mob_with_empty_do_push_still_takes_cramming_damage() {
    assert!(with_test_world(&[], |w, types| {
        let mut kind = types.types["minecraft:zombie"].clone();
        kind.flags.skip_do_push = true;
        let mut mob = Mob::new(1, std::sync::Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
        let world = MobWorld {
            player: Some(crate::mobs::world::test_player(Vec3::new(0.8, 64.0, 0.5))),
            max_entity_cramming: 1,
            ..w.clone()
        };
        assert!(crammed(&mut mob, &world));
        assert_eq!(mob.velocity, Vec3::ZERO);
    }));
}

#[test]
#[ignore = "daily"]
fn a_ridden_horse_is_not_counted_for_cramming() {
    // Three counted entities are one more than `maxEntityCramming - 1`.
    let ran = with_test_world(&[], |w, types| {
        let base = w.clone();
        let mob = |id: u32, kind: &str, at: Vec3| {
            let mut m = Mob::new(id, std::sync::Arc::new(types.types[kind].clone()), at, 0.0);
            m.no_ai = true;
            m.no_gravity = true;
            m
        };
        let pig = |id: u32, x: f64| mob(id, "minecraft:pig", Vec3::new(x, 1.0, 0.5));
        let horse = |ridden: bool| {
            let mut horse = mob(50, "minecraft:horse", Vec3::new(0.55, 1.0, 0.5));
            if ridden {
                horse.rider = Some(super::super::equine::Rider::default());
            }
            horse
        };
        for (name, crowd, hurt) in [
            ("two pigs", vec![pig(1, 0.6), pig(2, 0.7)], false),
            (
                "three pigs",
                vec![pig(1, 0.6), pig(2, 0.7), pig(3, 0.8)],
                true,
            ),
            (
                "two pigs and a ridden horse",
                vec![pig(1, 0.6), pig(2, 0.7), horse(true)],
                false,
            ),
            (
                "two pigs and an empty horse",
                vec![pig(1, 0.6), pig(2, 0.7), horse(false)],
                true,
            ),
        ] {
            let seen: Vec<Seen> = crowd
                .iter()
                .map(|o| o.seen(None, &crate::items::Items::empty()))
                .collect();
            let w = MobWorld {
                others: &seen,
                max_entity_cramming: 3,
                ..base.clone()
            };
            assert_eq!(crammed(&mut pig(99, 0.5), &w), hurt, "{name}");
        }
    });
    // Without the vanilla data under .local/horizon-client there is no world
    // to push in: the test has nothing to check.
    assert!(ran, "vanilla data is missing");
}

/// `AbstractMinecart.isPushable` and `AbstractBoat.isPushable` are true, so the vehicles in a mob's
/// box count (#29206), by the teams' collision rules like everything else in it.
#[test]
#[ignore = "daily"]
fn boats_and_minecarts_are_counted_for_cramming() {
    let ran = with_test_world(&[], |w, types| {
        let kind = std::sync::Arc::new(types.types["minecraft:pig"].clone());
        let pig = |id: u32, x: f64| {
            let mut pig = Mob::new(id, kind.clone(), Vec3::new(x, 1.0, 0.5), 0.0);
            pig.no_ai = true;
            pig.no_gravity = true;
            pig
        };
        // (width, height, how many stand on the mob, one more far away)
        let (cart, boat) = ((0.98, 0.7), (1.375, 0.5625));
        let vehicles = |(width, height): (f64, f64), count: u32| {
            VehicleBoxes::new((0..=count).map(|i| {
                let x = if i == count { 40.5 } else { 0.5 };
                let half = width / 2.0;
                let bounds = Aabb::new(
                    Vec3::new(x - half, 1.0, 0.5 - half),
                    Vec3::new(x + half, 1.0 + height, 0.5 + half),
                );
                (200 + i, false, bounds)
            }))
        };
        // A pig on foot and one that rides, a cart among others.
        let mut rider = pig(2, 0.7);
        rider.extra.mount = Some(200);
        let none: &[Seen] = &[];
        let foot: &[Seen] = &[pig(1, 0.6).seen(None, &crate::items::Items::empty())];
        let riding: &[Seen] = &[rider.seen(None, &crate::items::Items::empty())];
        assert!(riding[0].passenger);
        for (name, others, vehicles, hurt) in [
            ("two minecarts", none, vehicles(cart, 2), false),
            ("three minecarts", none, vehicles(cart, 3), true),
            ("two boats", none, vehicles(boat, 2), false),
            ("three boats", none, vehicles(boat, 3), true),
            ("one and a pig", foot, vehicles(cart, 1), false),
            ("two and a pig", foot, vehicles(cart, 2), true),
            ("two, one of them ridden", riding, vehicles(cart, 2), false),
            ("three, one of them ridden", riding, vehicles(cart, 3), true),
        ] {
            let w = MobWorld {
                others,
                vehicles: Some(&vehicles),
                max_entity_cramming: 3,
                ..w.clone()
            };
            assert_eq!(crammed(&mut pig(99, 0.5), &w), hurt, "{name}");
            let w = MobWorld {
                max_entity_cramming: 0,
                ..w
            };
            assert!(!crammed(&mut pig(99, 0.5), &w), "{name}, the rule at 0");
        }
        // One of three minecarts on a team nobody collides with.
        let mut board = Scoreboard::default();
        board.add_team("carts").collision_rule = CollisionRule::Never;
        let vehicles = vehicles(cart, 3);
        let w = MobWorld {
            vehicles: Some(&vehicles),
            max_entity_cramming: 3,
            teams: std::sync::Arc::new(crate::mobs::Teams {
                player: None,
                mobs: [(201, board.team("carts").unwrap())].into_iter().collect(),
            }),
            ..w.clone()
        };
        assert!(!crammed(&mut pig(99, 0.5), &w), "a team's rule");
    });
    assert!(ran, "vanilla data is missing");
}
