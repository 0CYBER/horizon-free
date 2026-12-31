//! `ServerLevel.tickNonPassenger` passenger turns when a moving vehicle picks up
//! a mob that already took its own turn earlier in the same server tick (#31791).
use super::*;
use crate::game::native_entity_refs::tests::{prepare_entity_ticking_neighborhood, with_game};
use horizon_core::position::ChunkPos;

fn setup_rail_lane(game: &mut Game<'_>) {
    game.options.dedicated = Some(Vec::new());
    game.player = None;
    game.world_root = game.save.root.clone();
    game.build_registries();
    game.set_allow_commands(true);
    prepare_entity_ticking_neighborhood(game, ChunkPos::new(0, 0));
    for command in [
        "forceload add 0 0 15 15",
        "gamerule spawn_mobs false",
        "fill 2 99 7 2 99 10 minecraft:stone",
        "fill 2 100 7 2 100 10 minecraft:rail",
    ] {
        assert!(game.run_command(command), "{command}");
    }
    game.update_chunk_tickets();
    assert!(game.entity_ticking_area()(2, 8));
}

fn pig_by_uuid<'a>(game: &'a Game<'_>, uuid: [i32; 4]) -> &'a horizon_client::mobs::Mob {
    game.mobs
        .iter()
        .find(|m| game.persist.uuid_of(m.id) == Some(uuid))
        .expect("pig present")
}

fn speed_duration(mob: &horizon_client::mobs::Mob) -> i32 {
    mob.extra
        .effects
        .iter()
        .find(|e| e.id == "minecraft:speed")
        .map_or(0, |e| e.duration)
}

#[test]
#[ignore = "daily"]
fn pig_summoned_before_moving_cart_gets_passenger_tick_after_its_own_turn() {
    with_game(|game| {
        setup_rail_lane(game);
        for command in [
            "summon minecraft:pig 2.5 100.25 8.875 {UUID:[I;0,0,1,6],Tags:[\"case_r_1\"],NoGravity:1b,NoAI:1b,Age:-200}",
            "effect give @e[type=pig,tag=case_r_1,limit=1] minecraft:speed 30 0",
            "summon minecraft:minecart 2.5 100.0625 8.5 {UUID:[I;0,0,1,2],Tags:[\"case_p_1\"],NoGravity:1b,Motion:[0.0d,0.0d,0.25d]}",
        ] {
            assert!(game.run_command(command), "{command}");
        }

        game.tick_world(true).unwrap();

        let cart_id = game.carts[0].id;
        let pig = pig_by_uuid(game, [0, 0, 1, 6]);
        assert_eq!(pig.extra.mount, Some(cart_id), "cart picked up pig");
        assert_eq!(pig.extra.age, -198, "non-passenger + passenger turn");
        assert_eq!(pig.age, 2, "tickCount advanced twice");
        assert_eq!(speed_duration(pig), 598, "Speed decremented twice");
    });
}

#[test]
#[ignore = "daily"]
fn cart_summoned_before_pig_ticks_picked_up_pig_once() {
    with_game(|game| {
        setup_rail_lane(game);
        for command in [
            "summon minecraft:minecart 2.5 100.0625 8.5 {UUID:[I;0,0,1,2],Tags:[\"case_p_1\"],NoGravity:1b,Motion:[0.0d,0.0d,0.25d]}",
            "summon minecraft:pig 2.5 100.25 8.875 {UUID:[I;0,0,1,6],Tags:[\"case_r_1\"],NoGravity:1b,NoAI:1b,Age:-200}",
            "effect give @e[type=pig,tag=case_r_1,limit=1] minecraft:speed 30 0",
        ] {
            assert!(game.run_command(command), "{command}");
        }

        game.tick_world(true).unwrap();

        let cart_id = game.carts[0].id;
        let pig = pig_by_uuid(game, [0, 0, 1, 6]);
        assert_eq!(pig.extra.mount, Some(cart_id), "cart picked up pig");
        assert_eq!(pig.extra.age, -199, "single passenger turn only");
        assert_eq!(pig.age, 1, "tickCount advanced once");
        assert_eq!(speed_duration(pig), 599, "Speed decremented once");
    });
}

#[test]
#[ignore = "daily"]
fn pre_mounted_pig_on_cart_ticks_once_in_either_summon_order() {
    for pig_first in [true, false] {
        with_game(|game| {
            setup_rail_lane(game);
            let pig_cmd = "summon minecraft:pig 2.5 100.25 8.875 {UUID:[I;0,0,1,6],Tags:[\"case_r_1\"],NoGravity:1b,NoAI:1b,Age:-200}";
            let cart_cmd = "summon minecraft:minecart 2.5 100.0625 8.5 {UUID:[I;0,0,1,2],Tags:[\"case_p_1\"],NoGravity:1b,Motion:[0.0d,0.0d,0.25d]}";
            let commands = if pig_first {
                [
                    pig_cmd,
                    cart_cmd,
                    "effect give @e[type=pig,tag=case_r_1,limit=1] minecraft:speed 30 0",
                    "ride @e[type=pig,tag=case_r_1,limit=1] mount @e[type=minecart,tag=case_p_1,limit=1]",
                ]
            } else {
                [
                    cart_cmd,
                    pig_cmd,
                    "effect give @e[type=pig,tag=case_r_1,limit=1] minecraft:speed 30 0",
                    "ride @e[type=pig,tag=case_r_1,limit=1] mount @e[type=minecart,tag=case_p_1,limit=1]",
                ]
            };
            for command in commands {
                assert!(game.run_command(command), "{command}");
            }

            game.tick_world(true).unwrap();

            let cart_id = game.carts[0].id;
            let pig = pig_by_uuid(game, [0, 0, 1, 6]);
            assert_eq!(
                pig.extra.mount,
                Some(cart_id),
                "pig_first={pig_first}: still riding cart"
            );
            assert_eq!(
                pig.extra.age, -199,
                "pig_first={pig_first}: pre-mounted passenger ticks once"
            );
            assert_eq!(pig.age, 1, "pig_first={pig_first}: tickCount once");
            assert_eq!(
                speed_duration(pig),
                599,
                "pig_first={pig_first}: Speed decremented once"
            );
        });
    }
}

#[test]
#[ignore = "daily"]
fn boat_pickup_nested_rider_and_nearby_unboarded_pig_follow_vanilla_turn_counts() {
    with_game(|game| {
        setup_rail_lane(game);
        // 1) A pig summoned before a boat that picks it up gets 2 turns; a
        //    nearby pig outside the cart's pickup box still gets only 1 turn.
        // 2) A nested passenger riding a pig picked up by a later moving cart
        //    also gets 2 turns along with its carrier.
        for command in [
            "fill 9 99 7 11 99 10 minecraft:stone",
            "summon minecraft:pig 10.5 100.0 8.5 {UUID:[I;0,0,2,1],NoGravity:1b,NoAI:1b,Age:-200}",
            "summon minecraft:oak_boat 10.5 100.0 8.5 {UUID:[I;0,0,2,2],NoGravity:1b}",
            "summon minecraft:pig 4.2 100.25 8.875 {UUID:[I;0,0,3,1],NoGravity:1b,NoAI:1b,Age:-200}",
            "summon minecraft:pig 2.5 100.25 8.875 {UUID:[I;0,0,4,1],Tags:[\"bottom\"],NoGravity:1b,NoAI:1b,Age:-200}",
            "summon minecraft:pig 2.5 101.0 8.875 {UUID:[I;0,0,4,2],Tags:[\"top\"],NoGravity:1b,NoAI:1b,Age:-200}",
            "ride @e[type=pig,tag=top,limit=1] mount @e[type=pig,tag=bottom,limit=1]",
            "summon minecraft:minecart 2.5 100.0625 8.5 {UUID:[I;0,0,4,3],NoGravity:1b,Motion:[0.0d,0.0d,0.25d]}",
        ] {
            assert!(game.run_command(command), "{command}");
        }

        game.tick_world(true).unwrap();

        let boat_id = game.boats[0].id;
        let cart_id = game.carts[0].id;
        let boat_pig = pig_by_uuid(game, [0, 0, 2, 1]);
        assert_eq!(boat_pig.extra.mount, Some(boat_id), "boat picked up pig");
        assert_eq!(
            boat_pig.extra.age, -198,
            "boat pickup grants passenger turn"
        );

        let bystander = pig_by_uuid(game, [0, 0, 3, 1]);
        assert_eq!(bystander.extra.mount, None, "bystander did not board");
        assert_eq!(bystander.extra.age, -199, "bystander ticked only once");

        let bottom = pig_by_uuid(game, [0, 0, 4, 1]);
        let top = pig_by_uuid(game, [0, 0, 4, 2]);
        assert_eq!(bottom.extra.mount, Some(cart_id), "cart picked up carrier");
        assert_eq!(top.extra.mount, Some(bottom.id), "top still rides carrier");
        assert_eq!(bottom.extra.age, -198, "carrier got both turns");
        assert_eq!(top.extra.age, -198, "nested rider got both turns");
    });
}

/// A later-joined bystander has no turn before either boat. The second pig
/// still pushes it at its new position (LivingEntity.pushEntities).
#[test]
#[ignore = "daily"]
fn a_second_boat_turn_sees_a_bystander_moved_after_the_first() {
    with_game(|game| {
        setup_rail_lane(game);
        let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        let at = |x| Vec3::new(x, 104.0, 4.5);
        let make = |id, x| {
            let mut m = horizon_client::mobs::Mob::new(id, pig.clone(), at(x), 0.0);
            m.no_gravity = true;
            m.no_ai = true;
            m
        };
        game.mobs.push(make(71, 2.5));
        game.mobs.push(make(72, 12.5));
        for (id, x) in [(73, 2.5), (74, 12.5)] {
            game.boats
                .push(crate::game::boats::Boat::new(id, "oak".into(), at(x), 0.0));
        }
        game.mobs.push(make(75, 7.5));
        game.begin_ordered_ticks();
        let before_boat = |game: &mut Game<'_>, i: usize| {
            let b = &game.boats[i];
            let pickup = crate::game::creatures::PickupVehicle::Boat { width: b.width() };
            assert!(
                game.pre_tick_mobs_before_vehicle(b.id, b.join, b.bounds(), pickup)
                    .unwrap()
            );
        };
        before_boat(game, 0);
        game.mobs.update(2, |m| m.position = at(12.75));
        before_boat(game, 1);
        assert_eq!(game.mobs[2].age, 0);
        assert_eq!(game.mobs[2].velocity.x, f64::from(0.025_f32));
    });
}
