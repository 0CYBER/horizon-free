use super::*;

#[test]
#[ignore = "daily"]
fn actual_tick_restores_navigation_after_goal_unwind() {
    use super::super::goals::{Cx, Goal};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    #[derive(Debug, Clone)]
    struct UnwindGoal(Arc<AtomicUsize>, Arc<i32>);
    impl Goal for UnwindGoal {
        fn flags(&self) -> u8 {
            0
        }
        fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
            true
        }
        fn every_tick(&self) -> bool {
            true
        }
        fn box_clone(&self) -> Box<dyn Goal> {
            Box::new(self.clone())
        }
        fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
            self.0.fetch_add(1, Ordering::SeqCst);
            assert_eq!(
                m.ai.nav.speed_modifier, 9.25,
                "actual tick must loan vehicle navigation"
            );
            m.ai.nav.speed_modifier = 1.25;
            m.ai.nav.target_pos = Some([7, 8, 9]);
            m.ai.navigation_redirect.as_mut().unwrap().own.stuck = true;
            eprintln!("RIDER_SITE_GOAL_PROGRESS");
            std::panic::resume_unwind(Box::new(self.1.clone()));
        }
    }
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.species = Species::Zombie;
    kind.id = "minecraft:zombie".into();
    let mut rider = Mob::new(72, Arc::new(kind), Vec3::new(2.0, 80.0, 0.5), 0.0);
    rider.extra.mount = Some(71);
    rider.on_ground = true;
    rider.ai.nav.speed_modifier = 3.75;
    rider.ai.nav.target_pos = Some([1, 2, 3]);
    rider.ai.goals.clear();
    rider.ai.targets.clear();
    let calls = Arc::new(AtomicUsize::new(0));
    let payload = Arc::new(17);
    rider
        .ai
        .goals
        .add(0, UnwindGoal(calls.clone(), payload.clone()));
    let seen = [rider.seen(None, &crate::items::Items::empty())];
    let mut vehicle = Mob::new(71, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
    vehicle.extra.rider = Some(72);
    vehicle.ai.nav.speed_modifier = 9.25;
    let mut mobs: JoinList<_> = [rider, vehicle].into_iter().collect();
    let root = std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required");
    assert!(crate::mobs::world::with_resource_test_world(
        std::path::Path::new(&root),
        &seen,
        true,
        true,
        |_, _| {},
        |w, _| {
            assert!(mob_controlled(&mobs[1], w));
            let mut health = crate::health::TestLevel::new(0);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tick(&mut mobs, 0, w, &mut health.level(), &mut Vec::new());
            }));
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "real goal was not executed"
            );
            let caught = result.unwrap_err().downcast::<Arc<i32>>().unwrap();
            assert!(Arc::ptr_eq(&caught, &payload));
            assert_eq!(
                mobs[1].ai.nav.speed_modifier, 1.25,
                "vehicle navigation progress not returned"
            );
            assert_eq!(mobs[1].ai.nav.target_pos, Some([7, 8, 9]));
            assert_eq!(
                mobs[0].ai.nav.speed_modifier, 3.75,
                "private rider navigation not returned"
            );
            assert_eq!(mobs[0].ai.nav.target_pos, Some([1, 2, 3]));
            assert!(mobs[0].ai.nav.stuck, "private navigation progress lost");
            assert!(mobs[0].ai.navigation_redirect.is_none());
            eprintln!("RIDER_SITE_RESTORED");
        }
    ));
}

// Lower-layer loan test, not a native GoalContext integration test.
#[test]
#[ignore = "daily"]
fn retained_controller_disables_goals_without_becoming_a_target() {
    let mut vehicle = of(71, Species::Spider);
    let mut rider = of(72, Species::Skeleton);
    rider.extra.mount = Some(vehicle.id);
    vehicle.extra.rider = Some(rider.id);
    let retained = [rider.seen(None, &crate::items::Items::empty())];
    let root = std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required");
    assert!(crate::mobs::world::with_resource_test_world(
        std::path::Path::new(&root),
        &[],
        true,
        true,
        |_, _| {},
        |w, _| {
            let w = MobWorld {
                passenger_objects: &retained,
                ..w.clone()
            };
            drive(&mut vehicle, &w);
            assert_eq!(vehicle.ai.goals.disabled & CONTROLLED, CONTROLLED);
            assert!(w.seen(rider.id).is_none());
            assert!(w.target_info(super::super::Who::Mob(rider.id)).is_none());
            assert_eq!(w.others_near(vehicle.bounds()).count(), 0);
            vehicle.extra.rider = None;
            drive(&mut vehicle, &w);
            assert_eq!(vehicle.ai.goals.disabled & CONTROLLED, 0);
            vehicle.extra.rider = Some(rider.id);
            vehicle.no_ai = true;
            drive(&mut vehicle, &w);
            assert_eq!(vehicle.ai.goals.disabled & CONTROLLED, 0);
        }
    ));
}

#[test]
fn navigation_loan_restores_both_owners_after_unwind() {
    for unwind in [false, true] {
        let kind = crate::mobs::sensor_scan_tests::kind();
        let mut rider = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
        let mut vehicle = Mob::new(2, kind, Vec3::ZERO, 0.0);
        rider.ai.nav.target_pos = Some([1, 2, 3]);
        rider.ai.nav.speed_modifier = 1.25;
        vehicle.ai.nav.target_pos = Some([4, 5, 6]);
        vehicle.ai.nav.speed_modifier = 2.5;
        use crate::mobs::path::{Path, PathNode, PathType};
        vehicle.ai.nav.path = Some(Path {
            nodes: vec![PathNode {
                x: 4,
                y: 5,
                z: 6,
                kind: PathType::Walkable,
            }],
            next: 0,
            target: [4, 5, 6],
            dist_to_target: 0.,
            reached: true,
        });
        let payload = std::sync::Arc::new(17);
        let catalog = std::sync::Arc::new(
            horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [],
                "entities": {}
            }))
            .unwrap(),
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let loan = NavigationLoan::new(&mut rider, &mut vehicle, &catalog, 2);
            assert_eq!(loan.rider.ai.nav.target_pos, Some([4, 5, 6]));
            loan.rider.ai.nav.target_pos = Some([7, 8, 9]);
            loan.rider.ai.nav.speed_modifier = 3.75;
            let nav = &loan.vehicle.navigation_holder(loan.rider).ai.nav;
            assert_eq!(nav.path.as_ref().unwrap().target, [4, 5, 6]);
            assert!(!nav.is_done());
            assert_eq!(nav.speed_modifier, 3.75);
            // The rider's private navigation can also progress during AI.
            loan.rider
                .ai
                .navigation_redirect
                .as_mut()
                .unwrap()
                .own
                .stuck = true;
            if unwind {
                std::panic::resume_unwind(Box::new(payload.clone()));
            }
        }));
        if unwind {
            let caught = result
                .unwrap_err()
                .downcast::<std::sync::Arc<i32>>()
                .unwrap();
            assert!(std::sync::Arc::ptr_eq(&caught, &payload));
        } else {
            assert!(result.is_ok());
        }
        assert!(rider.ai.navigation_redirect.is_none());
        assert_eq!(rider.ai.nav.target_pos, Some([1, 2, 3]));
        assert_eq!(rider.ai.nav.speed_modifier, 1.25);
        assert!(rider.ai.nav.stuck);
        assert_eq!(vehicle.ai.nav.target_pos, Some([7, 8, 9]));
        assert_eq!(vehicle.ai.nav.speed_modifier, 3.75);
    }
}

#[test]
fn attachments_turn_with_the_vehicle() {
    // A ravager's seat sits a sixteenth behind its centre.
    let behind = [0.0, 2.2625, -0.0625];
    let [x, y, z] = rotated(behind, 0.0);
    assert!(x.abs() < 1e-9 && (z + 0.0625).abs() < 1e-9 && y == 2.2625);
    // Facing west (yaw 90), behind is to the east.
    let [x, _, z] = rotated(behind, 90.0);
    assert!((x - 0.0625).abs() < 1e-9 && z.abs() < 1e-9);
    // 26.4 Vec3.yRot at a non-cardinal yaw.
    assert_eq!(
        seat(behind, 0.0, Vec3::ZERO, 37.42),
        Vec3::new(0.037977829575538635, 2.2625, -0.049638036638498306)
    );
}
fn of(id: u32, species: Species) -> Mob {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.species = species;
    Mob::new(id, std::sync::Arc::new(kind), Vec3::ZERO, 0.0)
}
/// 26.3 bytecode (`javap -c`): `AbstractHorse.positionRider` and
/// `Chicken.positionRider` set every living rider's `yBodyRot` to the
/// vehicle's; `AbstractSkeleton.rideTick` and `Drowned.rideTick` take it
/// from a `PathfinderMob` they control; no other vehicle or rider does.
#[test]
fn only_horses_chickens_and_steering_skeletons_take_the_vehicles_body() {
    let takes = |vehicle, rider, controlling| {
        takes_vehicle_body(&of(1, vehicle), &of(2, rider), controlling)
    };
    for vehicle in [
        Species::Horse,
        Species::SkeletonHorse,
        Species::Camel,
        Species::Llama,
        Species::Chicken,
    ] {
        assert!(takes(vehicle, Species::Zombie, false), "{vehicle:?}");
    }
    assert!(takes(Species::Spider, Species::Skeleton, true));
    assert!(takes(Species::Spider, Species::Drowned, true));
    assert!(!takes(Species::Spider, Species::Skeleton, false));
    // Not a PathfinderMob.
    assert!(!takes(Species::Ghast, Species::Skeleton, true));
    // Their own BodyRotationControl turns these.
    assert!(!takes(Species::Pig, Species::Zombie, true));
    assert!(!takes(Species::Ravager, Species::Pillager, true));
    assert!(!takes(Species::Hoglin, Species::Piglin, true));
    assert!(!takes(Species::Strider, Species::ZombifiedPiglin, true));
}
/// `Mob.getControllingPassenger` (26.3 bytecode): the first passenger,
/// and only while no player is aboard, the vehicle has AI and the rider
/// can steer.
#[test]
fn a_skeleton_steers_its_spider_only_as_its_first_passenger() {
    let mut spider = of(1, Species::Spider);
    let skeleton = of(2, Species::Skeleton);
    spider.extra.rider = Some(2);
    assert!(controls_vehicle(&spider, &skeleton, false, false));
    assert!(!controls_vehicle(&spider, &skeleton, true, false));
    assert!(!controls_vehicle(&spider, &skeleton, false, true));
    spider.extra.rider = Some(3);
    assert!(!controls_vehicle(&spider, &skeleton, false, false));
    spider.extra.rider = Some(2);
    spider.no_ai = true;
    assert!(!controls_vehicle(&spider, &skeleton, false, false));
}
/// `LivingEntityRenderer.extractRenderState` draws a rider of a living
/// vehicle from `solveBodyRot` (the vehicle's body, interpolated with
/// `rotLerp`), and anything else from its own body.
#[test]
fn a_rider_of_a_living_vehicle_is_drawn_from_the_vehicles_body() {
    let mut m = of(2, Species::Pillager);
    m.body_yaw = 0.0;
    m.previous_body_yaw = 0.0;
    m.head_yaw = 100.0;
    m.previous_head_yaw = 100.0;
    m.extra.mount = Some(7);
    m.extra.vehicle_body = Some((7, 30.0, 50.0));
    let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
    // Halfway, the vehicle's body is at 40: the head is 60 off, so the
    // body is 85-clamped to 40 and turned a fifth of 60 toward the head.
    assert!(close(super::super::anim::body_rot(&m, 0.5), 52.0));
    assert!(close(super::super::anim::state(&m, 0.5).y_rot, 48.0));
    // Off that vehicle (or onto a boat), its own body again.
    m.extra.mount = Some(8);
    assert!(close(super::super::anim::body_rot(&m, 0.5), 0.0));
    m.extra.mount = None;
    assert!(close(super::super::anim::body_rot(&m, 0.5), 0.0));
}
fn npc(scale: f32) -> Mob {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:player".into();
    let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
    m.extra.model_scale = scale;
    m
}
/// An NPC plugin's enlarged fake player: the name it carries sits on the
/// top of its scaled box, and on a seat it hangs `Avatar`'s 0.6 lower, scaled too.
#[test]
fn a_scaled_player_carries_and_sits_in_its_scale() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
    assert!(close(passenger_attachment(&npc(0.0))[1], 1.8));
    assert!(close(passenger_attachment(&npc(1.5))[1], 2.7));
    assert!(close(vehicle_attachment(&npc(0.0), 1.375), 0.6));
    assert!(close(vehicle_attachment(&npc(1.5), 1.375), 0.9));
    // On a seat at y 55 (a text display, whose attachment is its feet):
    // a 1.5 NPC's feet at 54.1, where the server puts it.
    let seat = seat(
        [0.0; 3],
        vehicle_attachment(&npc(1.5), 1.375),
        Vec3::new(0.0, 55.0, 0.0),
        0.0,
    );
    assert!(close(seat.y, 54.1));
}
/// A scaled vehicle that is not an avatar: `remote_mob_attributes` puts
/// `minecraft:scale` on any living entity, so the seat rides at the scaled
/// box height on a cow as on a fake player.
#[test]
fn a_scaled_vehicle_seat_stays_scaled() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
    let mut cow = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
    // `EntityTypes.COW`: passengerAttachments(1.36875F).
    assert!(close(passenger_attachment(&cow)[1], 1.36875));
    cow.extra.model_scale = 2.0;
    assert!(close(passenger_attachment(&cow)[1], 2.7375));
}
/// The attachments are `EntityTypes` floats widened to double, and a
/// zombie's seat (2.0125) is above its box (1.95).
#[test]
fn seats_are_the_entity_type_floats() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-12;
    assert!(close(up(0.86875)[1], 0.868_749_976_158_142_1));
    assert!(close(
        up(2.0125)[1] - f64::from(0.7_f32),
        1.312_500_059_604_645
    ));
}
/// `Pig.getDefaultDimensions`: BABY_DIMENSIONS overrides PASSENGER.
#[test]
fn a_baby_pig_uses_its_own_passenger_attachment() {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:pig".into();
    kind.species = Species::Pig;
    let kind = std::sync::Arc::new(kind);
    let mut vehicle = Mob::new(1, kind.clone(), Vec3::new(4.5, 200.0, 4.5), 0.0);
    let rider = Mob::new(2, kind, Vec3::ZERO, 0.0);
    for (scale, baby_y, adult_y) in [
        (0.0, 0.5, 0.868_749_976_158_142_1),
        (1.0, 0.5, 0.868_749_976_158_142_1),
        (2.0, 1.0, 1.737_499_952_316_284_2),
    ] {
        vehicle.extra.model_scale = scale;
        for (age, expected) in [(-24000, baby_y), (-1, baby_y), (0, adult_y), (42, adult_y)] {
            vehicle.extra.age = age;
            let attachment = passenger_attachment(&vehicle);
            assert_eq!(attachment, [0.0, expected, 0.0], "age={age}, scale={scale}");
            let offset = vehicle_attachment(&rider, vehicle.width());
            assert_eq!(offset, 0.0);
            assert_eq!(
                seat(attachment, offset, vehicle.position, vehicle.yaw),
                Vec3::new(4.5, 200.0 + expected, 4.5)
            );
        }
    }
}

#[test]
fn archers_keep_their_distance_and_brawlers_close_in() {
    assert!(ranged(Species::Skeleton) && ranged(Species::Pillager));
    assert!(!ranged(Species::Zombie) && !ranged(Species::Vindicator));
}
/// `Spider.getVehicleAttachmentPoint` and
/// `CaveSpider.getVehicleAttachmentPoint`: a vehicle no wider than the
/// spider takes the spider's fixed seat — 0.3125 of its scale, and a cave
/// spider's 0.21875 — and a wider one the type's default.
#[test]
#[ignore = "daily"]
fn a_spider_sits_by_its_own_rule_on_a_narrow_vehicle() {
    // World-gated: without the extracted data the body never runs.
    let _ = crate::mobs::world::with_test_world(&[], |_, types| {
        let new = |kind: &str| {
            Mob::new(
                1,
                std::sync::Arc::new(types.types[kind].clone()),
                Vec3::ZERO,
                0.0,
            )
        };
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let chicken = 0.4_f32;
        // Wider than either spider (the boat's 1.375 is not).
        let wide = 2.0_f32;
        let spider = new("minecraft:spider");
        let cave = new("minecraft:cave_spider");
        assert!(spider.width() > chicken && cave.width() > chicken);
        assert!(spider.width() < wide && cave.width() < wide);
        assert!(close(vehicle_attachment(&spider, chicken), 0.3125));
        assert!(close(vehicle_attachment(&cave, chicken), 0.21875));
        assert!(close(vehicle_attachment(&spider, wide), 0.0));
        assert!(close(vehicle_attachment(&cave, wide), 0.0));
        let mut big = new("minecraft:cave_spider");
        big.extra.model_scale = 2.0;
        assert!(close(vehicle_attachment(&big, chicken), 0.4375));
    });
}

/// `Shulker.startRiding`: `setAttachFace(Direction.DOWN)` runs before
/// `Entity.startRiding` decides, so a shulker that boards a vehicle sits
/// lid up whatever face it was stuck to - and one whose board is refused
/// still ends up lid up. No other rider's face data moves.
#[test]
fn a_shulker_that_boards_sits_lid_up() {
    let mob = |id: u32, name: &str, species: Species, face: u8| {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = name.into();
        kind.species = species;
        let mut m = Mob::new(id, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
        m.extra.variant3 = face;
        m
    };
    // Attached to the block to its east (face 5) and saddled by nobody.
    let mut mobs: JoinList<_> = [
        mob(1, "minecraft:shulker", Species::Shulker, 5),
        mob(2, "minecraft:pig", Species::Pig, 0),
    ]
    .into_iter()
    .collect();
    assert!(start_riding(&mut mobs, 1, 2), "the shulker boards");
    assert_eq!(mobs[0].extra.variant3, 0, "riding lid up");
    assert_eq!(mobs[1].extra.rider, Some(1));

    // A vehicle that already carries someone refuses the board, but the
    // face has already gone back to `DOWN`.
    let mut refused: JoinList<_> = [
        mob(1, "minecraft:shulker", Species::Shulker, 3),
        mob(2, "minecraft:pig", Species::Pig, 0),
        mob(9, "minecraft:zombie", Species::Zombie, 0),
    ]
    .into_iter()
    .collect();
    refused[1].extra.rider = Some(9);
    assert!(!start_riding(&mut refused, 1, 2));
    assert_eq!(refused[0].extra.variant3, 0);
    assert_eq!(refused[0].extra.mount, None);

    // `Entity.startRiding` for anything else leaves the data alone.
    let mut others: JoinList<_> = [
        mob(1, "minecraft:cow", Species::Cow, 4),
        mob(2, "minecraft:pig", Species::Pig, 0),
    ]
    .into_iter()
    .collect();
    assert!(start_riding(&mut others, 1, 2));
    assert_eq!(others[0].extra.variant3, 4);

    // A camel takes riders while it carries at most two: the first stays
    // extra.rider, and a fourth is refused.
    let mut camel_ride: JoinList<_> = [
        mob(1, "minecraft:husk", Species::Husk, 0),
        mob(2, "minecraft:parched", Species::Parched, 0),
        mob(3, "minecraft:zombie", Species::Zombie, 0),
        mob(4, "minecraft:husk", Species::Husk, 0),
        mob(10, "minecraft:camel_husk", Species::CamelHusk, 0),
    ]
    .into_iter()
    .collect();
    assert!(start_riding(&mut camel_ride, 1, 10), "first rider boards");
    assert_eq!(camel_ride[4].extra.rider, Some(1), "first rider is driver");
    assert!(start_riding(&mut camel_ride, 2, 10), "second rider boards");
    assert_eq!(camel_ride[1].extra.mount, Some(10));
    assert_eq!(camel_ride[4].extra.rider, Some(1), "driver stays");
    assert!(start_riding(&mut camel_ride, 3, 10), "a third still fits");
    assert!(!start_riding(&mut camel_ride, 4, 10), "a fourth is refused");
    assert_eq!(camel_ride[3].extra.mount, None);

    // Any other mob carries one.
    let mut single: JoinList<_> = [
        mob(1, "minecraft:zombie", Species::Zombie, 0),
        mob(2, "minecraft:husk", Species::Husk, 0),
        mob(10, "minecraft:chicken", Species::Chicken, 0),
    ]
    .into_iter()
    .collect();
    assert!(start_riding(&mut single, 1, 10));
    assert!(!start_riding(&mut single, 2, 10));
}

/// `Entity.setPose` on a mob getting off: a sitting cat that leaves its
/// horse is standing afterwards (`stop_riding` with the pose the horse
/// search fit), at the spot it was set down.
#[test]
fn a_sitting_cat_stands_when_it_gets_off() {
    let mut cat = of(2, Species::Cat);
    cat.extra.pose = super::super::sync::SITTING;
    cat.extra.mount = Some(1);
    assert_eq!(
        super::super::sync::pose_id(&cat),
        super::super::sync::SITTING
    );
    stop_riding(
        &mut cat,
        Some((Vec3::new(1.0, 64.0, 1.0), Some(mod_api::Pose::Standing))),
    );
    assert_eq!(cat.extra.mount, None);
    assert_eq!(cat.position, Vec3::new(1.0, 64.0, 1.0));
    assert_eq!(
        super::super::sync::pose_id(&cat),
        super::super::sync::STANDING
    );
}

/// `stop_riding`'s placement is a `setPos` off the vehicle: a shulker
/// lands centred on its block, a pig at the raw dismount point.
#[test]
fn a_shulker_getting_off_is_centred_but_a_pig_keeps_the_raw_point() {
    let at = Vec3::new(2.9, 64.4, -0.2);
    let mut shulker = of(2, Species::Shulker);
    shulker.extra.mount = Some(1);
    shulker.extra.passenger = true;
    stop_riding(&mut shulker, Some((at, None)));
    assert_eq!(shulker.position, Vec3::new(2.5, 64.0, -0.5));
    assert_eq!(shulker.previous, shulker.position);
    let mut pig = of(2, Species::Pig);
    pig.extra.mount = Some(1);
    pig.extra.passenger = true;
    stop_riding(&mut pig, Some((at, None)));
    assert_eq!(pig.position, at);
}

/// `Strider.getDismountLocationForPassenger` for a mob passenger: the
/// columns along the rider's facing, skipping lava. With lava over the
/// straight-ahead column the rider lands elsewhere on the floor,
/// standing.
#[test]
#[ignore = "daily"]
fn a_mob_gets_off_a_strider_clear_of_the_lava() {
    let items = crate::items::Items::empty();
    let run = |lava: &[[i32; 3]]| {
        let lava = lava.to_vec();
        let mut found = None;
        crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
                );
                let stone = registry.default_state("minecraft:stone").unwrap();
                let lava_state = registry.default_state("minecraft:lava").unwrap();
                for x in 6..=10 {
                    for z in 6..=10 {
                        world.set(x, 63, z, stone).unwrap();
                    }
                }
                for [x, y, z] in &lava {
                    world.set(*x, *y, *z, lava_state).unwrap();
                }
            },
            |w, types| {
                let kind = std::sync::Arc::new(types.types["minecraft:strider"].clone());
                let strider = Mob::new(1, kind, Vec3::new(8.5, 64.0, 8.5), 0.0);
                let seen = strider.seen(None, &items);
                found = Some(dismount_location(w, &seen, 0.6, 1.95, 0.0, false));
            },
        );
        found
    };
    // No lava: straight ahead of the rider's facing (south), on the floor.
    let (at, pose) = run(&[]).expect("test world");
    assert_eq!(at, Vec3::new(8.5, 64.0, 9.5));
    assert_eq!(pose, Some(mod_api::Pose::Standing));
    // Lava over the straight-ahead column: not there, still standing.
    let (at, pose) = run(&[[8, 64, 9]]).expect("test world");
    assert_ne!(at, Vec3::new(8.5, 64.0, 9.5), "not into the lava");
    assert_eq!(at.y, 64.0);
    assert_eq!(pose, Some(mod_api::Pose::Standing));
}

/// `AbstractHorse.getDismountLocationForPassenger` for a mob passenger:
/// out of the horse's box to the main hand's side (the right, west of a
/// south-facing horse), standing.
#[test]
#[ignore = "daily"]
fn a_mob_gets_off_a_horse_at_its_side_standing() {
    let items = crate::items::Items::empty();
    let mut found = None;
    crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in 6..=10 {
                for z in 6..=10 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
        },
        |w, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:horse"].clone());
            let horse = Mob::new(1, kind, Vec3::new(8.5, 64.0, 8.5), 0.0);
            let seen = horse.seen(None, &items);
            found = Some(dismount_location(w, &seen, 0.6, 0.5, 0.0, false));
        },
    );
    let (at, pose) = found.expect("test world");
    // `(1.3964844 + 0.6 + 1e-5) / 2` west of the horse's centre: the
    // edge of the square the two boxes span.
    assert!(
        (at.x - (8.5 - (1.396_484_4 + 0.6 + 1e-5) / 2.0)).abs() < 1e-4,
        "{at:?}"
    );
    assert_eq!(at.y, 64.0);
    assert!((at.z - 8.5).abs() < 1e-6, "{at:?}");
    assert_eq!(pose, Some(mod_api::Pose::Standing));
}

/// 26.4.1 `Mob.getPathfindingMalus` and `Mob.getNavigation`: the mob steering
/// a strider strolls over lava as the strider does. On its own feet lava is no
/// stable spot for a zombified piglin and costs it 8.
#[test]
#[ignore = "daily"]
fn a_mob_steering_a_strider_strolls_over_lava() {
    let mut found = None;
    crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            let lava = registry.default_state("minecraft:lava").unwrap();
            for cx in -1..=1 {
                for cz in -1..=1 {
                    world.chunks.insert(
                        (cx, cz),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                    );
                }
            }
            for x in -4..=20 {
                for z in -4..=20 {
                    for y in 56..=63 {
                        world.set(x, y, z, lava).unwrap();
                    }
                }
            }
        },
        |w, types| {
            let mob = |id, name: &str| {
                let kind = std::sync::Arc::new(types.types[name].clone());
                let mut m = Mob::new(id, kind, Vec3::new(8.5, 64.0, 8.5), 0.0);
                super::super::ai::register(&mut m);
                m.random = horizon_core::random::EntityRandom::own(
                    horizon_core::random::LegacyRandom::new(7),
                );
                m
            };
            let mut strider = mob(1, "minecraft:strider");
            let mut piglin = mob(2, "minecraft:zombified_piglin");
            let on_foot = piglin.land_random_pos(w, 10, 7);
            let loan = NavigationLoan::new(&mut piglin, &mut strider, w.attributes, 2);
            let steering = loan.rider.land_random_pos(w, 10, 7);
            drop(loan);
            found = Some((on_foot, steering, piglin.land_random_pos(w, 10, 7)));
        },
    );
    let (on_foot, steering, dismounted) = found.expect("test world");
    assert_eq!(on_foot, None);
    let [_, y, _] = steering.expect("a spot in the lava");
    assert!((57.0..64.0).contains(&y), "{y}");
    assert_eq!(dismounted, None);
}

/// `Mob.getNavigation` of a mob that controls its vehicle is the vehicle's,
/// and the frostbite's `RangedZombieRangedAttackGoal` passes
/// `stopWhenInRange = false`: its chicken keeps walking to the rider's target
/// inside the distance an archer keeps, ice ball or none.
#[test]
#[ignore = "daily"]
fn a_chicken_carrying_a_baby_frostbite_closes_in_on_its_target() {
    let mut vehicle = of(71, Species::Chicken);
    let mut rider = of(72, Species::Frostbite);
    let mut target = of(73, Species::Villager);
    // Both on a stone floor, 5 blocks apart: inside the distance an archer keeps.
    vehicle.position = Vec3::new(0.5, 64.0, 0.5);
    // `GroundPathNavigation.canUpdatePath`: a path is made for a mob on the ground.
    vehicle.on_ground = true;
    target.position = Vec3::new(5.5, 64.0, 0.5);
    rider.extra.mount = Some(vehicle.id);
    rider.ai.target = Some(super::super::Who::Mob(target.id));
    vehicle.extra.rider = Some(rider.id);
    let retained = [rider.seen(None, &crate::items::Items::empty())];
    let others = [target.seen(None, &crate::items::Items::empty())];
    let root = std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required");
    assert!(crate::mobs::world::with_resource_test_world(
        std::path::Path::new(&root),
        &others,
        true,
        true,
        |world, registry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for cx in -1..=1 {
                for cz in -1..=1 {
                    world.chunks.insert(
                        (cx, cz),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(cx, cz)),
                    );
                }
            }
            for x in -4..8 {
                for z in -4..8 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
        },
        |w, _| {
            let w = MobWorld {
                passenger_objects: &retained,
                ..w.clone()
            };
            drive(&mut vehicle, &w);
            assert_eq!(
                vehicle.ai.nav.target_pos,
                Some([5, 64, 0]),
                "the chicken walks to the rider's target"
            );
        }
    ));
}
