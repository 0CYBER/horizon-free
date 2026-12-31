use super::*;

fn boat_indices(game: &Game<'_>, id: u32) -> Vec<usize> {
    let mut slots = Vec::new();
    game.boat_mobs(id, |slot| slots.push(slot));
    slots
}

#[test]
#[ignore = "daily"]
fn rejected_boat_passengers_fill_actual_capacity_without_becoming_resident() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.boats.push(super::super::boats::Boat::new(
            71,
            "oak".into(),
            Vec3::ZERO,
            0.0,
        ));
        for id in [72, 73] {
            let mut rider = Mob::new(id, kind.clone(), Vec3::ZERO, 0.0);
            rider.extra.mount = Some(71);
            game.persist
                .off_level
                .insert(id, super::super::persist::OffLevel::Mob(rider));
        }
        assert!(boat_indices(game, 71).is_empty());
        assert!(game.mob_rides(71));
        // An ordinary oak boat has two seats; rejected passengers still own both.
        assert_eq!(game.boat_passengers(71), 2);
        assert!(!game.boat_has_room(0));
        game.mob_object_mut(73).unwrap().extra.mount = None;
        assert_eq!(game.boat_passengers(71), 1);
        assert!(game.boat_has_room(0));
    });
}

/// Even an unpushable type may shove an empty boat or cart on its own turn.
/// It never boards or receives a push from either.
#[test]
#[ignore = "daily"]
fn content_push_rules_apply_to_boats_and_carts() {
    use super::super::minecarts::{CartKind, Minecart};
    use std::sync::Arc;
    for pushes in [false, true] {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        let mut kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let flags = &mut Arc::make_mut(&mut kind).flags;
        flags.is_pushable = Some(false);
        flags.skip_do_push = !pushes;
        for (id, x) in [(1, 0.75), (2, 10.75)] {
            game.mobs
                .push(Mob::new(id, kind.clone(), Vec3::new(x, 64.0, 0.5), 0.0));
        }
        game.boats
            .push(Boat::new(3, "oak".into(), Vec3::new(0.5, 64.0, 0.5), 0.0));
        game.carts.push(Minecart::new(
            4,
            CartKind::Chest,
            Vec3::new(10.5, 64.0, 0.5),
        ));
        game.boat_contacts(0);
        game.tick_carts();
        assert_eq!(game.boats[0].velocity.x < 0.0, pushes);
        assert_eq!(game.carts[0].velocity.x < 0.0, pushes);
        for mob in game.mobs.iter() {
            assert_eq!(mob.extra.mount, None);
            assert_eq!(mob.velocity.x, 0.0);
        }
    }
}

#[test]
fn push_is_capped_and_scaled() {
    // One block apart on x: the full 0.05 along x.
    let v = push_impulse(Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0)).unwrap();
    assert!((v.x - f64::from(0.05_f32)).abs() < 1e-12 && v.z == 0.0);
    // Almost on the same spot: no push.
    assert!(push_impulse(Vec3::ZERO, Vec3::new(0.005, 0.0, 0.0)).is_none());
}

#[test]
fn warden_and_wither_never_board() {
    assert!(!species_can_ride(Species::Warden));
    assert!(!species_can_ride(Species::Wither));
    assert!(species_can_ride(Species::Cow));
}

#[test]
#[ignore = "daily"]
fn a_mod_growing_a_mob_during_vehicle_ticks_keeps_it_in_collision_queries() {
    use super::super::native_entity_refs::tests::with_game;

    struct Resize;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Resize {}

    with_game(|game| {
        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mut cow = Mob::new(77, kind, Vec3::ZERO, 0.0);
        horizon_client::mobs::finalize::set_baby(&mut cow, true);
        game.mobs.push(cow);
        let mob = game.mob(game.entity(77).unwrap()).unwrap();
        let area = Aabb::new(Vec3::new(0.3, 0.0, 0.0), Vec3::new(0.4, 1.0, 0.1));
        assert!(!game.mobs[0].bounds().intersects(area));
        let mods = vec![mod_api::ModEntry::new("resize-test", Box::new(Resize))].into();
        mod_platform::testing::with_mods(mods, || {
            game.vehicles_ticking(true);
            assert!(mob.set_baby(game, false));
            let cow = &game.mobs[0];
            assert!(cow.bounds().intersects(area));
            assert!(
                game.vehicle_mob_reach()
                    .is_none_or(|reach| reach.may_meet(cow, area))
            );
            game.vehicles_ticking(false);
        });
    });
}

#[test]
fn boats_push_by_height() {
    let boat = Aabb::new(Vec3::new(0.0, 64.0, 0.0), Vec3::new(1.0, 64.5625, 1.0));
    let at = |y: f64| Aabb::new(Vec3::new(0.0, y, 0.0), Vec3::new(1.0, y + 1.0, 1.0));
    assert!(boat_pushes(boat, at(64.0), false));
    assert!(!boat_pushes(boat, at(64.1), false));
    assert!(boat_pushes(boat, at(64.5), true));
    assert!(!boat_pushes(boat, at(64.5625), true));
}

/// A mob pushes the cart its box touches while a mob far from every cart pushes none and
/// is not pushed, whichever grid finds them: the carts' (four carts in four of its columns,
/// asked once per mob while the mobs are the fewer) or, in a crowd, the mobs' (asked once
/// per cart).
#[test]
#[ignore = "daily"]
fn only_the_mob_touching_a_cart_pushes_it() {
    use super::super::minecarts::{CartKind, Minecart};
    let pushed = [0, 12].map(|crowd: u32| {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        for (i, (x, z)) in [(0.5, 0.5), (20.5, 0.5), (0.5, 20.5), (20.5, 20.5)]
            .into_iter()
            .enumerate()
        {
            let at = Vec3::new(x, 64.0, z);
            game.carts
                .push(Minecart::new(100 + i as u32, CartKind::Chest, at));
        }
        // 0.5 west of the second cart (boxes 0.9 and 0.98 wide), in the middle of them
        // all, and the crowd well away.
        let spots = [(20.0, 0.5), (10.5, 10.5)].into_iter();
        let crowd = (0..crowd).map(|i| (40.5 + 3.0 * f64::from(i), 40.5));
        for (i, (x, z)) in spots.chain(crowd).enumerate() {
            let at = Vec3::new(x, 64.0, z);
            game.mobs.push(Mob::new(1 + i as u32, pig.clone(), at, 0.0));
        }
        game.tick_carts();
        let velocity = |id| game.mobs.iter().find(|m| m.id == id).unwrap().velocity;
        assert!(velocity(1).x < 0.0, "pushed back west: {:?}", velocity(1));
        let idle = game.mobs.iter().filter(|m| m.velocity == Vec3::ZERO);
        assert_eq!(idle.count(), game.mobs.len() - 1);
        velocity(1)
    });
    assert_eq!(pushed[0], pushed[1]);
}

/// A boat picking up a sheep in its push pass takes the push back from a minecart that
/// joined before the sheep (the boat was still empty when it met the cart), and none
/// from one that joined after it.
#[test]
#[ignore = "daily"]
fn a_boat_meets_a_cart_and_a_mob_in_the_order_they_joined() {
    use super::super::minecarts::{CartKind, Minecart};
    let back = [true, false].map(|cart_first| {
        let mut resources = None;
        let mut game = super::super::game_tests::tests::server_game(&mut resources);
        let sheep = game.res.mob_types().get("minecraft:sheep").unwrap().clone();
        let at = Vec3::new(0.5, 64.0, 0.5);
        game.boats.push(Boat::new(1, "oak".into(), at, 0.0));
        let cart = Minecart::new(2, CartKind::Rideable, Vec3::new(0.5, 64.0, 0.34));
        let sheep = Mob::new(3, sheep, at, 0.0);
        if cart_first {
            game.carts.push(cart);
            game.mobs.push(sheep);
        } else {
            game.mobs.push(sheep);
            game.carts.push(cart);
        }
        game.boat_contacts(0);
        assert!(
            !boat_indices(&game, 1).is_empty(),
            "the sheep is picked up either way"
        );
        game.boats[0].velocity.z
    });
    assert!(back[0] > 0.0, "cart first: pushed back south, {}", back[0]);
    assert_eq!(back[1], 0.0, "sheep first: the boat already carries it");
}

/// A vehicle's box query during a stretch of vehicle ticks names the mobs a walk over
/// every box names, in the same order, also right after a mob moved into the box (a
/// push or a pick-up writes the mob list in the middle of a stretch).
#[test]
#[ignore = "daily"]
fn a_vehicles_box_query_matches_a_walk_over_every_mob() {
    let mut resources = None;
    let mut game = super::super::game_tests::tests::server_game(&mut resources);
    let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    // A small LCG keeps the scene the same on every run.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |range: f64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 11) as f64 / (1u64 << 53) as f64 * range
    };
    for id in 1..=400 {
        let at = Vec3::new(next(48.0), 64.0 + next(3.0), next(48.0));
        game.mobs.push(Mob::new(id, pig.clone(), at, 0.0));
    }
    let mut met = 0;
    for round in 0..300 {
        // Three stretches, each with two writes to the mob list.
        if round % 100 == 0 {
            game.vehicles_ticking(true);
        }
        let corner = Vec3::new(next(46.0), 63.0 + next(3.0), next(46.0));
        let size = Vec3::new(0.5 + next(2.5), 0.5 + next(1.5), 0.5 + next(2.5));
        let area = Aabb::new(corner, corner.add_vector(size));
        if round % 40 == 20 {
            let j = round % game.mobs.len();
            game.mobs[j].position = area.center();
        }
        let walked: Vec<Aabb> = game
            .mobs
            .iter()
            .map(Mob::bounds)
            .filter(|b| b.intersects(area))
            .collect();
        met += walked.len();
        assert_eq!(game.boat_obstacles(u32::MAX, area), walked, "round {round}");
        if round % 100 == 99 {
            // The last comparisons ran against the grid: it stands, for the list as it is.
            let fresh = |(stamp, _): &(ListStamp, SeenGrid)| *stamp == game.mobs.stamp();
            assert!(
                game.vehicle_mobs
                    .grid
                    .borrow()
                    .built
                    .as_ref()
                    .is_some_and(fresh)
            );
            game.vehicles_ticking(false);
        }
    }
    assert!(met > 100, "the boxes met {met} mobs");
}

/// A vehicle's box query over more boats and minecarts than it walks names the ones a walk
/// over every box names, in list order, also right after one was moved, stored back, removed
/// or added in the middle of a pass.
#[test]
#[ignore = "daily"]
fn a_vehicles_box_query_matches_a_walk_over_every_boat_and_minecart() {
    struct TickListener;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for TickListener {
        fn server_tick(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::ServerTickEvent<'_>,
        ) {
        }
    }

    check_vehicle_queries();
    let mods = vec![mod_api::ModEntry::new("tick", Box::new(TickListener))].into();
    mod_platform::testing::with_mods(mods, check_vehicle_queries);
}

fn check_vehicle_queries() {
    use super::super::minecarts::{CartKind, Minecart};
    let mut resources = None;
    let mut game = super::super::game_tests::tests::server_game(&mut resources);
    // A small LCG keeps the scene the same on every run.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |range: f64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 11) as f64 / (1u64 << 53) as f64 * range
    };
    let boat = |id, at| Boat::new(id, "oak".into(), at, 0.0);
    let cart = |id, at| Minecart::new(id, CartKind::Rideable, at);
    for id in 1..=200 {
        let at = Vec3::new(next(32.0) - 16.0, 64.0 + next(3.0), next(32.0) - 16.0);
        game.boats.push(boat(id, at));
        let at = Vec3::new(next(32.0) - 16.0, 64.0 + next(3.0), next(32.0) - 16.0);
        game.carts.push(cart(id + 1000, at));
    }
    let mut met = [0, 0];
    for round in 0..400 {
        let corner = Vec3::new(next(30.0) - 16.0, 63.0 + next(3.0), next(30.0) - 16.0);
        let size = Vec3::new(0.5 + next(2.5), 0.5 + next(1.5), 0.5 + next(2.5));
        let area = Aabb::new(corner, corner.add_vector(size));
        // Something enters the box this query asks for, each way the lists are written.
        let (b, c) = (round % game.boats.len(), round % game.carts.len());
        match round % 5 {
            0 => {
                game.boats.update(b, |b| b.position = area.center());
                game.carts.update(c, |c| c.position = area.center());
            }
            1 => {
                let mut moved = game.boats[b].clone();
                moved.position = area.center();
                assert!(game.boats.store_back(b, moved));
                let mut moved = game.carts[c].clone();
                moved.position = area.center();
                assert!(game.carts.store_back(c, moved));
            }
            2 => {
                game.boats.remove(b);
                game.carts.remove(c);
            }
            3 => {
                let id = 2000 + round as u32;
                game.boats.push(boat(id, area.center()));
                game.carts.push(cart(id + 1000, area.center()));
            }
            _ => {}
        }
        let boats = game.boats.iter().map(Boat::bounds);
        let boats: Vec<Aabb> = boats.filter(|bb| bb.intersects(area)).collect();
        let carts = game.carts.iter().map(Minecart::bounds);
        let carts: Vec<Aabb> = carts.filter(|bb| bb.intersects(area)).collect();
        met[0] += boats.len();
        met[1] += carts.len();
        assert_eq!(
            game.boat_obstacles(u32::MAX, area),
            [boats, carts].concat(),
            "round {round}"
        );
        // It did not look at every vehicle to find them.
        for slots in [
            vehicle_slots(&game.boats, area, [boats::WIDTH, boats::HEIGHT]),
            vehicle_slots(&game.carts, area, [minecarts::WIDTH, minecarts::HEIGHT]),
        ] {
            assert!(slots.len() < 100, "round {round}: {} slots", slots.len());
        }
    }
    assert!(met[0] > 200 && met[1] > 200, "the boxes met {met:?}");
}

/// Who rides a vehicle follows the mob list through a stretch of vehicle ticks: a mob that
/// boards counts from then on, one removed no longer does, and a dead one still makes
/// its cart a vehicle but is no passenger of a boat.
#[test]
#[ignore = "daily"]
fn a_vehicle_knows_its_mob_riders_as_soon_as_they_board() {
    let mut resources = None;
    let mut game = super::super::game_tests::tests::server_game(&mut resources);
    let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    for id in 1..=4 {
        game.mobs.push(Mob::new(id, pig.clone(), Vec3::ZERO, 0.0));
    }
    let riders = |game: &Game| {
        [100, 101, 102].map(|id| {
            assert_eq!(game.boat_passengers(id) != 0, game.mob_rides(id));
            (game.mob_rides(id), boat_indices(game, id))
        })
    };
    game.mobs[0].extra.mount = Some(100);
    game.vehicles_ticking(true);
    let none = (false, vec![]);
    assert_eq!(riders(&game), [(true, vec![0]), none.clone(), none.clone()]);
    game.mobs[0].removed = true;
    game.mobs[1].extra.mount = Some(101);
    game.mobs[3].extra.mount = Some(102);
    game.mobs[3].health = 0.0;
    let after = [none, (true, vec![1]), (true, vec![])];
    assert_eq!(riders(&game), after);
    game.vehicles_ticking(false);
    assert_eq!(riders(&game), after);
}

/// #28900: `AbstractBoat.tick` leaves out an entity with `hasPassenger(this)`. A boat that
/// took its carrier aboard made a ring of riders, and the entity tracker never left it.
#[test]
#[ignore = "daily"]
fn a_vehicle_does_not_pick_up_the_mob_that_carries_it() {
    use super::super::persist::PassengerSlot;
    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let at = Vec3::new(0.0, 0.86875, 0.0);
        game.boats
            .push(super::super::boats::Boat::new(71, "oak".into(), at, 0.0));
        // Beside the boat's centre, where a push would move the two apart.
        let beside = Vec3::new(0.5, 0.86875, 0.0);
        game.mobs.push(Mob::new(72, kind.clone(), beside, 0.0));
        game.persist
            .passenger_slots
            .insert(72, vec![PassengerSlot::Live(71)]);
        assert_eq!(game.vehicle_carriers(71), [72]);
        game.boat_contacts(0);
        assert_eq!(game.mobs[0].extra.mount, None);
        assert_eq!(game.mobs[0].velocity, Vec3::ZERO);
        assert_eq!(game.boats[0].velocity, Vec3::ZERO);
        // A pig that does not carry it still boards.
        game.mobs.push(Mob::new(73, kind, at, 0.0));
        game.boat_contacts(0);
        assert_eq!(game.mobs[0].extra.mount, None);
        assert_eq!(game.mobs[1].extra.mount, Some(71));
    });
}

/// A boat at `at` that a mod answered `width` for.
fn boat_of_width(id: u32, at: Vec3, width: Option<f32>) -> super::super::boats::Boat {
    let mut boat = super::super::boats::Boat::new(id, "oak".into(), at, 0.0);
    let vanilla = boat.vanilla_dims();
    boat.size_answer = Some(horizon_client::pose::SizeAnswer {
        pose: mod_api::Pose::Standing,
        vanilla,
        size: width.map(|w| [w, vanilla[1], vanilla[2]]),
    });
    boat
}

/// `AbstractBoat.hasEnoughSpaceFor` measures the boat it is asked of, whatever size a mod
/// gave it. A pig is 0.9 blocks wide, a horse 1.3964844 and a normal boat 1.375.
#[test]
#[ignore = "daily"]
fn a_boat_resized_by_a_mod_picks_up_the_mobs_that_fit_it() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let at = Vec3::new(0.0, 0.86875, 0.0);
        for (id, (mob, width, boards)) in (72..).zip([
            ("minecraft:horse", None, false),
            ("minecraft:horse", Some(3.0), true),
            ("minecraft:pig", None, true),
            ("minecraft:pig", Some(0.7), false),
        ]) {
            game.boats.clear();
            game.mobs.clear();
            let kind = game.res.mob_types().get(mob).unwrap().clone();
            game.mobs.push(Mob::new(id, kind, at, 0.0));
            game.boats.push(boat_of_width(71, at, width));
            // The mob joined first, so one that fits takes its turn before the boat's.
            let (join, area) = (game.boats[0].join, game.boats[0].bounds());
            let turn = super::super::creatures::PickupVehicle::Boat {
                width: game.boats[0].width(),
            };
            let early = game
                .pre_tick_mobs_before_vehicle(71, join, area, turn)
                .unwrap();
            assert_eq!(early, boards, "{mob} and a boat {width:?} wide");
            game.mobs.update(0, |m| m.position = at);
            game.boat_contacts(0);
            assert_eq!(
                game.mobs[0].extra.mount,
                boards.then_some(71),
                "{mob} and a boat {width:?} wide"
            );
        }
    });
}

/// `Spider.getVehicleAttachmentPoint` reads the boat's own width: 0.3125 below the seat in
/// one no wider than the spider's 1.4 blocks, and on the seat, a third of the boat's
/// height up, in a wider one.
#[test]
#[ignore = "daily"]
fn a_spider_sits_by_the_width_a_mod_gave_its_boat() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let at = Vec3::new(0.0, 64.0, 0.0);
        let kind = game
            .res
            .mob_types()
            .get("minecraft:spider")
            .unwrap()
            .clone();
        for (width, y) in [(None, 63.875), (Some(3.0), 64.1875)] {
            game.boats.clear();
            game.mobs.clear();
            game.boats.push(boat_of_width(71, at, width));
            let mut spider = Mob::new(72, kind.clone(), at, 0.0);
            spider.extra.mount = Some(71);
            game.mobs.push(spider);
            game.position_riders();
            let got = game.mobs[0].position.y;
            assert!((got - y).abs() < 1.0e-6, "{got} in a boat {width:?} wide");
        }
    });
}
