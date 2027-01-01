use super::*;
use horizon_core::nbt::Tag;

fn boat() -> Boat {
    Boat::new(1, Arc::from("oak"), Vec3::ZERO, 0.0)
}

/// `AbstractBoat.getWaterLevelAbove` scans up to `ceil(maxY - lastYd)`, with
/// the velocity `checkFallDamage` saved from `applyEffectsFromBlocks`, after
/// the move's collisions zeroed it: a boat whose fall clips on the pool floor
/// scans its own row alone, and that is all water, so it answers `maxY + 1`.
#[test]
#[ignore = "daily"]
fn a_boat_landing_on_a_pool_floor_scans_only_its_own_row() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let registry = &game.pack.assets.registry;
        let water = registry.default_state("minecraft:water").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in 0..3 {
            for z in 0..3 {
                game.world.set(x, 199, z, stone).unwrap();
                game.world.set(x, 200, z, water).unwrap();
                game.world.set(x, 201, z, water).unwrap();
            }
        }
        let mut b = boat();
        b.position = Vec3::new(1.5, 200.2, 1.5);
        b.velocity.y = -0.6;
        let b = game.tick_boat(b, false);
        assert_eq!(b.position.y, 200.0, "the fall clips on the floor");
        assert_eq!(b.velocity.y, 0.0, "and the collision zeroes it");
        assert_eq!(game.water_level_above(&b), 202.0);
    });
}

/// `BoatItem.use` after its raycast hit: an eye inside a pickable entity
/// (here a pig standing at the player's head) PASSes, so no boat is
/// placed, while a clear eye aiming at the same spot places.
#[test]
#[ignore = "daily"]
fn a_boat_aimed_from_inside_a_mob_is_not_placed() {
    use horizon_client::motion::PlayerMotion;
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in 6..=11 {
            for z in 6..=14 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
        game.yaw = 0.0;
        game.pitch = 30.0;
        let stack = ItemStack::new("minecraft:oak_boat", 1);
        assert!(game.boat_to_place(&stack).is_some(), "a clear eye places");
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            72,
            kind,
            Vec3::new(8.5, 65.0, 8.5),
            0.0,
        ));
        assert!(game.eye_inside_pickable(), "the eye is inside the pig");
        assert!(
            game.boat_to_place(&stack).is_none(),
            "eye inside a pickable entity: PASS"
        );
        assert!(!game.place_boat(&stack), "nothing placed or consumed");
        assert!(game.boats.is_empty());
        // A dying mob is still pickable (`!isRemoved`, not alive): health
        // 0 keeps the PASS. A spectator player mob does not block.
        game.mobs.last_mut().unwrap().health = 0.0;
        assert!(game.eye_inside_pickable(), "a dying pig is still pickable");
        assert!(game.boat_to_place(&stack).is_none());
        game.mobs.last_mut().unwrap().extra.spectator = true;
        assert!(!game.eye_inside_pickable(), "a spectator does not block");
        assert!(game.boat_to_place(&stack).is_some());
        // Pickable projectiles only: a wind charge at the eye PASSes, a
        // wither skull (not pickable in vanilla) there does not, and a
        // shulker bullet PASSes from its 1-block pick shell around its box.
        use horizon_client::projectiles::{Projectile, ProjectileKind};
        game.mobs.retain(|m| m.id != 72);
        assert!(game.boat_to_place(&stack).is_some(), "the pig is gone");
        let at_eye = Vec3::new(8.5, 65.62, 8.5);
        game.creatures
            .projectiles
            .push(Projectile::new(ProjectileKind::WindCharge, at_eye, None));
        assert!(game.eye_inside_pickable(), "inside the wind charge's shell");
        assert!(game.boat_to_place(&stack).is_none());
        game.creatures.projectiles.clear();
        game.creatures.projectiles.push(Projectile::new(
            ProjectileKind::WitherSkull { dangerous: false },
            at_eye,
            None,
        ));
        assert!(
            !game.eye_inside_pickable(),
            "a wither skull is not pickable"
        );
        assert!(game.boat_to_place(&stack).is_some());
        game.creatures.projectiles.clear();
        game.creatures.projectiles.push(Projectile::new(
            ProjectileKind::ShulkerBullet {
                target: None,
                dir: None,
                steps: 0,
                delta: [0.0; 3],
                seed: 0,
            },
            Vec3::new(8.5, 64.9, 8.5),
            None,
        ));
        assert!(
            game.eye_inside_pickable(),
            "the eye is in the shulker bullet's pick shell, outside its box"
        );
        assert!(game.boat_to_place(&stack).is_none());
        game.creatures.projectiles.clear();
        // A cushion (`BlockAttachedEntity`) at the eye PASSes too.
        game.cushions.push(horizon_client::entities::Cushion {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 90,
            position: Vec3::new(8.5, 65.5, 8.5),
            pos: [8, 65, 8],
            yaw: 0.0,
            color: 0,
            check_interval: 0,
            custom_name: None,
            size_answer: None,
        });
        assert!(game.eye_inside_pickable(), "inside the cushion");
        assert!(game.boat_to_place(&stack).is_none());
        // A leash knot (`BlockAttachedEntity`) at the eye PASSes too.
        game.cushions.clear();
        game.others.push(crate::game::commands::OtherEntity {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 91,
            kind: "minecraft:leash_knot".into(),
            position: Vec3::new(8.5, 65.5, 8.5),
            yaw: 0.0,
            pitch: 0.0,
            item_transformation: None,
            interaction: None,
            knot_check: Some(0),
            eye: None,
        });
        assert!(game.eye_inside_pickable(), "inside the leash knot");
        assert!(game.boat_to_place(&stack).is_none());
        // Natural fence knots (`resident_entities`) and a remote world's
        // knots (`remote_knots`) are the same pickable entity.
        game.others.clear();
        game.resident_entities.knots.push(crate::game::leads::Knot {
            attachment_lifetime: Default::default(),
            id: 92,
            join: Default::default(),
            fence: [8, 65, 8],
            base: Default::default(),
        });
        assert!(game.eye_inside_pickable(), "inside a resident fence knot");
        assert!(game.boat_to_place(&stack).is_none());
        game.resident_entities.knots.clear();
        game.remote_knots.insert(93, [8, 65, 8]);
        assert!(game.eye_inside_pickable(), "inside a remote fence knot");
        assert!(game.boat_to_place(&stack).is_none());
        game.remote_knots.clear();
        assert!(game.boat_to_place(&stack).is_some(), "all knots gone");
        // A remote server's `Interaction` (`interactions`, not
        // `others[].interaction`) at the eye PASSes too.
        game.interactions.insert(
            94,
            crate::game::interactions::RemoteInteraction::new([8.5, 65.0, 8.5]),
        );
        assert!(game.eye_inside_pickable(), "inside a remote interaction");
        assert!(game.boat_to_place(&stack).is_none());
        game.interactions.clear();
        assert!(game.boat_to_place(&stack).is_some(), "interaction gone");
        // A dying dragon's parts stay pickable (`EnderDragonPart` is
        // unconditionally pickable while the parent is present), even
        // though `special_targets` drops them with the dragon's health.
        game.summon_with_nbt("minecraft:ender_dragon", [8.5, 65.0, 8.5], "{}")
            .unwrap();
        let dragon = game.dragon.as_mut().expect("the summoned dragon");
        dragon.health = 0.0;
        dragon.parts[0].0 = Vec3::new(8.5, 65.0, 8.5);
        assert!(
            game.eye_inside_pickable(),
            "inside a dying dragon's head part"
        );
        assert!(game.boat_to_place(&stack).is_none());
    });
}

/// #28183: `BoatItem.getBoat` makes the boat the item's entity data names, and none
/// for a type that is no boat or a removed component.
#[test]
#[ignore = "daily"]
fn a_used_boat_item_places_the_type_its_entity_data_names() {
    use horizon_client::motion::PlayerMotion;
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in 6..=11 {
            for z in 6..=14 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5)).unwrap());
        game.yaw = 0.0;
        game.pitch = 30.0;
        let named = |id: &str| Tag::compound([("id", Tag::String(id.into()))]);
        let removed = Tag::Compound(Default::default());
        for (key, data, expected) in [
            (
                "minecraft:entity_data",
                named("minecraft:cherry_boat"),
                Some("minecraft:cherry_boat"),
            ),
            ("minecraft:entity_data", named("minecraft:minecart"), None),
            ("!minecraft:entity_data", removed, None),
        ] {
            let mut stack = ItemStack::new("minecraft:oak_boat", 1);
            stack.data_mut().set_other(key, Some(data));
            let placed = game.boat_to_place(&stack).map(|b| b.entity_type());
            assert_eq!(placed.as_deref(), expected, "{key}");
        }
        // An item of another kind is no boat, whatever its entity data names.
        let mut stick = ItemStack::new("minecraft:stick", 1);
        stick.data_mut().set_other(
            "minecraft:entity_data",
            Some(named("minecraft:cherry_boat")),
        );
        assert!(game.boat_to_place(&stick).is_none());
    });
}

/// `controlBoat`'s push with `Mth`'s sine table and float products.
/// Expected values computed on the 26.4 client jar (`Mth.sin`/`Mth.cos`):
/// 26.4 rounds to the nearest table entry, which moves the last case.
#[test]
fn paddling_pushes_along_the_sine_table() {
    for (yaw, acceleration, push) in [
        (17.3, 0.04, (-0.011893643997609615, 0.03819085285067558)),
        (-123.45, 0.04, (0.03337550163269043, -0.022047126665711403)),
        (250.0, 0.04, (0.03758755698800087, -0.013681206852197647)),
        (-6.736, 0.005, (0.0005863539990969002, 0.004965499974787235)),
    ] {
        assert_eq!(
            paddle_push(MovementTrig::default(), yaw, acceleration),
            push,
            "yaw {yaw}"
        );
    }
    // 26.3 controlBoat takes sin(-yaw) but cos(+yaw), one index below
    // cos(-yaw) here.
    assert_eq!(
        paddle_push(MovementTrig::Truncated, -45.0, 0.04),
        (0.02828427031636238, 0.02828156016767025)
    );
}

#[test]
#[ignore = "daily"]
fn destruction_and_underwater_ejection_snap_rejected_passenger_descendants() {
    for broken in [false, true] {
        super::super::native_entity_refs::tests::with_game(|game| {
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut boat = Boat::new(71, "oak".into(), Vec3::new(10.0, 200.0, 20.0), 0.0);
            boat.status = Status::UnderWater;
            boat.out_of_control = 60.0;
            game.boats.push(boat);
            let mut rider =
                horizon_client::mobs::Mob::new(72, kind.clone(), Vec3::new(5.0, 190.0, 6.0), 0.0);
            rider.extra.mount = Some(71);
            rider.extra.passenger = true;
            game.persist
                .off_level
                .insert(72, super::super::persist::OffLevel::Mob(rider));
            let mut child = horizon_client::mobs::Mob::new(73, kind, Vec3::ZERO, 0.0);
            child.extra.mount = Some(72);
            child.age = 19;
            game.mobs.push(child);
            if broken {
                assert!(game.hurt_boat(0, 5.0, true));
                assert!(game.boats.is_empty());
            } else {
                // The actual ejection entry used by AbstractBoat.tick at 60 submerged ticks.
                game.eject_boat_riders(0);
                assert_eq!(game.boats.len(), 1);
            }
            let rider = game.mob_object(72).unwrap();
            assert_eq!(rider.extra.mount, None);
            assert!(!rider.extra.passenger);
            assert_eq!(rider.extra.boarding_cooldown, 60);
            // Removed vehicle: retain x/z and clamp y to the boat's y.
            // Live underwater boat over air: getDismountLocation's box-top fallback.
            let expected = if broken {
                Vec3::new(5.0, 200.0, 6.0)
            } else {
                Vec3::new(10.0, 200.5625, 20.0)
            };
            assert_eq!(rider.position, expected);
            let child = game.mob_object(73).unwrap();
            assert_eq!(child.position.x, expected.x);
            assert_eq!(child.position.z, expected.z);
            assert!((child.position.y - expected.y - 0.86875).abs() < 1e-6);
            assert_eq!(child.previous, child.position);
            assert_eq!(child.age, 19);
            assert_eq!(child.extra.mount, Some(72));
        });
    }
}

/// `AbstractBoat.tickBubbleColumn` on a client: the wobble grows while the
/// bubble time runs and fades after.
#[test]
fn the_wobble_grows_while_the_bubble_time_runs_and_fades_after() {
    let mut b = boat();
    b.bubble_time = BUBBLE_TIME;
    for _ in 0..30 {
        b.tick_bubble_wobble();
    }
    // 0.05 a tick, capped at 1.
    assert_eq!(b.bubble_multiplier, 1.0);
    // 10 * sin(0.5 * tickCount) * multiplier.
    let expected = 10.0 * (0.5 * 30.0f64).sin() as f32;
    assert!((b.bubble_angle - expected).abs() < 1.0e-4);
    // The render angle lerps between the last two ticks.
    let mid = b.bubble_angle(0.5);
    assert!((mid - (b.bubble_angle_old + b.bubble_angle) / 2.0).abs() < 1.0e-5);
    // Once the bubble time is 0 the multiplier fades by 0.1 a tick.
    b.bubble_time = 0;
    for _ in 0..4 {
        b.tick_bubble_wobble();
    }
    assert!((b.bubble_multiplier - 0.6).abs() < 1.0e-5);
    for _ in 0..10 {
        b.tick_bubble_wobble();
    }
    assert_eq!(b.bubble_multiplier, 0.0);
    assert_eq!(b.bubble_angle, 0.0);
}

/// `AbstractBoat.tickBubbleColumn` on the server: a boat held over a
/// column fires on the 60th tick, with the column's direction, then the
/// time restarts.
#[test]
fn the_bubble_countdown_fires_every_sixty_ticks_over_a_column() {
    for down in [false, true] {
        let mut b = boat();
        let mut fired = Vec::new();
        for tick in 1..=130 {
            // What boat_above_bubble_column does each tick.
            b.above_bubble_column = true;
            b.bubble_down = down;
            if b.bubble_time == 0 {
                b.bubble_time = BUBBLE_TIME;
            }
            if let Some(d) = b.tick_bubble_countdown() {
                fired.push((tick, d));
            }
            assert!(!b.above_bubble_column);
        }
        assert_eq!(fired, vec![(60, down), (120, down)]);
    }
}

/// `AbstractBoat.onAboveBubbleColumn`: the SPLASH game event's source is
/// `getControllingPassenger()` — the guest who drives the boat, the
/// window player when it drives, and nobody when no player is at the
/// reins (a mob-driven or empty boat reads the same null).
#[test]
#[ignore = "daily"]
fn a_bubble_column_splash_names_whoever_drives_the_boat() {
    use horizon_client::mobs::Who;
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.player =
            Some(horizon_client::motion::PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        crate::game::native_entity_refs::tests::bind_local_player(game, 50, 0x5eed);
        game.lan_acting = Some(3);
        game.lan_acting_name = Some("Driver".into());
        crate::game::native_entity_refs::tests::bind_acting_guest(game);
        // The common server tick: nobody is acting.
        game.lan_acting = None;
        game.lan_acting_entity = None;
        game.lan_acting_uuid = None;
        game.lan_acting_name = None;
        game.boats
            .push(Boat::new(7, "oak".into(), Vec3::new(1.5, 200.0, 1.5), 0.0));
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.vehicle = Some(7);
            g.vehicle_order = 1;
        });
        assert_eq!(
            game.guest_entity_by_uuid(horizon_client::lan::playerdata::uuid_ints(0x5eed)),
            Some(50),
            "the guest driver's UUID resolves to its entity for the hook cause"
        );

        // The actor of the first splash the roll brings up (the roll is
        // one in a hundred a tick).
        fn splash_actor(game: &mut Game<'_>) -> Option<Option<horizon_client::mobs::Who>> {
            crate::game::sculk::TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = Some(Vec::new()));
            let mut found = None;
            for _ in 0..20_000 {
                game.boat_above_bubble_column(0, false);
                found = crate::game::sculk::TEST_POSTED_EVENTS.with(|e| {
                    e.borrow().as_ref().and_then(|events| {
                        events
                            .iter()
                            .find(|(event, _, _)| *event == "minecraft:splash")
                            .map(|(_, _, actor)| *actor)
                    })
                });
                if found.is_some() {
                    break;
                }
            }
            crate::game::sculk::TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = None);
            found
        }

        assert_eq!(
            splash_actor(game),
            Some(Some(Who::Player)),
            "a guest driving the boat is the splash's source"
        );
        game.riding = Some(7);
        assert_eq!(
            splash_actor(game),
            Some(Some(Who::Player)),
            "the window player driving the boat stays its source"
        );
        game.riding = None;
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |g| g.vehicle = None);
        assert_eq!(
            splash_actor(game),
            Some(None),
            "no player at the reins: the splash has no source"
        );
    });
}

/// Leaving the column resets the time: nothing fires, and a boat with no
/// time left does nothing over a column until the column sets it.
#[test]
fn leaving_the_column_resets_the_bubble_countdown() {
    let mut b = boat();
    b.bubble_time = BUBBLE_TIME;
    for _ in 0..30 {
        b.above_bubble_column = true;
        assert_eq!(b.tick_bubble_countdown(), None);
    }
    assert_eq!(b.bubble_time, 30);
    // A tick away from the column.
    assert_eq!(b.tick_bubble_countdown(), None);
    assert_eq!(b.bubble_time, 0);
    b.above_bubble_column = true;
    assert_eq!(b.tick_bubble_countdown(), None);
    assert!(b.above_bubble_column);
}

#[test]
fn a_boat_that_never_saw_a_column_does_not_wobble() {
    let mut b = boat();
    for _ in 0..10 {
        b.tick_bubble_wobble();
    }
    assert_eq!(b.bubble_angle, 0.0);
    assert_eq!(b.bubble_angle(0.5), 0.0);
}

/// #8156: the powder snow cells a boat's box reaches into, its box deflated by 1e-5.
#[test]
fn a_boat_reaches_the_powder_snow_cells_its_box_touches() {
    let b = Boat::new(1, "oak".into(), Vec3::new(10.5, 64.0, 10.5), 0.0);
    let snow = |cells: &'static [[i32; 3]]| move |p: [i32; 3]| cells.contains(&p);
    // Inside, a corner cell, and a cell the box only ends against.
    assert_eq!(
        reached_cells(b.bounds(), snow(&[[10, 64, 10]])),
        vec![[10, 64, 10]]
    );
    assert_eq!(
        reached_cells(b.bounds(), snow(&[[9, 64, 11], [12, 64, 10], [10, 65, 10]])),
        vec![[9, 64, 11]],
        "the cell beyond the edge and the one above the box are not reached"
    );
    let edge = Boat::new(1, "oak".into(), Vec3::new(11.3125, 64.0, 10.5), 0.0);
    assert!(reached_cells(edge.bounds(), snow(&[[12, 64, 10]])).is_empty());
    // x, y, z order.
    let all = reached_cells(b.bounds(), |_| true);
    assert_eq!(all.len(), 9);
    assert_eq!((all[0], all[8]), ([9, 64, 9], [11, 64, 11]));
}

/// `Entity.move`: a boat made stuck goes its velocity times the multiplier once, and
/// loses its velocity; one that is not goes as it did.
#[test]
fn a_stuck_boat_moves_a_part_of_its_velocity_once() {
    let mut b = Boat::new(1, "oak".into(), Vec3::ZERO, 0.0);
    b.velocity = Vec3::new(1.0, 0.5, 2.0);
    assert_eq!(b.take_movement(), Vec3::new(1.0, 0.5, 2.0));
    assert_eq!(b.velocity, Vec3::new(1.0, 0.5, 2.0));
    b.stuck = powder_snow_stuck();
    let moved = b.take_movement();
    let slow = f64::from(0.9_f32);
    assert_eq!(moved, Vec3::new(slow, 0.75, 2.0 * slow));
    assert_eq!((b.velocity, b.stuck), (Vec3::ZERO, Vec3::ZERO));
    b.velocity = Vec3::new(0.0, 0.1, 1.0);
    assert_eq!(b.take_movement(), Vec3::new(0.0, 0.1, 1.0), "spent");
}

/// `Entity.saveWithoutId` writes `TicksFrozen` only while positive; `Entity.load` reads it.
#[test]
fn a_boat_saves_and_loads_ticks_frozen() {
    let mut b = Boat::new(
        1,
        std::sync::Arc::from("oak"),
        Vec3::new(0.0, 64.0, 0.0),
        0.0,
    );
    assert_eq!(b.to_nbt([0; 4], None).get("TicksFrozen"), None);
    b.ticks_frozen = 6;
    let saved = b.to_nbt([0; 4], None);
    assert_eq!(saved.get("TicksFrozen"), Some(&Tag::Int(6)));
    assert_eq!(saved_ticks_frozen(&saved), 6);
    b.ticks_frozen = 0;
    assert_eq!(b.to_nbt([0; 4], Some(&saved)).get("TicksFrozen"), None);
}
/// `PowderSnowBlock.entityInside`'s snowflake: only for an entity that moved sideways, and
/// then only when a coin falls so.
#[test]
fn a_boat_moving_sideways_in_powder_snow_throws_snowflakes_now_and_then() {
    use horizon_core::random::LegacyRandom;
    // Still or only rising: no coin is drawn.
    let mut random = LegacyRandom::new(7);
    let mut untouched = LegacyRandom::new(7);
    assert_eq!(
        snowflake_velocity(Vec3::new(0.0, 0.4, 0.0), &mut random),
        None
    );
    assert_eq!(random.next_int(), untouched.next_int());
    let known = Vec3::new(0.1, 0.0, 0.0);
    // One stream, as the server's: about half the calls draw a snowflake. (Seeds a step
    // apart would not do, their first coin is nearly always the same.)
    let mut stream = LegacyRandom::new(42);
    let flakes: Vec<[f64; 3]> = (0..200)
        .filter_map(|_| snowflake_velocity(known, &mut stream))
        .collect();
    assert!(
        (60..=140).contains(&flakes.len()),
        "about half the seeds: {}",
        flakes.len()
    );
    let limit = f64::from(0.083_333_336_f32);
    for [x, y, z] in flakes {
        assert!(x.abs() <= limit && z.abs() <= limit);
        assert_eq!(y, f64::from(0.05_f32));
    }
    // Either horizontal axis is enough.
    assert!(
        (0..64).any(|_| { snowflake_velocity(Vec3::new(0.0, 0.0, -0.1), &mut stream).is_some() })
    );
}
