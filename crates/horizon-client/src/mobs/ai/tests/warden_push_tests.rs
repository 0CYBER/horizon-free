use super::*;
use crate::mobs::warden::{Pose, set_pose};
use crate::mobs::world::{test_player, with_test_world};

#[test]
#[ignore = "daily"]
fn a_warden_in_the_ground_does_not_take_collision_pushes() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    assert!(
        with_test_world(&[], |world, types| {
            let mob = |id, kind: &str, x| {
                Mob::new(
                    id,
                    std::sync::Arc::new(types.types[kind].clone()),
                    Vec3::new(x, 64.0, 0.5),
                    0.0,
                )
            };
            for pose in [Pose::Emerging, Pose::Digging, Pose::Standing] {
                let mut warden = mob(1, "minecraft:warden", 0.5);
                set_pose(&mut warden, pose);
                let standing = pose == Pose::Standing;
                assert_eq!(warden.pushable(), standing, "{pose:?}");
                assert_eq!(
                    warden.seen(None, &crate::items::Items::empty()).pushable,
                    standing,
                    "{pose:?}"
                );

                // The warden's tick: an overlapping mob must not move it.
                let mut cow = mob(2, "minecraft:cow", 1.0);
                let others = [cow.seen(None, &crate::items::Items::empty())];
                let mut w = world.clone();
                w.others = &others;
                let mut events = Vec::new();
                push_entities(&mut warden, &w, level, &mut events);
                assert_eq!(warden.velocity.x != 0.0, standing, "mob: {pose:?}");
                // Non-pushable is not an early return: it still pushes others.
                assert!(events.iter().any(|e| matches!(
                    e,
                    MobEvent::Push {
                        target: Who::Mob(2),
                        ..
                    }
                )));

                // The other mob's tick: the warden's Seen must exclude it.
                let others = [warden.seen(None, &crate::items::Items::empty())];
                w.others = &others;
                events.clear();
                push_entities(&mut cow, &w, level, &mut events);
                let pushes_warden = events.iter().any(|e| {
                    matches!(
                        e,
                        MobEvent::Push {
                            target: Who::Mob(1),
                            ..
                        }
                    )
                });
                assert_eq!(pushes_warden, standing, "other tick: {pose:?}");

                // The player branch of the warden's tick has its own target path.
                w.others = &[];
                w.player = Some(test_player(Vec3::new(1.0, 64.0, 0.5)));
                warden.velocity = Vec3::ZERO;
                events.clear();
                push_entities(&mut warden, &w, level, &mut events);
                assert_eq!(warden.velocity.x != 0.0, standing, "player: {pose:?}");
            }
        }),
        "vanilla data is missing"
    );
}

/// `LivingEntity.isPushable` refuses a mob whose position is not
/// entity-ticking (mobs never override `isAlwaysTicking`): a ticking
/// neighbour's push never reaches it, where the same mob in a ticking
/// chunk takes the push. `Parrot.isPushable` (a plain true) and
/// `AbstractHorse.isPushable` (`!isVehicle`) never call super, so they
/// bypass the gate: a parrot and an unridden horse outside ticking
/// chunks stay pushable, a ridden horse stays unpushable.
#[test]
#[ignore = "daily"]
fn a_mob_outside_entity_ticking_chunks_refuses_pushes() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    assert!(
        with_test_world(&[], |world, types| {
            let mob = |id, x| {
                Mob::new(
                    id,
                    std::sync::Arc::new(types.types["minecraft:cow"].clone()),
                    Vec3::new(x, 64.0, 0.5),
                    0.0,
                )
            };
            let pushes_to = |events: &[MobEvent], id: u32| {
                events.iter().any(|e| {
                    matches!(
                        e,
                        MobEvent::Push {
                            target: Who::Mob(t),
                            ..
                        } if *t == id
                    )
                })
            };
            for ticking in [false, true] {
                let mut pusher = mob(1, 0.5);
                let mut target = mob(2, 1.0);
                target.entity_ticking = ticking;
                assert_eq!(target.pushable(), ticking, "ticking {ticking}");
                assert_eq!(
                    target.seen(None, &crate::items::Items::empty()).pushable,
                    ticking,
                    "ticking {ticking}"
                );
                let others = [target.seen(None, &crate::items::Items::empty())];
                let mut w = world.clone();
                w.others = &others;
                let mut events = Vec::new();
                push_entities(&mut pusher, &w, level, &mut events);
                assert_eq!(
                    pushes_to(&events, 2),
                    ticking,
                    "the ticking pusher pushes the target iff it ticks: {events:?}"
                );
            }
            for (kind, ridden, expected) in [
                ("minecraft:parrot", false, true),
                ("minecraft:horse", false, true),
                ("minecraft:horse", true, false),
            ] {
                let mut m = Mob::new(
                    3,
                    std::sync::Arc::new(types.types[kind].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                m.entity_ticking = false;
                if ridden {
                    m.rider = Some(super::super::equine::Rider::default());
                }
                assert_eq!(m.pushable(), expected, "{kind} ridden {ridden}");
                assert_eq!(
                    m.seen(None, &crate::items::Items::empty()).pushable,
                    expected,
                    "{kind} ridden {ridden}"
                );
            }
        }),
        "vanilla data is missing"
    );
}
